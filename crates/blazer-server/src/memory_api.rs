use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    middleware,
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::files::{global_memory_dir, platform_memory_dir, workspace_memory_dir};
use blazer_core::tools::memory::{merge_note_description, note_description};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryIndexEntry {
    pub scope: String,
    pub name: String,
    pub title: Option<String>,
    /// What the note is for and when to open it, when the note carries one
    /// in its frontmatter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MemoryContent {
    pub content: String,
}

/// Resolves a scope string to its corresponding directory path.
/// Returns an error if the scope is unknown.
fn scope_dir(state: &crate::AppState, scope: &str) -> Result<PathBuf, StatusCode> {
    let base_dir = PathBuf::from(&state.config.storage.worktrees_dir);
    scope_dir_in(
        &base_dir,
        state.config.agent.default_surface.as_str(),
        scope,
    )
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
        // `project:<slug>` — one project's memory, beside its assets and
        // `.blazer/` rather than loose in the project root. This endpoint always
        // read `<project>/memory/`; what changed is that the agent's memory tool
        // now writes there too, so the two finally name the same directory.
        //
        // And it follows the project's `.bound-to` marker (DA5): a project whose
        // memory is shared with another reads and writes the owner's files, as
        // its agents already did. The panel used to show an empty folder.
        other => match other.strip_prefix("project:") {
            Some(slug) if crate::sync::is_safe_slug(slug) => {
                let projects = base_dir.join("projects");
                // A marker that cannot be read is an error here too: the panel
                // must not show (and then write to) a folder nobody chose.
                crate::agentes::resolve_project_memory_dir_in(&projects, slug)
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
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

/// One note as the index lists it: its title and, when the note carries one,
/// the description that says what it is for and when to open it.
fn memory_entry(scope: &str, name: &str, content: &str) -> MemoryIndexEntry {
    MemoryIndexEntry {
        scope: scope.to_string(),
        name: name.to_string(),
        title: extract_title(content),
        description: note_description(content),
    }
}

/// The notes of one memory directory, as the index lists them: the walk
/// `index_handler` always did, apart so the per-scope route reuses it. The
/// caller decides what a failure means — the whole index skips a scope it
/// cannot read; the per-scope route answers with the error.
fn memory_entries_in(
    scope: &str,
    dir: &std::path::Path,
) -> std::io::Result<Vec<MemoryIndexEntry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir)?.flatten() {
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

            let content = std::fs::read_to_string(&path).ok();
            let entry = match content.as_deref() {
                Some(content) => memory_entry(scope, &name, content),
                None => MemoryIndexEntry {
                    scope: scope.to_string(),
                    name,
                    title: None,
                    description: None,
                },
            };
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// GET /api/memory — Index of all memory files across scopes.
pub async fn index_handler(State(state): State<Arc<crate::AppState>>) -> impl IntoResponse {
    let mut entries = Vec::new();

    for scope in all_scopes(&state) {
        let scope = scope.as_str();
        if let Ok(dir) = scope_dir(&state, scope) {
            // A scope that cannot be read is skipped, as it always was: the
            // whole index must not fail over one unreadable folder.
            if let Ok(mut scope_entries) = memory_entries_in(scope, &dir) {
                entries.append(&mut scope_entries);
            }
        }
    }

    Json(json!({ "entries": entries }))
}

/// GET /api/memory/:scope — the notes of one scope, as a bare list.
///
/// The shape the linked clients already parse (`[{scope,name,title,description?}]`),
/// so deploying the server fixes them without an update (encargo 276). Unknown
/// scope or unusable slug: 404. A valid scope with no folder yet: 200 with an
/// empty list. A folder that exists but cannot be read: an error, never an
/// empty list that reads as «nothing saved».
pub async fn scope_index_handler(
    State(state): State<Arc<crate::AppState>>,
    Path(scope): Path<String>,
) -> impl IntoResponse {
    let dir = scope_dir(&state, &scope)?;
    let mut entries = match memory_entries_in(&scope, &dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return Err(StatusCode::INTERNAL_SERVER_ERROR),
    };
    // Stable order by name: two clients of one project see the same list.
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(entries))
}

/// The memory routes as one piece, with the same bearer auth their neighbours
/// get: `main` merges this and a test hits the registered paths, so the two
/// cannot drift apart.
pub fn router(accounts: crate::api_auth::Accounts) -> Router<Arc<crate::AppState>> {
    Router::new()
        .route("/api/memory", get(index_handler))
        .route("/api/memory/{scope}", get(scope_index_handler))
        .route(
            "/api/memory/{scope}/{name}",
            get(get_handler).put(put_handler).delete(delete_handler),
        )
        .layer(middleware::from_fn_with_state(
            accounts,
            crate::api_auth::require_token,
        ))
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

/// Write one note and keep its MEMORY.md entry in step.
///
/// The description an update does not carry is the one the note already has:
/// it is read before the overwrite and put back when the new content brings
/// no frontmatter of its own, so neither the panel nor a linked machine loses
/// it by saving. The index line shows the description when there is one, and
/// the title otherwise, exactly as the agent's own memory_save does.
fn write_note(dir: &std::path::Path, name: &str, content: &str) -> Result<(), StatusCode> {
    let path = dir.join(name);
    let previous = std::fs::read_to_string(&path)
        .ok()
        .and_then(|old| note_description(&old));
    let merged = merge_note_description(content, None, previous.as_deref());

    // Atomic write: write to a temp file then rename
    let temp_path = path.with_extension(".md.tmp");
    std::fs::write(&temp_path, &merged).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    std::fs::rename(&temp_path, &path).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // The mirror of the delete case: a note written from the panel and left
    // out of the index is one the agent never learns exists.
    let title = extract_title(&merged).unwrap_or_else(|| name.to_string());
    let description = note_description(&merged);
    if let Err(error) = blazer_core::tools::memory::upsert_memory_index_entry(
        dir,
        name,
        &title,
        description.as_deref(),
    ) {
        tracing::warn!(error = %error, name = %name, "MEMORY.md not updated after write");
    }
    Ok(())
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

    match write_note(&dir, name, &payload.content) {
        Ok(()) => Ok(StatusCode::OK),
        Err(status) => Err(status),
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

    if std::fs::remove_file(&path).is_err() {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    // The index is what the agent trusts to know what it remembers. Leaving the
    // entry behind would advertise a note that is gone — worse than either
    // state, because it sends the agent to fetch nothing.
    //
    // Failing here does NOT fail the delete: the file is already gone, and
    // reporting an error would invite a retry of something that succeeded.
    if let Err(error) = blazer_core::tools::memory::remove_memory_index_entry(&dir, name) {
        tracing::warn!(error = %error, name = %name, "MEMORY.md not updated after delete");
    }
    Ok(StatusCode::OK)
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
    fn a_project_scope_resolves_to_the_dir_the_agent_writes_to() {
        // Both sides name the same directory now: the tool writes here (see
        // memory.rs local_scope_dir) and this endpoint reads it. They disagreed
        // by exactly one level, which is why a project's memory was invisible.
        let base = std::path::Path::new("/tmp/blazer-memtest");
        assert_eq!(
            scope_dir_in(base, "web", "project:power-amp-1-5kw").unwrap(),
            std::path::Path::new("/tmp/blazer-memtest/projects/power-amp-1-5kw/memory")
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
    fn a_bound_project_scope_reads_and_writes_the_owners_files() {
        // The panel's project scope named `<project>/memory` even when the
        // project had a `.bound-to` marker, so Ajustes › Memoria showed an
        // empty folder for a project whose notes live in another one.
        let tmp = tempfile::tempdir().unwrap();
        let projects = tmp.path().join("projects");
        std::fs::create_dir_all(projects.join("owner").join("memory")).unwrap();
        std::fs::create_dir_all(projects.join("bound").join("memory")).unwrap();
        std::fs::write(
            projects.join("bound").join("memory").join(".bound-to"),
            "owner",
        )
        .unwrap();

        assert_eq!(
            scope_dir_in(tmp.path(), "web", "project:bound").unwrap(),
            projects.join("owner").join("memory")
        );
        // The owner is unchanged.
        assert_eq!(
            scope_dir_in(tmp.path(), "web", "project:owner").unwrap(),
            projects.join("owner").join("memory")
        );
    }

    #[test]
    fn a_bad_binding_marker_falls_back_to_the_projects_own_memory() {
        let tmp = tempfile::tempdir().unwrap();
        let projects = tmp.path().join("projects");
        std::fs::create_dir_all(projects.join("victim").join("memory")).unwrap();
        std::fs::write(
            projects.join("victim").join("memory").join(".bound-to"),
            "../../escape",
        )
        .unwrap();

        assert_eq!(
            scope_dir_in(tmp.path(), "web", "project:victim").unwrap(),
            projects.join("victim").join("memory")
        );
    }

    #[test]
    fn an_unknown_scope_is_still_refused() {
        let base = std::path::Path::new("/tmp/blazer-memtest");
        assert!(scope_dir_in(base, "web", "invented").is_err());
    }

    // --- Note descriptions (encargo 273) ---

    #[test]
    fn saving_over_a_note_keeps_the_description_it_had() {
        // The panel edits the whole file, but a linked machine's memory_save
        // may send a content with no frontmatter at all: the description the
        // note already had is put back, in the file and in the index line.
        let dir = tempfile::tempdir().unwrap();
        let with_description = "---\ndescription: \"Cuándo regar\"\n---\n# Riego\n\nPor la mañana.\n";
        write_note(dir.path(), "riego.md", with_description).unwrap();
        write_note(dir.path(), "riego.md", "# Riego\n\nPor la tarde.\n").unwrap();

        let note = std::fs::read_to_string(dir.path().join("riego.md")).unwrap();
        assert_eq!(note_description(&note).as_deref(), Some("Cuándo regar"), "{note}");
        assert!(note.contains("Por la tarde"), "{note}");
        assert_eq!(note.matches("---").count(), 2, "{note}");

        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(index.contains("- [riego.md](riego.md) — Cuándo regar"), "{index}");
        assert_eq!(
            index.lines().filter(|l| l.contains("riego.md")).count(),
            1,
            "{index}"
        );
    }

    #[test]
    fn saving_a_content_with_its_own_frontmatter_does_not_duplicate_it() {
        let dir = tempfile::tempdir().unwrap();
        let content = "---\ntags: [huerto]\ndescription: \"La suya\"\n---\n# Riego\n\nTexto.\n";
        write_note(dir.path(), "riego.md", content).unwrap();

        let note = std::fs::read_to_string(dir.path().join("riego.md")).unwrap();
        assert_eq!(note, content, "a content with its own header is kept as it is");
        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(index.contains("— La suya"), "{index}");
    }

    #[test]
    fn the_index_entry_carries_the_description_when_there_is_one() {
        let entry = memory_entry(
            "workspace",
            "riego.md",
            "---\ndescription: \"Cuándo regar\"\n---\n# Riego\n\nTexto.\n",
        );
        assert_eq!(entry.title.as_deref(), Some("Riego"));
        assert_eq!(entry.description.as_deref(), Some("Cuándo regar"));

        // A note old enough to have no frontmatter lists as it always did.
        let old = memory_entry("workspace", "vieja.md", "# Vieja\n\nTexto.\n");
        assert_eq!(old.title.as_deref(), Some("Vieja"));
        assert_eq!(old.description, None);
    }

    // --- Encargo 276: GET /api/memory/{scope}, through the registered route ---

    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    const PASSWORD: &str = "secreta-de-verdad";

    /// The app as `main` mounts it: the memory routes with their bearer auth,
    /// over a state whose storage lives in a temp directory. Returns the
    /// router and a valid token.
    fn app(worktrees: &std::path::Path) -> (axum::Router, String) {
        let state = crate::project_root_tests::test_state_with_worktrees_dir(worktrees);
        let mut store = blazer_common::accounts::AccountStore::default();
        store.create_admin("ana", PASSWORD).unwrap();
        let (token, _) = store.login("ana", PASSWORD).unwrap();
        let state = crate::AppState {
            accounts: std::sync::Arc::new(tokio::sync::RwLock::new(store)),
            ..state
        };
        let accounts = state.accounts.clone();
        (router(accounts).with_state(std::sync::Arc::new(state)), token)
    }

    fn get_request(uri: &str, token: Option<&str>) -> Request<Body> {
        let builder = Request::builder().method("GET").uri(uri);
        let builder = match token {
            Some(token) => builder.header("authorization", format!("Bearer {token}")),
            None => builder,
        };
        builder.body(Body::empty()).unwrap()
    }

    async fn call(app: &axum::Router, request: Request<Body>) -> (StatusCode, Vec<u8>) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (status, body.to_vec())
    }

    /// The project fixture the fixed contract text describes: three notes,
    /// written out of order so the list's order proves the sort, plus the
    /// files that are not memories.
    fn simracing(worktrees: &std::path::Path) {
        let memory = worktrees.join("projects").join("simracing").join("memory");
        std::fs::create_dir_all(&memory).unwrap();
        std::fs::write(memory.join("vieja.md"), "Sin encabezado.\n").unwrap();
        std::fs::write(memory.join("precios.md"), "# Precios 2026\n\n45 EUR.\n").unwrap();
        std::fs::write(
            memory.join("decisiones.md"),
            "---\ndescription: \"Qué se decidió y cuándo abrirla\"\n---\n# Decisiones\n\nLo acordado.\n",
        )
        .unwrap();
        std::fs::write(memory.join("MEMORY.md"), "# MEMORY.md\n").unwrap();
        std::fs::write(memory.join("SKILLS.md"), "# SKILLS.md\n").unwrap();
        std::fs::write(memory.join("notas.txt"), "no es markdown").unwrap();
    }

    #[tokio::test]
    async fn the_scope_route_lists_the_projects_notes_as_the_fixed_contract() {
        let tmp = tempfile::tempdir().unwrap();
        simracing(tmp.path());
        let (app, token) = app(tmp.path());

        let (status, body) = call(
            &app,
            get_request("/api/memory/project:simracing", Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = String::from_utf8(body).unwrap();
        // The exact shape the installed clients parse (encargo 276): the same
        // fixed text the shared parser and both readers check.
        let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
        let contract: serde_json::Value =
            serde_json::from_str(blazer_common::agentsmd::MEMORY_SCOPE_INDEX_JSON).unwrap();
        assert_eq!(answer, contract, "{body}");
        // Sorted by name, not by creation order, and without the files that
        // are not memories.
        let names: Vec<&str> = answer
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["decisiones.md", "precios.md", "vieja.md"],
            "{body}"
        );
        // And the real answer is readable by the parser the clients share.
        let entries = blazer_common::agentsmd::remote_memory_entries_from_json(&body, "shared")
            .expect("the route answers a list of notes");
        assert_eq!(entries.len(), 3, "{entries:?}");
        assert_eq!(entries[0].name, "decisiones.md");
    }

    #[tokio::test]
    async fn an_unknown_scope_or_an_unusable_slug_is_a_404() {
        let tmp = tempfile::tempdir().unwrap();
        let (app, token) = app(tmp.path());
        for uri in [
            "/api/memory/invented",
            "/api/memory/project:",
            "/api/memory/project:%2E%2E",
        ] {
            let (status, _) = call(&app, get_request(uri, Some(&token))).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
    }

    #[tokio::test]
    async fn a_valid_scope_with_no_folder_yet_answers_an_empty_list() {
        let tmp = tempfile::tempdir().unwrap();
        let (app, token) = app(tmp.path());
        let (status, body) = call(
            &app,
            get_request("/api/memory/project:novato", Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(String::from_utf8(body).unwrap(), "[]");
    }

    #[tokio::test]
    async fn the_scope_route_asks_for_a_credential_like_its_neighbours() {
        let tmp = tempfile::tempdir().unwrap();
        simracing(tmp.path());
        let (app, token) = app(tmp.path());
        // No credential, and a wrong one: 401, never the list.
        let (status, _) = call(&app, get_request("/api/memory/project:simracing", None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(
            &app,
            get_request("/api/memory/project:simracing", Some("garbage")),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // The neighbouring read route answers the same, so the new route is
        // not a door the others are not.
        let (status, _) = call(
            &app,
            get_request("/api/memory/project:simracing/precios.md", None),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(
            &app,
            get_request(
                "/api/memory/project:simracing/precios.md",
                Some(&token),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_bound_project_lists_the_owners_notes() {
        // `.bound-to` is resolved by `scope_dir`, as the read and write
        // routes already do: the shared index follows it too.
        let tmp = tempfile::tempdir().unwrap();
        let projects = tmp.path().join("projects");
        let owner = projects.join("owner").join("memory");
        std::fs::create_dir_all(&owner).unwrap();
        std::fs::write(owner.join("nota.md"), "# Nota del dueño\n").unwrap();
        let bound = projects.join("bound").join("memory");
        std::fs::create_dir_all(&bound).unwrap();
        std::fs::write(bound.join(".bound-to"), "owner").unwrap();

        let (app, token) = app(tmp.path());
        let (status, body) = call(
            &app,
            get_request("/api/memory/project:bound", Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body = String::from_utf8(body).unwrap();
        assert!(body.contains("nota.md"), "{body}");
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_read_is_an_error_not_an_empty_list() {
        // `<project>/memory` as a regular file: the scope exists but cannot
        // be listed. An empty list here would read as «nothing saved».
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("projects").join("roto");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("memory"), "no soy una carpeta").unwrap();

        let (app, token) = app(tmp.path());
        let (status, _) = call(&app, get_request("/api/memory/project:roto", Some(&token))).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn the_whole_index_keeps_its_entries_wrapper() {
        // `GET /api/memory` must not change what it answers (encargo 276).
        let tmp = tempfile::tempdir().unwrap();
        simracing(tmp.path());
        let (app, token) = app(tmp.path());
        let (status, body) = call(&app, get_request("/api/memory", Some(&token))).await;
        assert_eq!(status, StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let entries = body["entries"].as_array().expect("the wrapper is kept");
        let names: Vec<&str> = entries
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"decisiones.md"), "{body}");
    }

    #[test]
    fn the_walk_distinguishes_a_missing_folder_from_an_unreadable_one() {
        let tmp = tempfile::tempdir().unwrap();
        // Missing: NotFound, which the route answers with an empty list.
        let missing = memory_entries_in("project:x", &tmp.path().join("nope"));
        assert_eq!(missing.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        // A file where the folder should be: another error, which the route
        // answers with a 500 — never with an empty list.
        let file = tmp.path().join("archivo");
        std::fs::write(&file, "x").unwrap();
        let not_a_dir = memory_entries_in("project:x", &file);
        assert_ne!(
            not_a_dir.unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
    }
}
