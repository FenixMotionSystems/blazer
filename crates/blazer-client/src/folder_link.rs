//! The link between a folder on this machine and a project on the server.
//!
//! `/link` used to write `sync_slug` into `blazer-client.toml`, and that file
//! is one per instalment: two folders on the same machine shared one link, and
//! a folder could not keep its own. The design (§3.10) puts the link on the
//! folder instead — `~/.blazer/workspaces/<id>/link.toml`, next to the
//! sessions and the memory that folder already owns.
//!
//! The project is named by its **slug**, because that is what the server's
//! routes take; the display name is only for the screen.

use std::path::{Path, PathBuf};

/// What `link.toml` holds.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FolderLink {
    /// The server project's slug.
    pub(crate) project: String,
}

/// A project of the server, as `GET /api/projects` describes it — the two
/// fields the picker needs, and the text the prompt needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerProject {
    pub(crate) slug: String,
    pub(crate) name: String,
    /// What every chat of the project carries, this folder's included (DA5).
    /// Empty when the project has written none.
    pub(crate) instructions: String,
}

/// Where a folder's link lives: `~/.blazer/workspaces/<id>/link.toml`.
///
/// `workspaces_root` is `~/.blazer/workspaces` (`blazer_workspaces_dir()`); it
/// is a parameter so the tests can point it at a temp directory without
/// touching `BLAZER_HOME`, which every test in this binary shares.
pub(crate) fn link_file_in(workspaces_root: &Path, workspace_dir: &Path) -> PathBuf {
    workspaces_root
        .join(blazer_core::workspace_id_from_path(workspace_dir))
        .join("link.toml")
}

/// A slug that can be used as one path segment on the server: letters, digits,
/// '.', '_' and '-', no separators and no `..`. The server refuses anything else
/// (`sync::is_safe_slug` is this same rule), so an unusable link is not saved
/// and never has to be discovered later by a 400.
pub(crate) fn is_linkable_slug(slug: &str) -> bool {
    blazer_core::is_safe_session_id(slug)
}

pub(crate) fn read_in(workspaces_root: &Path, workspace_dir: &Path) -> Option<FolderLink> {
    let text = std::fs::read_to_string(link_file_in(workspaces_root, workspace_dir)).ok()?;
    let link: FolderLink = toml::from_str(&text).ok()?;
    let project = link.project.trim().to_string();
    is_linkable_slug(&project).then_some(FolderLink { project })
}

pub(crate) fn write_in(
    workspaces_root: &Path,
    workspace_dir: &Path,
    slug: &str,
) -> Result<PathBuf, String> {
    let slug = slug.trim();
    if !is_linkable_slug(slug) {
        return Err(format!("'{slug}' is not a usable project slug"));
    }
    let path = link_file_in(workspaces_root, workspace_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create '{}': {e}", parent.display()))?;
    }
    let rendered = toml::to_string_pretty(&FolderLink {
        project: slug.to_string(),
    })
    .map_err(|e| e.to_string())?;
    // Atomic, like the client config: a crash mid-write must not leave a
    // folder half-linked.
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, rendered).map_err(|e| format!("cannot write '{}': {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("cannot write '{}': {e}", path.display()))?;
    Ok(path)
}

pub(crate) fn clear_in(workspaces_root: &Path, workspace_dir: &Path) -> Result<(), String> {
    let path = link_file_in(workspaces_root, workspace_dir);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        // Already unlinked is the state the caller asked for.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot remove '{}': {e}", path.display())),
    }
}

/// `GET /api/projects` → the projects a folder can be linked to, in the order
/// the server sent them.
///
/// Entries the server could not address (an unsafe slug) are dropped rather
/// than offered: the picker is how a person chooses, and a choice that cannot
/// be saved is worse than one that is not there. A project without a name is
/// shown by its slug — that is exactly what the panel does for a project that
/// has no `project.toml` yet.
pub(crate) fn projects_from_api(body: &str) -> Result<Vec<ServerProject>, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("unreadable project list: {e}"))?;
    let entries = parsed
        .as_array()
        .ok_or_else(|| "the project list is not a list".to_string())?;
    Ok(entries
        .iter()
        .filter_map(|entry| {
            let slug = entry.get("slug")?.as_str()?.trim();
            if !is_linkable_slug(slug) {
                return None;
            }
            let name = entry
                .get("name")
                .and_then(|n| n.as_str())
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .unwrap_or(slug);
            Some(ServerProject {
                slug: slug.to_string(),
                name: name.to_string(),
                instructions: entry
                    .get("instructions")
                    .and_then(|text| text.as_str())
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect())
}

/// The instructions of one project of the list, for the prompt.
///
/// `None` when the project is not in the list (a folder linked to a project
/// that has since been deleted) or it wrote none — no heading and no tokens
/// spent on a text that does not exist.
pub(crate) fn instructions_for(projects: &[ServerProject], slug: &str) -> Option<String> {
    projects
        .iter()
        .find(|project| project.slug == slug)
        .map(|project| project.instructions.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// Where the index of the project's memory lives.
pub(crate) fn memory_index_url(base_url: &str, slug: &str) -> String {
    format!(
        "{}/api/memory/project:{}",
        base_url.trim_end_matches('/'),
        slug
    )
}

/// The project's memory notes, asked of the server.
///
/// One answer for both surfaces: the TUI's block and the prompt of a host
/// agent (`blazer run`, the MCP) are the same list, fetched the same way, so
/// two people looking at one project cannot be told two different things. A
/// server that does not answer is an empty index, not an error: the session
/// carries on with the notes of this machine.
pub(crate) async fn fetch_memory_entries(
    client: &reqwest::Client,
    base_url: &str,
    token: &str,
    slug: &str,
) -> Vec<blazer_common::agentsmd::RemoteMemoryEntry> {
    let url = memory_index_url(base_url, slug);
    let Ok(response) = client
        .get(&url)
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    else {
        return Vec::new();
    };
    if !response.status().is_success() {
        return Vec::new();
    }
    let Ok(body) = response.text().await else {
        return Vec::new();
    };
    // One parser shared with the core tool's reader: the bare list the
    // per-scope route answers and the {"entries":[…]} wrapper alike.
    // Anything that is not a list of named notes leaves an empty index — the
    // prompt then says nothing about a memory that is not there, instead of
    // naming a note nobody can open.
    blazer_common::agentsmd::remote_memory_entries_from_json(
        &body,
        blazer_core::tools::memory::SHARED_SCOPE,
    )
    .unwrap_or_default()
}

/// The body of the announcement the server stores: which machine, which path.
///
/// The path is the folder as **this** machine spells it. The two computers of
/// one project write different ones on purpose: «portatil ·
/// ~/proyectos/x» and «workstation · D:\\x» are how a person recognises
/// which is which, and a normalised path would lose exactly that.
pub(crate) fn announce_body(workspace_dir: &Path, machine: &str) -> serde_json::Value {
    serde_json::json!({
        "machine": machine.trim(),
        "path": workspace_dir.display().to_string(),
    })
}

/// Where a folder announces itself.
pub(crate) fn announce_url(base_url: &str, slug: &str) -> String {
    format!(
        "{}/api/projects/{}/folders",
        base_url.trim_end_matches('/'),
        slug
    )
}

/// `link.toml` of the folder this process is working in.
pub(crate) fn link_file(workspace_dir: &Path) -> PathBuf {
    link_file_in(&blazer_core::blazer_workspaces_dir(), workspace_dir)
}

pub(crate) fn read(workspace_dir: &Path) -> Option<FolderLink> {
    read_in(&blazer_core::blazer_workspaces_dir(), workspace_dir)
}

pub(crate) fn write(workspace_dir: &Path, slug: &str) -> Result<PathBuf, String> {
    write_in(&blazer_core::blazer_workspaces_dir(), workspace_dir, slug)
}

pub(crate) fn clear(workspace_dir: &Path) -> Result<(), String> {
    clear_in(&blazer_core::blazer_workspaces_dir(), workspace_dir)
}

/// The project this folder is linked to, with the old machine-wide
/// `[connection] sync_slug` as the fallback.
///
/// `/link` used to write that field, so a machine that upgrades keeps its
/// link instead of silently losing it. The file is read first: once a folder
/// has its own link, the machine-wide one is only history.
pub(crate) fn project_for(
    workspaces_root: &Path,
    workspace_dir: &Path,
    legacy: Option<&str>,
) -> Option<String> {
    if let Some(link) = read_in(workspaces_root, workspace_dir) {
        return Some(link.project);
    }
    legacy
        .map(str::trim)
        .filter(|slug| is_linkable_slug(slug))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_link_is_one_file_per_folder() {
        // The bug this closes: `sync_slug` lives in `[connection]` of
        // blazer-client.toml, one per instalment, so two folders of the same
        // machine could not point at two projects. Two folders, two links.
        let tmp = tempfile::tempdir().unwrap();
        let workspaces = tmp.path().join("workspaces");
        let laptop = workspace(tmp.path(), "laptop");
        let notes = workspace(tmp.path(), "notes");

        write_in(&workspaces, &laptop, "simracing").unwrap();
        write_in(&workspaces, &notes, "blog").unwrap();

        assert_eq!(
            read_in(&workspaces, &laptop).map(|l| l.project),
            Some("simracing".to_string())
        );
        assert_eq!(
            read_in(&workspaces, &notes).map(|l| l.project),
            Some("blog".to_string())
        );
    }

    #[test]
    fn the_file_sits_beside_the_sessions_of_that_folder() {
        // Not in `~/.blazer/link.toml`: a machine-wide file is what the old
        // `sync_slug` already was.
        let tmp = tempfile::tempdir().unwrap();
        let workspaces = tmp.path().join("workspaces");
        let project = workspace(tmp.path(), "proyectos").join("blazer");
        std::fs::create_dir_all(&project).unwrap();

        let path = write_in(&workspaces, &project, "blazer").unwrap();

        assert_eq!(
            path,
            workspaces
                .join(blazer_core::workspace_id_from_path(&project))
                .join("link.toml")
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("project = \"blazer\""), "{text}");
    }

    #[test]
    fn a_folder_never_linked_names_no_project() {
        let tmp = tempfile::tempdir().unwrap();
        let workspaces = tmp.path().join("workspaces");
        let folder = workspace(tmp.path(), "sin-enlace");

        assert!(read_in(&workspaces, &folder).is_none());
    }

    #[test]
    fn the_old_machine_wide_link_still_answers_until_the_folder_has_its_own() {
        // `/link` used to write `[connection] sync_slug`, one per instalment.
        // An upgrade must not lose the link, and the folder's own file must
        // win the moment it exists.
        let tmp = tempfile::tempdir().unwrap();
        let workspaces = tmp.path().join("workspaces");
        let folder = workspace(tmp.path(), "portatil");

        assert_eq!(
            project_for(&workspaces, &folder, Some("viejo")),
            Some("viejo".to_string())
        );

        write_in(&workspaces, &folder, "nuevo").unwrap();
        assert_eq!(
            project_for(&workspaces, &folder, Some("viejo")),
            Some("nuevo".to_string())
        );
        // The legacy value is not a way in when it is not a usable slug.
        let other = workspace(tmp.path(), "otra");
        assert_eq!(project_for(&workspaces, &other, Some("../malo")), None);
    }

    #[test]
    fn a_broken_link_file_is_not_a_link() {
        // A hand-edited or half-written file must read as "not linked", not
        // crash the TUI on the way to the prompt.
        let tmp = tempfile::tempdir().unwrap();
        let workspaces = tmp.path().join("workspaces");
        let folder = workspace(tmp.path(), "roto");
        let path = link_file_in(&workspaces, &folder);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "project = [not toml").unwrap();

        assert!(read_in(&workspaces, &folder).is_none());
    }

    #[test]
    fn clearing_removes_the_file_and_clearing_again_is_not_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let workspaces = tmp.path().join("workspaces");
        let folder = workspace(tmp.path(), "efimero");
        write_in(&workspaces, &folder, "blog").unwrap();

        clear_in(&workspaces, &folder).unwrap();
        assert!(read_in(&workspaces, &folder).is_none());
        clear_in(&workspaces, &folder).unwrap();
    }

    #[test]
    fn the_announcement_carries_the_machine_and_the_folders_own_path() {
        // What the server needs to show «portatil · /home/user/proyectos/x»
        // in the Proyecto tab. The path is the folder as this machine spells
        // it: the two machines of one project have different ones on purpose.
        let tmp = tempfile::tempdir().unwrap();
        let folder = workspace(tmp.path(), "blazer");

        let body = announce_body(&folder, "portatil");

        assert_eq!(body["machine"], "portatil");
        assert_eq!(body["path"], folder.display().to_string());
        assert_eq!(
            announce_url("http://server:8080/", "simracing"),
            "http://server:8080/api/projects/simracing/folders"
        );
    }

    #[test]
    fn the_picker_reads_the_servers_projects_by_name_and_slug() {
        // The list used to come from `session-sync/`, which a project created
        // in the web does not appear in. This is the server's own list.
        let body = serde_json::json!([
            { "slug": "simracing", "name": "Simracing", "hasAgent": true },
            { "slug": "blog", "name": "Blog", "hasAgent": false }
        ])
        .to_string();

        assert_eq!(
            projects_from_api(&body).unwrap(),
            vec![
                ServerProject {
                    slug: "simracing".into(),
                    name: "Simracing".into(),
                    instructions: String::new(),
                },
                ServerProject {
                    slug: "blog".into(),
                    name: "Blog".into(),
                    instructions: String::new(),
                },
            ]
        );
    }

    /// The project's instructions come in the same list the picker reads, and
    /// they are the text the web's chats of that project carry (DA5). A folder
    /// linked to it is a chat of that project, so the terminal gets them too.
    #[test]
    fn the_project_instructions_come_with_the_list() {
        let body = serde_json::json!([{
            "slug": "simracing",
            "name": "Simracing",
            "instructions": "  Responde siempre en español.\n"
        }])
        .to_string();

        let projects = projects_from_api(&body).unwrap();
        assert_eq!(projects[0].instructions, "Responde siempre en español.");
    }

    #[test]
    fn the_linked_projects_instructions_are_the_ones_the_turn_carries() {
        let body = serde_json::json!([
            { "slug": "blog", "name": "Blog", "instructions": "Escribe en gallego." },
            { "slug": "simracing", "name": "Simracing", "instructions": " Responde siempre en español. " }
        ])
        .to_string();
        let projects = projects_from_api(&body).unwrap();

        assert_eq!(
            instructions_for(&projects, "simracing").as_deref(),
            Some("Responde siempre en español.")
        );
        // A project linked to a folder that is not in the list any more, or one
        // that wrote nothing, adds no block to the prompt.
        assert_eq!(instructions_for(&projects, "borrado"), None);
        let silent = projects_from_api(&serde_json::json!([{ "slug": "blog" }]).to_string()).unwrap();
        assert_eq!(instructions_for(&silent, "blog"), None);
    }

    #[test]
    fn a_project_the_server_could_not_address_is_left_out_of_the_picker() {
        let body = serde_json::json!([
            { "slug": "../../etc", "name": "No" },
            { "slug": "blog", "name": "Blog" }
        ])
        .to_string();

        let projects = projects_from_api(&body).unwrap();
        assert_eq!(projects.len(), 1, "{projects:?}");
        assert_eq!(projects[0].slug, "blog");
    }

    #[test]
    fn a_project_without_a_name_shows_its_slug() {
        let body = serde_json::json!([{ "slug": "blog" }]).to_string();
        assert_eq!(
            projects_from_api(&body).unwrap(),
            vec![ServerProject {
                slug: "blog".into(),
                name: "blog".into(),
                instructions: String::new(),
            }]
        );
    }

    /// The project's memory index: the notes the prompt block can name, each
    /// one addressed the way `memory_read` takes it.
    #[test]
    fn the_memory_index_keeps_the_notes_with_a_name() {
        let entries = blazer_common::agentsmd::remote_memory_entries_from_json(
            &serde_json::json!([
                { "name": "decisiones.md", "title": "Decisiones" },
                { "name": "  " },
                { "title": "sin nombre" }
            ])
            .to_string(),
            blazer_core::tools::memory::SHARED_SCOPE,
        )
        .unwrap();

        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].name, "decisiones.md");
        assert_eq!(entries[0].scope, blazer_core::tools::memory::SHARED_SCOPE);
        assert_eq!(entries[0].title.as_deref(), Some("Decisiones"));
    }

    #[test]
    fn a_memory_index_that_is_not_a_list_names_no_notes() {
        let parse = |body: &str| {
            blazer_common::agentsmd::remote_memory_entries_from_json(
                body,
                blazer_core::tools::memory::SHARED_SCOPE,
            )
            .unwrap_or_default()
        };
        assert!(parse(r#"{"error":"nope"}"#).is_empty());
        assert!(parse("not json").is_empty());
    }

    #[test]
    fn the_tui_reader_understands_the_servers_fixed_answer() {
        // The same fixed text the server's route test answers with and the
        // core's reader checks (encargo 276): the three sides read one
        // contract, so they cannot drift apart in silence.
        let entries = blazer_common::agentsmd::remote_memory_entries_from_json(
            blazer_common::agentsmd::MEMORY_SCOPE_INDEX_JSON,
            blazer_core::tools::memory::SHARED_SCOPE,
        )
        .expect("the fixed answer is a list of notes");
        assert_eq!(entries.len(), 3, "{entries:?}");
        assert_eq!(entries[0].name, "decisiones.md");
        assert_eq!(entries[0].title.as_deref(), Some("Decisiones"));
        assert_eq!(
            entries[0].description.as_deref(),
            Some("Qué se decidió y cuándo abrirla")
        );
        // And the wrapper `GET /api/memory` has always answered is read too.
        let wrapped = format!(
            "{{\"entries\":{}}}",
            blazer_common::agentsmd::MEMORY_SCOPE_INDEX_JSON
        );
        let entries = blazer_common::agentsmd::remote_memory_entries_from_json(
            &wrapped,
            blazer_core::tools::memory::SHARED_SCOPE,
        )
        .expect("the wrapper is a list of notes too");
        assert_eq!(entries.len(), 3, "{entries:?}");
    }

    #[test]
    fn the_memory_index_lives_under_the_project_it_belongs_to() {
        assert_eq!(
            memory_index_url("http://localhost:8080/", "simracing"),
            "http://localhost:8080/api/memory/project:simracing"
        );
    }
}
