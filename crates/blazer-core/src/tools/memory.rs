use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Result};
use serde_json::Value;

/// Resolve a caller-supplied relative memory path under `base_dir`, rejecting any
/// attempt to escape it. The `path` argument of `memory_save` comes from the model
/// (LLM tool call), which can be steered via prompt injection; without this guard
/// a `path` like `../../../.bashrc` or `../../sessions/x/conversation.jsonl` would
/// write outside the memory scope and clobber arbitrary files — and these tools
/// ARE exposed on the unauthenticated web/coder surface. Allows nested subdirs but
/// no `..`, no absolute paths, no root/prefix components. Pure — unit-tested.
fn resolve_memory_rel_path(base_dir: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir => bail!("memory path must not contain '..': {rel}"),
            Component::RootDir | Component::Prefix(_) => {
                bail!("memory path must be relative: {rel}")
            }
        }
    }
    Ok(base_dir.join(rel_path))
}

/// Reject a `memory_read` path that resolves outside every known memory directory
/// (and the project-config allowlist). Uses lexical normalisation so it doesn't
/// depend on the file existing. Only enforced when a host manifest is present.
fn ensure_memory_path_allowed(path: &str, manifest: Option<&str>) -> Result<()> {
    fn norm(p: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for c in p.components() {
            match c {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                other => out.push(other.as_os_str()),
            }
        }
        out
    }

    let (ws, plat, global, project_root) = memory_dirs_from_manifest(manifest);
    let target = norm(Path::new(path));

    // Allowed: anything under a memory scope dir.
    let mut roots: Vec<PathBuf> = [ws, plat, global].into_iter().flatten().collect();
    // Allowed: the project-config files the indexer surfaces (AGENTS/CLAUDE .md).
    if let Some(root) = project_root.as_ref() {
        for name in [
            "AGENTS.md",
            "CLAUDE.md",
            ".blazer/AGENTS.md",
            ".blazer/CLAUDE.md",
        ] {
            if target == norm(&root.join(name)) {
                return Ok(());
            }
        }
        // Also allow the project's own .blazer memory dir, and the old
        // `<repo>/memory/` the index advertises as legacy: an entry that cannot
        // be opened is worse than no entry.
        roots.push(root.join(".blazer"));
        roots.push(root.join("memory"));
    }

    if roots.iter().any(|r| target.starts_with(&norm(r))) {
        Ok(())
    } else {
        bail!("memory_read path is outside the allowed memory directories: {path}")
    }
}

// =============================================================================
// Helpers — extract memory dir paths from host manifest
// =============================================================================

/// Whether this runtime is server-managed, i.e. the manifest gave us the
/// workspace/platform/global family. Used to tell a caller reaching for a
/// local-runtime scope that it does not exist here, instead of handing back an
/// empty index that reads like "nothing is saved".
fn has_remote_scopes(manifest: Option<&str>) -> bool {
    let (ws, plat, global, _) = memory_dirs_from_manifest(manifest);
    ws.is_some() || plat.is_some() || global.is_some()
}

/// The project root the host manifest names, if any.
pub(crate) fn project_root_from_manifest(manifest: Option<&str>) -> Option<PathBuf> {
    memory_dirs_from_manifest(manifest).3
}

fn memory_dirs_from_manifest(
    manifest: Option<&str>,
) -> (
    Option<PathBuf>,
    Option<PathBuf>,
    Option<PathBuf>,
    Option<PathBuf>,
) {
    let Some(manifest) = manifest else {
        return (None, None, None, None);
    };
    let Ok(v) = serde_json::from_str::<Value>(manifest) else {
        return (None, None, None, None);
    };
    // Support two manifest shapes:
    //   TUI direct:  /memory/{key}  (flat, from build_local_memory_manifest)
    //   Server full: /memory/dirs/{key}  (from build_host_capabilities_manifest)
    let get_path = |key: &str| {
        v.pointer(&format!("/memory/{}", key))
            .or_else(|| v.pointer(&format!("/memory/dirs/{}", key)))
            .or_else(|| v.get(key))
            .and_then(|p| p.as_str())
            .map(PathBuf::from)
    };
    // project_root: TUI puts it at /memory/project_root; server at /memory/workspace.projectRoot
    let project_root = get_path("project_root").or_else(|| {
        v.pointer("/workspace/projectRoot")
            .and_then(|p| p.as_str())
            .map(PathBuf::from)
    });
    (
        get_path("workspace"),
        get_path("platform"),
        get_path("global"),
        project_root,
    )
}

// =============================================================================
// Remote memory support (server mode)
// =============================================================================

/// The scope name a linked TUI uses for the project's memory **on the
/// server**, as opposed to `project`, which is the same folder's own memory on
/// this machine.
///
/// They coexist (decided 30-11, answer 6): `project` is this folder's notes and
/// nothing else sees them; `shared` is the project's memory on the server, the
/// one the web and every linked machine read. Neither replaces the other, and
/// the index shows both so the model can tell which one it is writing to.
pub const SHARED_SCOPE: &str = "shared";

/// The path `memory_read` takes for a note of the shared scope, and what the
/// index and the prompt list: `shared:nota.md`.
pub fn shared_note_path(name: &str) -> String {
    format!("{SHARED_SCOPE}:{name}")
}

/// Describes a remote memory backend (HTTP-backed shared scopes).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RemoteMemory {
    pub base_url: String,
    pub scopes: Vec<String>,
    /// The server's own name for the project scope, `project:<slug>`: what the
    /// HTTP routes take. `None` means the scope name travels as it is.
    #[serde(default, alias = "projectScope")]
    pub project_scope: Option<String>,
}

/// Parse the `/memory/remote` marker from a host manifest.
/// Returns `Some(RemoteMemory)` when the manifest contains a remote descriptor;
/// `None` for direct-mode or missing marker.
pub fn remote_memory_from_manifest(manifest: Option<&str>) -> Option<RemoteMemory> {
    let manifest = manifest?;
    let v: Value = serde_json::from_str(manifest).ok()?;

    let remote = v.pointer("/memory/remote")?;
    let base_url = remote.get("baseUrl")?.as_str()?.to_string();
    let scopes: Vec<String> = remote
        .get("scopes")?
        .as_array()?
        .iter()
        .filter_map(|s| s.as_str().map(String::from))
        .collect();
    let project_scope = remote
        .get("projectScope")
        .or_else(|| remote.get("project_scope"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if base_url.is_empty() || scopes.is_empty() {
        return None;
    }

    Some(RemoteMemory {
        base_url,
        scopes,
        project_scope,
    })
}

/// Where a project's notes live: the same folder `workspace` names.
///
/// Decided on 2026-11-30: **a project's memory lives in `~/.blazer`,
/// never inside the repository.** Until then `project` wrote `<repo>/memory/`,
/// so an agent's notes ended up in git unless somebody ignored them, and the
/// project had two homes that never spoke (`workspace` in
/// `~/.blazer/workspaces/<project>/memory/`, `project` in the repo).
///
/// The manifest's `workspace` wins when it is there: the alias has to be the
/// same folder, not a second one derived beside it. Without it — a local
/// runtime that only knows its project root — the folder is derived from the
/// root exactly as the TUI derives it (`blazer_workspaces_dir` plus
/// `workspace_id_from_path`), so both names still land in the same place.
fn project_memory_dir(
    workspace: Option<&Path>,
    project_root: Option<&Path>,
) -> Result<PathBuf> {
    if let Some(workspace) = workspace {
        return Ok(workspace.to_path_buf());
    }
    project_root
        .map(|root| {
            crate::blazer_workspaces_dir()
                .join(crate::workspace_id_from_path(root))
                .join("memory")
        })
        .ok_or_else(|| {
            anyhow::anyhow!("project memory dir not available: no workspace and no project_root")
        })
}

/// Where the memory TOOL reads and writes for a local scope that is not
/// `project` (see [`project_memory_dir`]).
///
///   * User  → `~/.blazer/`
///   * Local → `<project_root>/.blazer/`
///
/// This does NOT move where instruction files are found. The loader in
/// `blazer-common/src/agentsmd.rs` computes its own project root and scans it
/// for `AGENTS.md`/`CLAUDE.md` directly; it never calls this function.
fn local_scope_dir(scope: &str, project_root: Option<&Path>) -> Result<PathBuf> {
    match scope {
        "user" => Ok(crate::blazer_dir()),
        "local" => project_root
            .map(|root| root.join(".blazer"))
            .ok_or_else(|| anyhow::anyhow!("local memory dir not available: no project_root")),
        _ => bail!("scope '{}' is not a local scope", scope),
    }
}

pub(crate) fn resolve_scope_dir(scope: &str, manifest: Option<&str>) -> Result<PathBuf> {
    let (ws, plat, global, project_root) = memory_dirs_from_manifest(manifest);
    match scope {
        "workspace" => ws.ok_or_else(|| anyhow::anyhow!("workspace memory dir not available")),
        "platform" => plat.ok_or_else(|| anyhow::anyhow!("platform memory dir not available")),
        "global" => global.ok_or_else(|| anyhow::anyhow!("global memory dir not available")),
        // The local-runtime scope names. On a server-managed surface they name
        // nothing: a web session has no local project root, so `project` used to
        // resolve to a directory that simply did not exist and the index came
        // back empty — which a model reports, with total confidence, as "there
        // is nothing saved for this project". Observed live on 2026-08-16, on a
        // project whose memory was sitting in `workspace` the whole time.
        //
        // Saying which scope to use instead costs one line and turns a confident
        // wrong answer into a correction the model can act on.
        // `project` is the name the model is taught; `workspace` is the old
        // spelling of the same folder and is still answered here, in silence,
        // for a conversation that learned it (decided 11-12).
        "project" => project_memory_dir(ws.as_deref(), project_root.as_deref()),
        "user" | "local" => {
            if project_root.is_none() && has_remote_scopes(manifest) {
                bail!(
                    "scope '{scope}' does not exist on this surface — it is a local-runtime \
                     scope and this session is server-managed. Use 'project' for this \
                     session's project memory, 'platform' for surface preferences, or \
                     'global' for cross-surface notes."
                );
            }
            local_scope_dir(scope, project_root.as_deref())
        }
        other => bail!(
            // Three levels are what a model is taught; the older local names
            // above still answer when a session asks for them.
            "unknown scope '{}', use: global | platform | project",
            other
        ),
    }
}

// =============================================================================
// memory_index — build a JSON index of memory files with section line ranges
// =============================================================================

#[derive(serde::Serialize)]
struct SectionEntry {
    header: String,
    level: u8,
    line_start: usize,
    line_end: usize,
}

#[derive(serde::Serialize)]
struct FileEntry {
    path: String,
    size_bytes: u64,
    sections: Vec<SectionEntry>,
}

#[derive(serde::Serialize)]
struct ScopeIndex {
    dir: String,
    files: Vec<FileEntry>,
    /// Set only on the old `<repo>/memory/` entry, to say what it is and what
    /// to do about it. Everywhere else it is absent from the JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

impl ScopeIndex {
    fn of(dir: &Path, files: Vec<FileEntry>) -> Self {
        Self {
            dir: dir.display().to_string(),
            files,
            note: None,
        }
    }
}

fn index_directory(dir: &Path) -> Vec<FileEntry> {
    let mut entries = Vec::new();

    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return entries;
    };

    let mut paths: Vec<PathBuf> = read_dir.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        if path.is_dir() {
            // Recurse one level — subdirs like memory/frontend/
            let sub_entries = index_directory(&path);
            entries.extend(sub_entries);
            continue;
        }

        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }

        let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let content = std::fs::read_to_string(&path).unwrap_or_default();
        let sections = parse_sections(&content);

        entries.push(FileEntry {
            path: path.display().to_string(),
            size_bytes,
            sections,
        });
    }

    entries
}

fn parse_sections(content: &str) -> Vec<SectionEntry> {
    let lines: Vec<&str> = content.lines().collect();
    let mut sections: Vec<SectionEntry> = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start_matches('#');
        let hashes = line.len() - trimmed.len();
        if hashes == 0 || hashes > 6 || !line.starts_with('#') {
            continue;
        }
        let level = hashes as u8;
        let header = trimmed.trim().to_string();
        if header.is_empty() {
            continue;
        }

        // Close the previous section
        if let Some(prev) = sections.last_mut() {
            if prev.line_end == 0 {
                prev.line_end = i; // exclusive end = this header's line
            }
        }

        sections.push(SectionEntry {
            header,
            level,
            line_start: i + 1, // 1-indexed
            line_end: 0,       // will be filled in
        });
    }

    // Close the last section
    if let Some(last) = sections.last_mut() {
        if last.line_end == 0 {
            last.line_end = lines.len();
        }
    }

    sections
}

/// Scan AGENTS.md / CLAUDE.md in `project_root` and return lightweight index entries.
fn index_project_config_files(project_root: &Path) -> Vec<FileEntry> {
    [
        "AGENTS.md",
        "CLAUDE.md",
        ".blazer/AGENTS.md",
        ".blazer/CLAUDE.md",
    ]
    .iter()
    .filter_map(|name| {
        let path = project_root.join(name);
        if !path.is_file() {
            return None;
        }
        let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let content = std::fs::read_to_string(&path).unwrap_or_default();
        let sections = parse_sections(&content);
        Some(FileEntry {
            path: path.display().to_string(),
            size_bytes,
            sections,
        })
    })
    .collect()
}

/// The `<project_root>/memory/` folder `project` wrote into until 30-11, as an
/// index entry of its own.
///
/// Notes there are **not** deleted or moved automatically — the decision was
/// that the index shows them marked as old and inside the repo, so the agent
/// can read one and save it again in `project` if it is worth keeping.
fn legacy_project_memory_index(
    project_root: Option<&Path>,
    workspace: Option<&Path>,
) -> Option<(String, ScopeIndex)> {
    let legacy = project_root?.join("memory");
    if workspace.is_some_and(|workspace| workspace == legacy.as_path()) {
        return None;
    }
    let files = index_directory(&legacy);
    if files.is_empty() {
        return None;
    }
    let mut index = ScopeIndex::of(&legacy, files);
    index.note = Some(
        "Old project memory: notes the `project` scope used to write inside the repository. \
         Nothing is written here any more — `project` is another name for `workspace` and \
         lives under ~/.blazer. Read a note with memory_read and save it again with \
         memory_save in `project` to keep it; nothing here is deleted or moved automatically."
            .to_string(),
    );
    Some(("project_legacy".to_string(), index))
}

/// The shared scope's index, as the server answers it.
///
/// A failure is not an error for the whole index: it becomes a `note` on the
/// scope saying it could not be read, because an empty list with no note is
/// exactly what a model reports as «there is nothing saved».
async fn fetch_shared_index(
    remote: &RemoteMemory,
    token: Option<&str>,
) -> Result<ScopeIndex, String> {
    let scope = remote
        .project_scope
        .clone()
        .unwrap_or_else(|| SHARED_SCOPE.to_string());
    let url = format!("{}/api/memory/{}", remote.base_url, scope);
    let client = HttpMemoryRemote::for_linked_project(remote, token);
    let resp = reqwest::Client::new()
        .get(&url)
        .bearer_auth(&client.token)
        // The same 10 s the TUI's own reader gives this request: an index
        // that hangs must not hang the turn that asked for it.
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let body = resp.text().await.map_err(|e| e.to_string())?;
    // One parser shared with the TUI's reader (folder_link): the bare list
    // the per-scope route answers and the {"entries":[…]} wrapper alike. A
    // body that is not a list of notes is an error here, not an empty index
    // — an empty index reads as «nothing saved».
    let entries = blazer_common::agentsmd::remote_memory_entries_from_json(&body, SHARED_SCOPE)
        .ok_or_else(|| "the answer is not a list of notes".to_string())?;
    let files = entries
        .iter()
        .map(|entry| FileEntry {
            path: shared_note_path(&entry.name),
            size_bytes: 0,
            sections: Vec::new(),
        })
        .collect();
    Ok(ScopeIndex {
        dir: format!("server:{scope}"),
        files,
        note: Some(
            "The project's memory on the server: the web and every machine linked to this \
             project see these notes. Save here with memory_save(scope=\"shared\"); this \
             machine's own notes live in the `project` scope."
                .to_string(),
        ),
    })
}

pub async fn memory_index(
    args: &Value,
    manifest: Option<&str>,
    remote_token: Option<&str>,
) -> Result<String> {
    let scope = args.get("scope").and_then(|s| s.as_str()).unwrap_or("all");

    let remote = remote_memory_from_manifest(manifest);
    let (ws_dir, plat_dir, global_dir, project_root) = memory_dirs_from_manifest(manifest);

    let mut result = serde_json::Map::new();

    let build_scope = |dir: Option<PathBuf>| -> Option<ScopeIndex> {
        let dir = dir?;
        Some(ScopeIndex::of(&dir, index_directory(&dir)))
    };

    // Computed before the match: the arms below take `project_root` and
    // `ws_dir` by value.
    let legacy = legacy_project_memory_index(project_root.as_deref(), ws_dir.as_deref());

    // Helper to fetch remote index for a scope
    let _fetch_remote_index = |scope: &str| -> Option<serde_json::Value> {
        let remote = remote.as_ref()?;
        if !is_remote_scope(scope, &Some(remote.clone())) {
            return None;
        }
        // Note: This is a sync wrapper for the async remote call
        // In practice, the caller should use the async version
        None
    };

    match scope {
        "all" => {
            // The shared scope is the one remote call the index makes: it is
            // the project's notes on the server, and without it the model
            // reads an index of this machine only and answers «there is
            // nothing saved for this project» with total confidence.
            if is_remote_scope(SHARED_SCOPE, &remote) {
                if let Some(remote) = remote.as_ref() {
                    match fetch_shared_index(remote, remote_token).await {
                        Ok(index) => {
                            result.insert(SHARED_SCOPE.into(), serde_json::to_value(index)?);
                        }
                        Err(error) => {
                            result.insert(
                                SHARED_SCOPE.into(),
                                serde_json::to_value(ScopeIndex {
                                    dir: "server".to_string(),
                                    files: Vec::new(),
                                    note: Some(format!(
                                        "The project's shared memory could not be read: {error}. \
                                         This is not evidence that nothing is saved there."
                                    )),
                                })?,
                            );
                        }
                    }
                }
            }
            if let Some(idx) = build_scope(ws_dir) {
                // The level is called `project` now, and `all` is the answer a
                // model reads to learn the names. `workspace` still answers when
                // a session asks for it by that name.
                result.insert("project".into(), serde_json::to_value(idx)?);
            }
            if let Some(idx) = build_scope(plat_dir) {
                result.insert("platform".into(), serde_json::to_value(idx)?);
            }
            if let Some(idx) = build_scope(global_dir) {
                result.insert("global".into(), serde_json::to_value(idx)?);
            }
            if let Some(root) = project_root {
                let config_files = index_project_config_files(&root);
                if !config_files.is_empty() {
                    result.insert(
                        "project_config".into(),
                        serde_json::to_value(ScopeIndex::of(&root, config_files))?,
                    );
                }
            }
            if let Some((key, index)) = &legacy {
                result.insert(key.clone(), serde_json::to_value(index)?);
            }
        }
        "workspace" => {
            if is_remote_scope("workspace", &remote) {
                // Remote scope - would need async call here
                // For now, return empty for remote scopes in sync context
            } else if let Some(idx) = build_scope(ws_dir) {
                result.insert("workspace".into(), serde_json::to_value(idx)?);
            }
        }
        "platform" => {
            if is_remote_scope("platform", &remote) {
                // Remote scope - would need async call here
            } else if let Some(idx) = build_scope(plat_dir) {
                result.insert("platform".into(), serde_json::to_value(idx)?);
            }
        }
        "global" => {
            if is_remote_scope("global", &remote) {
                // Remote scope - would need async call here
            } else if let Some(idx) = build_scope(global_dir) {
                result.insert("global".into(), serde_json::to_value(idx)?);
            }
        }
        "shared" => {
            let Some(remote) = remote
                .as_ref()
                .filter(|r| r.scopes.iter().any(|s| s == SHARED_SCOPE))
            else {
                bail!(
                    "scope 'shared' does not exist on this surface — it is the project's memory \
                     on the server, and this session is not linked to a server project. Use \
                     'project' for this folder's own memory."
                );
            };
            match fetch_shared_index(remote, remote_token).await {
                Ok(index) => {
                    result.insert(SHARED_SCOPE.into(), serde_json::to_value(index)?);
                }
                Err(error) => bail!("the project's shared memory could not be read: {error}"),
            }
        }
        "project_config" => {
            if let Some(root) = project_root {
                let config_files = index_project_config_files(&root);
                result.insert(
                    "project_config".into(),
                    serde_json::to_value(ScopeIndex::of(&root, config_files))?,
                );
            }
        }
        "user" | "project" | "local" => {
            let dir = if scope == "project" {
                project_memory_dir(ws_dir.as_deref(), project_root.as_deref()).ok()
            } else {
                local_scope_dir(scope, project_root.as_deref()).ok()
            };
            if let Some(idx) = build_scope(dir) {
                result.insert(scope.to_string(), serde_json::to_value(idx)?);
            }
            if let Some((key, index)) = &legacy {
                result.insert(key.clone(), serde_json::to_value(index)?);
            }
        }
        other => bail!(
            // Three levels are what a model is taught; the older local names
            // still answer when a session asks for them.
            "unknown scope '{}', use: global | platform | project",
            other
        ),
    }

    if result.is_empty() {
        return Ok(serde_json::to_string_pretty(&serde_json::json!({
            "scope": scope,
            "files": [],
            "note": "Memory directory is empty or not configured."
        }))?);
    }

    Ok(serde_json::to_string_pretty(&result)?)
}

// =============================================================================
// memory_read — read a memory file, optionally just one section
// =============================================================================

pub async fn memory_read(
    args: &Value,
    manifest: Option<&str>,
    remote_token: Option<&str>,
) -> Result<String> {
    let path = args
        .get("path")
        .and_then(|p| p.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing 'path' argument"))?;

    let section = args
        .get("section")
        .and_then(|s| s.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // `shared:nota.md` is a note of the project's memory on the server, which
    // no filesystem on this machine has. Its name is what the index and the
    // prompt list, so the model never has to guess a URL.
    if let Some(name) = path.strip_prefix(&format!("{SHARED_SCOPE}:")) {
        let remote = remote_memory_from_manifest(manifest)
            .filter(|r| r.scopes.iter().any(|s| s == SHARED_SCOPE))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "'{path}' is the project's memory on the server, and this session is not \
                     linked to one. Use memory_index to see this folder's own notes."
                )
            })?;
        let client = HttpMemoryRemote::for_linked_project(&remote, remote_token);
        let content = client.get(SHARED_SCOPE, name).await?;
        return Ok(match section {
            Some(_) => slice_section(&content, section.unwrap(), path)?,
            None => content,
        });
    }

    // When a host manifest is present (web/coder/server surfaces), confine reads to
    // the known memory directories + project config files. Without this, the model
    // could read any file on the server (e.g. /etc/passwd) via an absolute path —
    // and memory_read is exposed on the unauthenticated web surface. On local
    // surfaces with no manifest the agent already has free fs access by design.
    if manifest.is_some() {
        ensure_memory_path_allowed(path, manifest)?;
    }

    let content = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read '{}': {}", path, e))?;

    match section {
        Some(header_query) => slice_section(&content, header_query, path),
        None => Ok(content),
    }
}

/// One section of a note by (part of) its header, or the error that lists the
/// ones it does have. Shared by the local and the server read paths: the
/// answer must read the same whichever memory the note came from.
fn slice_section(content: &str, header_query: &str, path: &str) -> Result<String> {
    let lines: Vec<&str> = content.lines().collect();
    let sections = parse_sections(content);

    let hit = sections.iter().find(|s| {
        s.header
            .to_lowercase()
            .contains(&header_query.to_lowercase())
    });

    match hit {
        Some(s) => {
            let start = s.line_start.saturating_sub(1);
            let end = s.line_end.min(lines.len());
            Ok(lines[start..end].join("\n"))
        }
        None => bail!(
            "section '{}' not found in '{}'. Available sections: {}",
            header_query,
            path,
            sections
                .iter()
                .map(|s| format!("'{}' (L{}–{})", s.header, s.line_start, s.line_end))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

// =============================================================================
// H1 extraction + MEMORY.md index helpers
// =============================================================================

/// Extract the text of the first H1 heading from markdown content.
/// Returns None if there is no `# Title` line.
pub fn extract_h1_title(content: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let title = rest.trim();
            if !title.is_empty() {
                return Some(title.to_string());
            }
        }
    }
    None
}

// =============================================================================
// Note descriptions — one line, in the note's frontmatter and in the index
// =============================================================================

// The rule lives in blazer-common so this save path and the index readers
// (the TUI's and this crate's own) cannot drift to two different caps or two
// different sanitisers.
pub use blazer_common::agentsmd::{sanitize_description, MAX_DESCRIPTION_CHARS};

/// The byte range of a note's frontmatter fields: the lines between the
/// opening `---` and the closing one. `None` when the content does not open
/// with a frontmatter we recognise — an opening delimiter without its closing
/// one is body text, not a header.
fn frontmatter_fields(content: &str) -> Option<(usize, usize)> {
    let open = if content.starts_with("---\r\n") {
        5
    } else if content.starts_with("---\n") {
        4
    } else {
        return None;
    };
    let rest = &content[open..];
    let mut pos = 0;
    loop {
        let end = rest[pos..].find('\n').map(|i| pos + i).unwrap_or(rest.len());
        if rest[pos..end].trim_end_matches('\r') == "---" {
            return Some((open, open + pos));
        }
        if end == rest.len() {
            return None;
        }
        pos = end + 1;
    }
}

/// Quote a description as a YAML double-quoted scalar. After
/// [`sanitize_description`] the only characters that could break the line are
/// the quote and the backslash, and both are escaped here.
fn quote_description(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The inverse of [`quote_description`]; a value that is not quoted is taken
/// as it is, so a hand-written frontmatter still reads.
fn unquote_description(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        value[1..value.len() - 1]
            .replace("\\\\", "\\")
            .replace("\\\"", "\"")
    } else {
        value.to_string()
    }
}

/// The description a note carries in its frontmatter, if any.
pub fn note_description(content: &str) -> Option<String> {
    let (start, end) = frontmatter_fields(content)?;
    content[start..end].lines().find_map(|line| {
        let value = line.trim().strip_prefix("description:")?.trim();
        Some(unquote_description(value))
    })
}

/// The content to write for a note, with its description where it belongs.
///
/// * `description` is the tool argument. When it is given it wins: it is
///   merged into the frontmatter the content already has (the other fields
///   are kept), or a frontmatter is opened when the content has none.
/// * When the argument is absent, a content that already carries its own
///   frontmatter is left byte for byte as it is — that header was written on
///   purpose — and any other content gets `previous` back, so updating a note
///   without passing the argument does not lose the description it had.
pub fn merge_note_description(
    content: &str,
    description: Option<&str>,
    previous: Option<&str>,
) -> String {
    let argument = description
        .map(sanitize_description)
        .filter(|d| !d.is_empty());
    match frontmatter_fields(content) {
        Some((start, end)) => {
            let Some(d) = argument else {
                return content.to_string();
            };
            let line = format!("description: {}\n", quote_description(&d));
            let mut merged = String::with_capacity(content.len() + line.len());
            merged.push_str(&content[..start]);
            let mut replaced = false;
            for field in content[start..end].split_inclusive('\n') {
                if !replaced && field.trim_start().starts_with("description:") {
                    merged.push_str(&line);
                    replaced = true;
                } else {
                    merged.push_str(field);
                }
            }
            if !replaced {
                merged.push_str(&line);
            }
            merged.push_str(&content[end..]);
            merged
        }
        None => {
            let d = argument.or_else(|| {
                previous
                    .map(sanitize_description)
                    .filter(|d| !d.is_empty())
            });
            match d {
                Some(d) => format!(
                    "---\ndescription: {}\n---\n{}",
                    quote_description(&d),
                    content
                ),
                None => content.to_string(),
            }
        }
    }
}

/// Add or update an entry in `<scope_dir>/MEMORY.md`.
/// Entry format: `- [rel_path](rel_path) — text`, where the text is the
/// note's description when it has one and its H1 title otherwise: the index
/// is what the model reads to choose which note to open, and a title alone
/// did not say what the note was for.
/// If MEMORY.md doesn't exist, creates it with a header.
/// If the entry for `rel_path` already exists, updates its line in-place (no duplicate).
pub fn upsert_memory_index_entry(
    scope_dir: &std::path::Path,
    rel_path: &str,
    title: &str,
    description: Option<&str>,
) -> anyhow::Result<()> {
    let memory_md_path = scope_dir.join("MEMORY.md");
    let text = match description.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => d,
        None => title,
    };
    let entry_line = format!("- [{}]({}) — {}", rel_path, rel_path, text);

    let existing = if memory_md_path.exists() {
        std::fs::read_to_string(&memory_md_path)
            .map_err(|e| anyhow::anyhow!("cannot read MEMORY.md: {}", e))?
    } else {
        "# MEMORY.md\n\n".to_string()
    };

    let link_target = format!("]({})", rel_path);
    let has_entry = existing
        .lines()
        .any(|l| l.trim_start_matches('-').trim().contains(&link_target));

    let updated = if has_entry {
        let lines: Vec<String> = existing
            .lines()
            .map(|l| {
                if l.trim_start_matches('-').trim().contains(&link_target) {
                    entry_line.clone()
                } else {
                    l.to_string()
                }
            })
            .collect();
        let mut out = lines.join("\n");
        if existing.ends_with('\n') {
            out.push('\n');
        }
        out
    } else {
        let mut out = existing;
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&entry_line);
        out.push('\n');
        out
    };

    std::fs::write(&memory_md_path, updated)
        .map_err(|e| anyhow::anyhow!("cannot write MEMORY.md: {}", e))?;
    Ok(())
}

/// Drop the entry for `rel_path` from `<scope_dir>/MEMORY.md`.
///
/// The counterpart `upsert_memory_index_entry` never had. Without it a deleted
/// note stays advertised in the index, and the agent reads "this exists", goes
/// to fetch it, and finds nothing — worse than either state, because the index
/// is what it trusts to know what it remembers.
///
/// Matches on the link target rather than the whole line, exactly as the upsert
/// does, so an entry whose title drifted from the file's H1 is still found.
///
/// A missing index, or an entry that was never there, is not an error: the
/// caller has just deleted a file and the goal is that nothing points at it.
pub fn remove_memory_index_entry(
    scope_dir: &std::path::Path,
    rel_path: &str,
) -> anyhow::Result<()> {
    let memory_md_path = scope_dir.join("MEMORY.md");
    if !memory_md_path.exists() {
        return Ok(());
    }
    let existing = std::fs::read_to_string(&memory_md_path)
        .map_err(|e| anyhow::anyhow!("cannot read MEMORY.md: {}", e))?;

    let link_target = format!("]({})", rel_path);
    let kept: Vec<&str> = existing
        .lines()
        .filter(|line| !line.trim_start_matches('-').trim().contains(&link_target))
        .collect();
    if kept.len() == existing.lines().count() {
        return Ok(());
    }

    let mut out = kept.join("\n");
    if existing.ends_with('\n') {
        out.push('\n');
    }
    std::fs::write(&memory_md_path, out)
        .map_err(|e| anyhow::anyhow!("cannot write MEMORY.md: {}", e))?;
    Ok(())
}

// =============================================================================
// Remote memory trait + HTTP implementation
// =============================================================================

/// Trait for remote memory operations. Abstracted for testability.
#[async_trait::async_trait]
pub trait MemoryRemote: Send + Sync {
    async fn index(&self) -> Result<String>;
    async fn get(&self, scope: &str, name: &str) -> Result<String>;
    async fn put(&self, scope: &str, name: &str, content: &str) -> Result<()>;
    async fn delete(&self, scope: &str, name: &str) -> Result<()>;
}

/// HTTP-backed remote memory client for server mode.
pub struct HttpMemoryRemote {
    base_url: String,
    token: String,
    /// `project:<slug>` — the server's name for the project scope. `shared` is
    /// how this side calls it; the server has never heard of that word.
    project_scope: Option<String>,
}

impl HttpMemoryRemote {
    pub fn new(base_url: String, token: String) -> Self {
        Self {
            base_url,
            token,
            project_scope: None,
        }
    }

    /// The client a linked TUI builds: `shared` travels as the project scope
    /// the server knows, and the credential is the one `/login` minted (the
    /// `BLAZER_SERVER_TOKEN` environment variable is not set on a person's
    /// machine, which is why the first attempt at this read nothing).
    pub fn for_linked_project(remote: &RemoteMemory, token: Option<&str>) -> Self {
        Self {
            base_url: remote.base_url.clone(),
            token: token.unwrap_or_default().to_string(),
            project_scope: remote.project_scope.clone(),
        }
    }

    fn path_scope(&self, scope: &str) -> String {
        if scope == SHARED_SCOPE {
            self.project_scope
                .clone()
                .unwrap_or_else(|| SHARED_SCOPE.to_string())
        } else {
            scope.to_string()
        }
    }
}

#[async_trait::async_trait]
impl MemoryRemote for HttpMemoryRemote {
    async fn index(&self) -> Result<String> {
        let url = format!("{}/api/memory", self.base_url);
        let resp = reqwest::Client::new()
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("failed to fetch memory index: {}", e))?;

        if !resp.status().is_success() {
            bail!("memory index request failed: {}", resp.status());
        }

        resp.text()
            .await
            .map_err(|e| anyhow::anyhow!("failed to read memory index response: {}", e))
    }

    async fn get(&self, scope: &str, name: &str) -> Result<String> {
        let url = format!(
            "{}/api/memory/{}/{}",
            self.base_url,
            self.path_scope(scope),
            name
        );
        let resp = reqwest::Client::new()
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("failed to fetch memory file: {}", e))?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            bail!("memory file not found: {}/{}", scope, name);
        }

        if !resp.status().is_success() {
            bail!("memory get request failed: {}", resp.status());
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("failed to parse memory response: {}", e))?;

        body.get("content")
            .and_then(|c| c.as_str())
            .map(String::from)
            .ok_or_else(|| anyhow::anyhow!("invalid memory response format"))
    }

    async fn put(&self, scope: &str, name: &str, content: &str) -> Result<()> {
        let url = format!(
            "{}/api/memory/{}/{}",
            self.base_url,
            self.path_scope(scope),
            name
        );
        let body = serde_json::json!({ "content": content });

        let resp = reqwest::Client::new()
            .put(&url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("failed to save memory file: {}", e))?;

        if !resp.status().is_success() {
            bail!("memory put request failed: {}", resp.status());
        }

        Ok(())
    }

    async fn delete(&self, scope: &str, name: &str) -> Result<()> {
        let url = format!(
            "{}/api/memory/{}/{}",
            self.base_url,
            self.path_scope(scope),
            name
        );
        let resp = reqwest::Client::new()
            .delete(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("failed to delete memory file: {}", e))?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            bail!("memory file not found: {}/{}", scope, name);
        }

        if !resp.status().is_success() {
            bail!("memory delete request failed: {}", resp.status());
        }

        Ok(())
    }
}

/// Check if a scope is remote according to the manifest.
fn is_remote_scope(scope: &str, remote: &Option<RemoteMemory>) -> bool {
    match remote {
        Some(r) => r.scopes.iter().any(|s| s == scope),
        None => false,
    }
}

// =============================================================================
// memory_save — write a markdown file to the correct scope directory
// =============================================================================

pub async fn memory_save(
    args: &Value,
    manifest: Option<&str>,
    remote_token: Option<&str>,
) -> Result<String> {
    let scope = args.get("scope").and_then(|s| s.as_str()).ok_or_else(|| {
        anyhow::anyhow!("missing 'scope' argument (global | platform | project)")
    })?;

    let rel_path = args
        .get("path")
        .and_then(|p| p.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing 'path' argument (e.g. 'frontend.md')"))?;

    let content = args
        .get("content")
        .and_then(|c| c.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing 'content' argument"))?;

    let description = args.get("description").and_then(|d| d.as_str());

    // Check if this scope is remote
    let remote = remote_memory_from_manifest(manifest);
    if is_remote_scope(scope, &remote) {
        let remote = remote.unwrap();
        let client = HttpMemoryRemote::for_linked_project(&remote, remote_token);
        // The server reads the note it is about to overwrite, so the
        // description an update does not pass is preserved there; here only
        // the argument is merged into the content's own frontmatter.
        let merged = merge_note_description(content, description, None);
        client.put(scope, rel_path, &merged).await?;
        return Ok(format!(
            "Memory saved to the project on the server [{scope}] {}. The web and every machine \
             linked to this project see it; this folder's own notes are in [project].",
            rel_path
        ));
    }

    let base_dir = resolve_scope_dir(scope, manifest)?;
    let target = resolve_memory_rel_path(&base_dir, rel_path)?;

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            anyhow::anyhow!("cannot create directory '{}': {}", parent.display(), e)
        })?;
    }

    // The description an update does not pass is the one the note already
    // has: read it before the overwrite, so saving again without the
    // argument does not lose it.
    let previous = std::fs::read_to_string(&target)
        .ok()
        .and_then(|old| note_description(&old));
    // A content with a header of its own that says nothing about the
    // description has not dropped it either: the old one goes into that header.
    let description = description
        .filter(|d| !d.trim().is_empty())
        .or_else(|| previous.as_deref().filter(|_| note_description(content).is_none()));
    let merged = merge_note_description(content, description, previous.as_deref());

    std::fs::write(&target, &merged)
        .map_err(|e| anyhow::anyhow!("cannot write '{}': {}", target.display(), e))?;

    // Auto-update MEMORY.md index: the note's description when it has one,
    // its H1 title otherwise.
    if let Some(title) = extract_h1_title(&merged) {
        let _ = upsert_memory_index_entry(
            &base_dir,
            rel_path,
            &title,
            note_description(&merged).as_deref(),
        );
    }

    Ok(format!("Memory saved to [{scope}] {}", target.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn deleting_a_note_takes_it_out_of_the_index() {
        // The bug this closes: the panel is the only way to delete a memory
        // file, and it removed the file while leaving MEMORY.md advertising it.
        // The agent trusts that index to know what it remembers.
        let dir = tempfile::tempdir().unwrap();
        upsert_memory_index_entry(dir.path(), "notes/one.md", "Primera", None).unwrap();
        upsert_memory_index_entry(dir.path(), "notes/two.md", "Segunda", None).unwrap();

        remove_memory_index_entry(dir.path(), "notes/one.md").unwrap();

        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(!index.contains("notes/one.md"), "the deleted note is gone");
        assert!(index.contains("notes/two.md"), "its neighbour survives");
        assert!(index.contains("# MEMORY.md"), "the header survives");
    }

    #[test]
    fn a_drifted_title_does_not_hide_the_entry() {
        // Matching the link target and not the whole line, same as the upsert:
        // a title edited in the file no longer matches what the index recorded,
        // and matching on it would leave the entry behind.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("MEMORY.md"),
            "# MEMORY.md\n\n- [a.md](a.md) — un titulo que ya no coincide\n",
        )
        .unwrap();
        remove_memory_index_entry(dir.path(), "a.md").unwrap();
        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(!index.contains("a.md"));
    }

    #[test]
    fn removing_what_was_never_indexed_is_not_a_failure() {
        // The caller has just deleted a file; the goal is that nothing points
        // at it. A missing index already satisfies that.
        let dir = tempfile::tempdir().unwrap();
        assert!(remove_memory_index_entry(dir.path(), "ghost.md").is_ok());

        upsert_memory_index_entry(dir.path(), "real.md", "Real", None).unwrap();
        assert!(remove_memory_index_entry(dir.path(), "ghost.md").is_ok());
        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(index.contains("real.md"), "an unrelated entry is untouched");
    }

    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn h1_extracted_from_first_heading() {
        let content = "# My Great Feature\n\nSome content here.\n\n## Subsection\n\nMore.";
        assert_eq!(
            extract_h1_title(content),
            Some("My Great Feature".to_string())
        );
    }

    #[test]
    fn memory_save_rel_path_rejects_traversal() {
        let base = Path::new("/var/lib/blazer/memory");
        // Nested subdirs are fine.
        assert!(resolve_memory_rel_path(base, "notes/frontend.md").is_ok());
        assert!(resolve_memory_rel_path(base, "feature.md").is_ok());
        // Escapes are rejected.
        assert!(resolve_memory_rel_path(base, "../../../.bashrc").is_err());
        assert!(resolve_memory_rel_path(base, "../sessions/x/conversation.jsonl").is_err());
        assert!(resolve_memory_rel_path(base, "/etc/passwd").is_err());
    }

    #[test]
    fn memory_read_confined_to_memory_dirs_when_manifest_present() {
        let manifest = serde_json::json!({
            "memory": {
                "workspace": "/data/ws/.blazer",
                "platform": "/data/platform",
                "global": "/data/global"
            }
        })
        .to_string();
        // Inside a scope dir → allowed.
        assert!(ensure_memory_path_allowed("/data/ws/.blazer/MEMORY.md", Some(&manifest)).is_ok());
        assert!(ensure_memory_path_allowed("/data/global/notes/x.md", Some(&manifest)).is_ok());
        // Outside every scope, or climbing out via `..` → rejected.
        assert!(ensure_memory_path_allowed("/etc/passwd", Some(&manifest)).is_err());
        assert!(
            ensure_memory_path_allowed("/data/ws/.blazer/../../secret", Some(&manifest)).is_err()
        );
    }

    // --- DA6: the project's memory on the server, beside this folder's own ---

    /// A tiny HTTP server that answers every connection with the same `body`:
    /// hands back `seen` the head and the body it got, so a test can prove the
    /// path, the credential and the payload without a second crate. It answers
    /// more than once because two links to one project are two requests.
    fn fake_server(
        answer: &'static str,
    ) -> (
        String,
        std::sync::mpsc::Receiver<(String, String)>,
    ) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // One answer per connection, and the listener stays up: the
            // two-machines test asks the same server twice, once per link.
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut head = Vec::new();
                let mut chunk = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    let read = stream.read(&mut chunk).unwrap();
                    if read == 0 {
                        break;
                    }
                    head.extend_from_slice(&chunk[..read]);
                }
                let head_text = String::from_utf8_lossy(&head).to_string();
                let length = head_text
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|n| n.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                let already = head
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map(|i| head.len() - (i + 4))
                    .unwrap_or(0);
                let mut body = head[head.len() - already..].to_vec();
                while body.len() < length {
                    let read = stream.read(&mut chunk).unwrap();
                    if read == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..read]);
                }
                let _ = tx.send((
                    head_text,
                    String::from_utf8_lossy(&body).to_string(),
                ));
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
                    answer.len(),
                    answer
                );
            }
        });
        (url, rx)
    }

    fn linked_manifest(workspace: &Path, server: &str) -> String {
        serde_json::json!({
            "memory": {
                "workspace": workspace.display().to_string(),
                "platform": workspace.join("platform").display().to_string(),
                "global": workspace.join("global").display().to_string(),
                "remote": {
                    "baseUrl": server,
                    "scopes": ["shared"],
                    "projectScope": "project:simracing"
                }
            }
        })
        .to_string()
    }

    #[tokio::test]
    async fn the_index_shows_this_folders_memory_and_the_projects_memory_on_the_server() {
        // Answer 6 of the design: the two memories coexist. The index is where
        // the model learns that, so it has to name both and say which is which.
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("aqui.md"), "# De este portatil\n").unwrap();

        let (server, seen) = fake_server(r#"[{"scope":"project:simracing","name":"nota.md","title":"Nota del proyecto"}]"#);
        let manifest = linked_manifest(&workspace, &server);

        let out = memory_index(&serde_json::json!({"scope": "all"}), Some(&manifest), Some("t0k"))
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();

        assert!(parsed["project"]["files"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("aqui.md"));
        assert_eq!(
            parsed["shared"]["files"][0]["path"], "shared:nota.md",
            "{parsed}"
        );
        let note = parsed["shared"]["note"].as_str().unwrap();
        assert!(note.contains("server"), "{note}");

        let (head, _) = seen.recv().unwrap();
        assert!(head.starts_with("GET /api/memory/project:simracing "), "{head}");
        assert!(
            head.to_ascii_lowercase().contains("authorization: bearer t0k"),
            "{head}"
        );
    }

    #[tokio::test]
    async fn saving_to_the_shared_scope_writes_on_the_server_not_on_this_machine() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (server, seen) = fake_server("{}");
        let manifest = linked_manifest(&workspace, &server);

        let out = memory_save(
            &serde_json::json!({
                "scope": "shared",
                "path": "precios.md",
                "content": "# Precios 2026\n"
            }),
            Some(&manifest),
            Some("t0k"),
        )
        .await
        .unwrap();

        assert!(out.contains("server"), "{out}");
        let (head, body) = seen.recv().unwrap();
        assert!(head.starts_with("PUT /api/memory/project:simracing/precios.md "), "{head}");
        assert!(body.contains("Precios 2026"), "{body}");
        // Nothing landed beside the local notes: the two memories are apart.
        assert!(!workspace.join("precios.md").exists());
    }

    #[tokio::test]
    async fn a_shared_note_is_read_from_the_server_and_can_be_sliced() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (server, seen) = fake_server(
            r##"{"content":"# Nota\n\n## Precios\n\n45 EUR\n"}"##,
        );
        let manifest = linked_manifest(&workspace, &server);

        let read = memory_read(
            &serde_json::json!({"path": "shared:nota.md"}),
            Some(&manifest),
            Some("t0k"),
        )
        .await
        .unwrap();
        assert!(read.contains("45 EUR"), "{read}");

        let (head, _) = seen.recv().unwrap();
        assert!(head.starts_with("GET /api/memory/project:simracing/nota.md "), "{head}");
    }

    /// DA6, the promise in one test: a note saved on one machine is in the
    /// other machine's index for the same project — different folder, different
    /// workspaces, one project scope on the server. The two manifests are two
    /// computers (`/home/user` and `D:` in the path are not needed for that;
    /// what makes them two is that neither workspace is the other's).
    #[tokio::test]
    async fn two_machines_linked_to_one_project_read_the_same_shared_note() {
        let tmp = tempfile::tempdir().unwrap();
        let laptop = tmp.path().join("laptop-ws");
        let workstation = tmp.path().join("workstation-ws");
        std::fs::create_dir_all(&laptop).unwrap();
        std::fs::create_dir_all(&workstation).unwrap();

        let (server, seen) = fake_server(r#"[{"name":"aprendido.md","title":"Aprendido"}]"#);
        let laptop_manifest = linked_manifest(&laptop, &server);
        let workstation_manifest = linked_manifest(&workstation, &server);

        let on_laptop: serde_json::Value = serde_json::from_str(
            &memory_index(&serde_json::json!({"scope": "shared"}), Some(&laptop_manifest), None)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(on_laptop["shared"]["files"][0]["path"], "shared:aprendido.md");

        let on_workstation: serde_json::Value = serde_json::from_str(
            &memory_index(&serde_json::json!({"scope": "shared"}), Some(&workstation_manifest), None)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            on_workstation["shared"]["files"][0]["path"], "shared:aprendido.md",
            "the note of one machine must be the other's too"
        );

        // And the two links asked for the same thing: one project scope on the
        // server, whatever the folder is called on each machine.
        let mut asked: Vec<String> = (0..2).map(|_| seen.recv().unwrap().0).collect();
        asked.sort();
        assert!(
            asked
                .iter()
                .all(|head| head.starts_with("GET /api/memory/project:simracing ")),
            "{asked:?}"
        );
    }

    #[tokio::test]
    async fn a_session_with_no_link_does_not_invent_a_shared_scope() {
        // Direct mode has no server project. Saying so beats an empty list that
        // reads as "the project has no notes".
        let tmp = tempfile::tempdir().unwrap();
        let manifest = serde_json::json!({
            "memory": { "workspace": tmp.path().display().to_string() }
        })
        .to_string();

        let err = memory_index(&serde_json::json!({"scope": "shared"}), Some(&manifest), None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("not linked"), "{err}");

        let err = memory_read(
            &serde_json::json!({"path": "shared:nota.md"}),
            Some(&manifest),
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("not linked"), "{err}");
    }

    #[test]
    fn h1_skips_h2_and_higher() {
        let content = "## H2 header\n\n# Actual H1";
        assert_eq!(extract_h1_title(content), Some("Actual H1".to_string()));
    }

    #[test]
    fn h1_none_when_no_heading() {
        let content = "Just prose, no headings here.";
        assert_eq!(extract_h1_title(content), None);
    }

    #[test]
    fn upsert_creates_memory_md_when_absent() {
        let dir = TempDir::new().unwrap();
        upsert_memory_index_entry(dir.path(), "feature.md", "My Feature", None).unwrap();
        let content = fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(content.contains("- [feature.md](feature.md) — My Feature"));
    }

    #[test]
    fn upsert_adds_entry_to_existing_memory_md() {
        let dir = TempDir::new().unwrap();
        let memory_md = dir.path().join("MEMORY.md");
        fs::write(
            &memory_md,
            "# MEMORY.md\n\n- [old.md](old.md) — Old thing\n",
        )
        .unwrap();
        upsert_memory_index_entry(dir.path(), "new.md", "New thing", None).unwrap();
        let content = fs::read_to_string(&memory_md).unwrap();
        assert!(content.contains("- [old.md](old.md) — Old thing"));
        assert!(content.contains("- [new.md](new.md) — New thing"));
    }

    #[test]
    fn upsert_updates_existing_entry_not_duplicates() {
        let dir = TempDir::new().unwrap();
        let memory_md = dir.path().join("MEMORY.md");
        fs::write(
            &memory_md,
            "# MEMORY.md\n\n- [feature.md](feature.md) — Old title\n",
        )
        .unwrap();
        upsert_memory_index_entry(dir.path(), "feature.md", "New title", None).unwrap();
        let content = fs::read_to_string(&memory_md).unwrap();
        assert_eq!(
            content.lines().filter(|l| l.contains("feature.md")).count(),
            1
        );
        assert!(content.contains("New title"));
        assert!(!content.contains("Old title"));
    }

    #[tokio::test]
    async fn memory_save_writes_to_user_scope() {
        // The user scope is `blazer_dir()`, so this test pins that and not
        // `HOME` (which only other tools' folders follow).
        let home = crate::test_support::blazer_home_guard();
        let fake_home = home.path().to_path_buf();
        fs::create_dir_all(&fake_home).unwrap();

        let manifest = serde_json::json!({}).to_string();
        let args = serde_json::json!({
            "scope": "user",
            "path": "prefs.md",
            "content": "# User Prefs\n\nLikes Rust.\n",
        });
        let result = memory_save(&args, Some(&manifest), None).await;

        let msg = result.expect("memory_save user should succeed");
        let written = fake_home.join("prefs.md");
        assert!(written.is_file(), "expected file at {}", written.display());
        let body = fs::read_to_string(&written).unwrap();
        assert!(body.contains("Likes Rust"));
        assert!(msg.contains("[user]"));

        let index = fs::read_to_string(fake_home.join("MEMORY.md")).unwrap();
        assert!(index.contains("prefs.md"));
        assert!(index.contains("User Prefs"));
    }

    /// Decided on 30-11: a project's memory lives in `~/.blazer`,
    /// never inside the repository. `project` is the old name of the same
    /// thing, so it writes where the design says — and git never sees a note.
    #[tokio::test]
    async fn memory_save_writes_project_notes_in_blazer_home_not_in_the_repo() {
        let blazer_home = crate::test_support::blazer_home_guard();
        let repo = TempDir::new().unwrap();
        let project_root = repo.path().join("project");
        fs::create_dir_all(&project_root).unwrap();

        // A local runtime that only knows its project root: no `workspace` in
        // the manifest, so the folder is derived from the root exactly as the
        // TUI derives it.
        let manifest = serde_json::json!({
            "memory": { "project_root": project_root.display().to_string() }
        })
        .to_string();

        let args = serde_json::json!({
            "scope": "project",
            "path": "conventions.md",
            "content": "# Conventions\n\nUse tabs.\n",
        });
        let msg = memory_save(&args, Some(&manifest), None)
            .await
            .expect("memory_save project should succeed");

        let written = blazer_home
            .path()
            .join("workspaces")
            .join(crate::workspace_id_from_path(&project_root))
            .join("memory")
            .join("conventions.md");
        assert!(
            written.is_file(),
            "expected {} — answer was: {msg}",
            written.display()
        );
        assert!(
            !project_root.join("memory").exists(),
            "nothing new may be written inside the repository: {}",
            project_root.join("memory").display()
        );
        let body = fs::read_to_string(&written).unwrap();
        assert!(body.contains("Use tabs."));
        assert!(msg.contains("[project]"));
    }

    /// The other side of the alias: the schema teaches `project`, and a session
    /// whose model still says `workspace` writes in that same folder. Both
    /// notes land side by side, or one of the two names is a second home.
    #[tokio::test]
    async fn workspace_and_project_are_one_folder() {
        let dir = TempDir::new().unwrap();
        let workspace_memory = dir.path().join("blazer-home/workspaces/x/memory");
        let project_root = dir.path().join("project");
        fs::create_dir_all(&project_root).unwrap();
        let manifest = serde_json::json!({
            "memory": {
                "workspace": workspace_memory.display().to_string(),
                "project_root": project_root.display().to_string(),
            }
        })
        .to_string();

        for (scope, name) in [("workspace", "viejo.md"), ("project", "nuevo.md")] {
            memory_save(
                &serde_json::json!({
                    "scope": scope,
                    "path": name,
                    "content": format!("# {scope}\n"),
                }),
                Some(&manifest),
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("memory_save {scope} failed: {error}"));
        }

        for name in ["viejo.md", "nuevo.md"] {
            assert!(
                workspace_memory.join(name).is_file(),
                "{name} did not land in the project's memory folder"
            );
        }
        assert!(!project_root.join("memory").exists());
    }

    /// The alias bit: when the manifest names the workspace folder, `project`
    /// is that same folder — not a second one derived beside it.
    #[tokio::test]
    async fn project_is_another_name_for_workspace_when_the_manifest_has_one() {
        let dir = TempDir::new().unwrap();
        let project_root = dir.path().join("project");
        let workspace_memory = dir.path().join("blazer-home/workspaces/x/memory");
        fs::create_dir_all(&project_root).unwrap();

        let manifest = serde_json::json!({
            "memory": {
                "workspace": workspace_memory.display().to_string(),
                "project_root": project_root.display().to_string(),
            }
        })
        .to_string();

        memory_save(
            &serde_json::json!({
                "scope": "project",
                "path": "alias.md",
                "content": "# Alias\n\nMisma carpeta.\n",
            }),
            Some(&manifest),
            None,
        )
        .await
        .expect("memory_save project should succeed");

        assert!(
            workspace_memory.join("alias.md").is_file(),
            "project must land in the manifest's workspace folder"
        );
        assert!(!project_root.join("memory").exists());
    }

    /// What an old `<repo>/memory/` gets: an index entry marked as old, so the
    /// agent can read it and save it again in `project`. Nothing deletes or
    /// moves it on its own.
    #[tokio::test]
    async fn memory_index_shows_old_project_memory_marked_as_legacy() {
        let _blazer_home = crate::test_support::blazer_home_guard();
        let repo = TempDir::new().unwrap();
        let project_root = repo.path().join("project");
        fs::create_dir_all(project_root.join("memory")).unwrap();
        fs::write(
            project_root.join("memory").join("vieja.md"),
            "# Nota vieja\n\nDentro del repo.\n",
        )
        .unwrap();
        let manifest = serde_json::json!({
            "memory": { "project_root": project_root.display().to_string() }
        })
        .to_string();

        let out = memory_index(&serde_json::json!({ "scope": "all" }), Some(&manifest), None)
            .await
            .expect("memory_index should succeed");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();

        let legacy = v
            .get("project_legacy")
            .expect("the old folder has its own entry");
        let note = legacy["note"].as_str().unwrap_or_default();
        assert!(
            note.contains("Old project memory"),
            "the entry has to say it is old: {note}"
        );
        assert!(
            note.contains("repository"),
            "and that it is inside the repo: {note}"
        );
        assert!(
            note.contains("memory_read") && note.contains("memory_save"),
            "and how to carry a note out of it: {note}"
        );
        let listed = legacy["files"]
            .as_array()
            .expect("files")
            .iter()
            .any(|file| {
                file["path"]
                    .as_str()
                    .unwrap_or_default()
                    .ends_with("vieja.md")
            });
        assert!(listed, "the old note must appear in the index: {out}");
    }

    /// And it has to be readable: the marker is useless if `memory_read`
    /// refuses the path it just advertised.
    #[tokio::test]
    async fn memory_read_can_open_an_old_note_inside_the_repo() {
        let dir = TempDir::new().unwrap();
        let project_root = dir.path().join("project");
        fs::create_dir_all(project_root.join("memory")).unwrap();
        let old = project_root.join("memory").join("vieja.md");
        fs::write(&old, "# Nota vieja\n\nDentro del repo.\n").unwrap();
        let manifest = serde_json::json!({
            "memory": { "project_root": project_root.display().to_string() }
        })
        .to_string();

        let text = memory_read(
            &serde_json::json!({ "path": old.display().to_string() }),
            Some(&manifest),
            None,
        )
        .await
        .expect("an index entry that cannot be opened is worse than none");

        assert!(text.contains("Dentro del repo."));
    }

    #[tokio::test]
    async fn memory_save_writes_to_local_scope() {
        let dir = TempDir::new().unwrap();
        let project_root = dir.path().join("project");
        fs::create_dir_all(&project_root).unwrap();

        let manifest = serde_json::json!({
            "memory": { "project_root": project_root.display().to_string() }
        })
        .to_string();

        let args = serde_json::json!({
            "scope": "local",
            "path": "notes.md",
            "content": "# Notes\n\nLocal scratchpad.\n",
        });
        memory_save(&args, Some(&manifest), None)
            .await
            .expect("memory_save local should succeed");

        let written = project_root.join(".blazer").join("notes.md");
        assert!(written.is_file(), "expected {}", written.display());
    }

    #[tokio::test]
    async fn memory_save_rejects_unknown_scope() {
        let manifest = serde_json::json!({}).to_string();
        let args = serde_json::json!({
            "scope": "bogus",
            "path": "x.md",
            "content": "hi",
        });
        let err = memory_save(&args, Some(&manifest), None)
            .await
            .expect_err("bogus scope must fail");
        let msg = err.to_string();
        assert!(msg.contains("bogus"), "got: {msg}");
        // The three levels are the vocabulary a model is given (decided
        // 2026-01-12); the older local names still work but are not offered.
        for scope in ["global", "platform", "project"] {
            assert!(msg.contains(scope), "the error does not offer {scope}: {msg}");
        }
        assert!(
            !msg.contains("user") && !msg.contains("local"),
            "a level that is no longer taught is still offered: {msg}"
        );
    }

    #[tokio::test]
    async fn memory_index_lists_user_scope() {
        let home = crate::test_support::home_guard();
        let fake_home = home.path().to_path_buf();
        let user_dir = fake_home.join(".blazer");
        fs::create_dir_all(&user_dir).unwrap();
        fs::write(user_dir.join("prefs.md"), "# User Prefs\n\nFoo.").unwrap();

        let manifest = serde_json::json!({}).to_string();
        let args = serde_json::json!({ "scope": "user" });
        let result = memory_index(&args, Some(&manifest), None).await;

        let json_str = result.expect("memory_index user should succeed");
        let v: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let user = v.get("user").expect("user scope present");
        let files = user["files"].as_array().expect("files array");
        assert_eq!(files.len(), 1);
        assert!(files[0]["path"].as_str().unwrap().ends_with("prefs.md"));
    }

    #[tokio::test]
    async fn memory_index_includes_project_config_files() {
        let dir = TempDir::new().unwrap();
        let project_root = dir.path().join("project");
        let ws_memory = dir.path().join("ws-memory");
        fs::create_dir_all(&project_root).unwrap();
        fs::create_dir_all(&ws_memory).unwrap();
        fs::write(
            project_root.join("AGENTS.md"),
            "# My Project Rules\n\nDo stuff.",
        )
        .unwrap();

        let manifest = serde_json::json!({
            "memory": {
                "workspace": ws_memory.display().to_string(),
                "project_root": project_root.display().to_string(),
            }
        })
        .to_string();

        let args = serde_json::json!({ "scope": "all" });
        let result = memory_index(&args, Some(&manifest), None).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();

        assert!(
            v.get("project_config").is_some(),
            "project_config section missing"
        );
        let files = v["project_config"]["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0]["path"].as_str().unwrap().ends_with("AGENTS.md"));
    }

    #[test]
    fn remote_memory_from_manifest_parses_remote_marker() {
        let manifest = serde_json::json!({
            "memory": {
                "remote": {
                    "baseUrl": "http://localhost:8181",
                    "scopes": ["workspace", "platform", "global"]
                }
            }
        })
        .to_string();

        let remote = remote_memory_from_manifest(Some(&manifest));
        assert!(remote.is_some());
        let remote = remote.unwrap();
        assert_eq!(remote.base_url, "http://localhost:8181");
        assert_eq!(remote.scopes, vec!["workspace", "platform", "global"]);
    }

    #[test]
    fn remote_memory_from_manifest_returns_none_without_marker() {
        let manifest = serde_json::json!({
            "memory": {
                "workspace": "/some/path"
            }
        })
        .to_string();

        let remote = remote_memory_from_manifest(Some(&manifest));
        assert!(remote.is_none());
    }

    #[test]
    fn remote_memory_from_manifest_returns_none_for_empty_base_url() {
        let manifest = serde_json::json!({
            "memory": {
                "remote": {
                    "baseUrl": "",
                    "scopes": ["workspace"]
                }
            }
        })
        .to_string();

        let remote = remote_memory_from_manifest(Some(&manifest));
        assert!(remote.is_none());
    }

    #[test]
    fn is_remote_scope_detects_remote_scopes() {
        let remote = Some(RemoteMemory {
            base_url: "http://localhost:8181".to_string(),
            scopes: vec!["workspace".to_string(), "global".to_string()],
            project_scope: None,
        });

        assert!(is_remote_scope("workspace", &remote));
        assert!(!is_remote_scope("platform", &remote));
        assert!(is_remote_scope("global", &remote));
        assert!(!is_remote_scope("user", &remote));
    }

    #[test]
    fn is_remote_scope_returns_none_without_remote() {
        assert!(!is_remote_scope("workspace", &None));
        assert!(!is_remote_scope("global", &None));
    }

    // --- Note descriptions (encargo 273) ---

    fn manifest_with_workspace(dir: &Path) -> String {
        serde_json::json!({
            "memory": { "workspace": dir.display().to_string() }
        })
        .to_string()
    }

    #[tokio::test]
    async fn a_note_saved_with_a_description_carries_it_in_frontmatter_and_in_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = manifest_with_workspace(dir.path());
        memory_save(
            &serde_json::json!({
                "scope": "project",
                "path": "riego.md",
                "content": "# Riego\n\nPor la mañana.\n",
                "description": "Cuándo regar los tomates"
            }),
            Some(&manifest),
            None,
        )
        .await
        .unwrap();

        let note = std::fs::read_to_string(dir.path().join("riego.md")).unwrap();
        assert!(
            note.starts_with("---\ndescription: \"Cuándo regar los tomates\"\n---\n# Riego\n"),
            "{note}"
        );
        assert_eq!(
            note_description(&note).as_deref(),
            Some("Cuándo regar los tomates")
        );

        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(
            index.contains("- [riego.md](riego.md) — Cuándo regar los tomates"),
            "{index}"
        );
    }

    #[tokio::test]
    async fn an_update_with_a_header_of_its_own_keeps_the_description_too() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = manifest_with_workspace(dir.path());
        for args in [
            serde_json::json!({"scope": "project", "path": "riego.md",
                "content": "# Riego\n", "description": "Cuándo regar"}),
            serde_json::json!({"scope": "project", "path": "riego.md",
                "content": "---\ntags: [huerto]\n---\n# Riego\n\nPor la tarde.\n"}),
        ] {
            memory_save(&args, Some(&manifest), None).await.unwrap();
        }
        let note = std::fs::read_to_string(dir.path().join("riego.md")).unwrap();
        assert_eq!(note_description(&note).as_deref(), Some("Cuándo regar"), "{note}");
        assert!(note.contains("tags: [huerto]") && note.contains("Por la tarde"), "{note}");
    }

    #[tokio::test]
    async fn a_note_saved_without_a_description_keeps_the_old_shape() {
        // Without the argument nothing changes: no frontmatter, and the index
        // line keeps showing the title.
        let dir = tempfile::tempdir().unwrap();
        let manifest = manifest_with_workspace(dir.path());
        memory_save(
            &serde_json::json!({
                "scope": "project",
                "path": "riego.md",
                "content": "# Riego\n\nPor la mañana.\n"
            }),
            Some(&manifest),
            None,
        )
        .await
        .unwrap();

        let note = std::fs::read_to_string(dir.path().join("riego.md")).unwrap();
        assert_eq!(note, "# Riego\n\nPor la mañana.\n");
        assert_eq!(note_description(&note), None);

        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(index.contains("- [riego.md](riego.md) — Riego"), "{index}");
    }

    #[tokio::test]
    async fn updating_a_note_without_the_argument_keeps_its_description() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = manifest_with_workspace(dir.path());
        for (content, description) in [
            ("# Riego\n\nPor la mañana.\n", Some("Cuándo regar")),
            ("# Riego\n\nPor la tarde, desde junio.\n", None),
        ] {
            let mut args = serde_json::json!({
                "scope": "project",
                "path": "riego.md",
                "content": content,
            });
            if let Some(d) = description {
                args["description"] = serde_json::json!(d);
            }
            memory_save(&args, Some(&manifest), None).await.unwrap();
        }

        let note = std::fs::read_to_string(dir.path().join("riego.md")).unwrap();
        assert_eq!(
            note_description(&note).as_deref(),
            Some("Cuándo regar"),
            "{note}"
        );
        assert!(note.contains("Por la tarde"), "{note}");
        // One frontmatter only.
        assert_eq!(note.matches("---").count(), 2, "{note}");
        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(index.contains("— Cuándo regar"), "{index}");
        assert_eq!(
            index.lines().filter(|l| l.contains("riego.md")).count(),
            1,
            "{index}"
        );
    }

    #[test]
    fn a_content_with_its_own_frontmatter_is_merged_not_duplicated() {
        // The content brings a header of its own with other fields: the
        // argument is merged into it and nothing else is lost.
        let content = "---\ntags: [huerto]\ndescription: \"vieja\"\n---\n# Riego\n\nTexto.\n";
        let merged = merge_note_description(content, Some("nueva: para qué sirve"), None);
        assert_eq!(merged.matches("---").count(), 2, "{merged}");
        assert!(merged.contains("tags: [huerto]"), "{merged}");
        assert!(
            merged.contains("description: \"nueva: para qué sirve\""),
            "{merged}"
        );
        assert!(!merged.contains("vieja"), "{merged}");
        assert_eq!(
            note_description(&merged).as_deref(),
            Some("nueva: para qué sirve")
        );

        // Without the argument the content is left byte for byte as it is.
        let untouched = merge_note_description(content, None, Some("la de antes"));
        assert_eq!(untouched, content);
    }

    #[test]
    fn difficult_characters_cannot_break_the_header_or_the_index() {
        // Newlines, quotes, colons and backslashes in the argument.
        let raw = "línea uno\nlínea dos con \"comillas\" y: dos puntos \\ y más";
        let clean = sanitize_description(raw);
        assert!(!clean.contains('\n'), "{clean}");
        let merged = merge_note_description("# T\n", Some(raw), None);
        // The header is exactly three lines and the description round-trips.
        let header: Vec<&str> = merged.lines().take(3).collect();
        assert_eq!(header[0], "---");
        assert!(header[1].starts_with("description: \""), "{header:?}");
        assert_eq!(header[2], "---");
        assert_eq!(note_description(&merged).as_deref(), Some(clean.as_str()));

        // And it is cut at the maximum length.
        let long = "x".repeat(MAX_DESCRIPTION_CHARS + 50);
        assert_eq!(
            sanitize_description(&long).chars().count(),
            MAX_DESCRIPTION_CHARS
        );
    }

    #[tokio::test]
    async fn an_old_note_without_frontmatter_and_an_old_index_still_work() {
        // Notes and indexes written before descriptions exist are read and
        // updated as they are; nothing is migrated.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("vieja.md"), "# Vieja\n\nSyntaxis de antes.\n").unwrap();
        std::fs::write(
            dir.path().join("MEMORY.md"),
            "# MEMORY.md\n\n- [vieja.md](vieja.md) — Vieja\n",
        )
        .unwrap();
        let manifest = manifest_with_workspace(dir.path());

        let read = memory_read(
            &serde_json::json!({ "path": dir.path().join("vieja.md").display().to_string() }),
            Some(&manifest),
            None,
        )
        .await
        .unwrap();
        assert!(read.contains("Syntaxis de antes."));

        // Updating it without the argument adds no frontmatter.
        memory_save(
            &serde_json::json!({
                "scope": "project",
                "path": "vieja.md",
                "content": "# Vieja\n\nSyntaxis de antes, revisada.\n"
            }),
            Some(&manifest),
            None,
        )
        .await
        .unwrap();
        let note = std::fs::read_to_string(dir.path().join("vieja.md")).unwrap();
        assert_eq!(note_description(&note), None, "{note}");
        assert!(!note.starts_with("---"), "{note}");
        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(index.contains("- [vieja.md](vieja.md) — Vieja"), "{index}");
    }

    #[tokio::test]
    async fn a_note_with_frontmatter_indexes_and_slices_as_before() {
        // The header must not bother the readers: the H1 is still found, the
        // sections still parse, and a section read still slices the body.
        let dir = tempfile::tempdir().unwrap();
        let content = "---\ndescription: \"Para qué sirve\"\n---\n# Nota\n\n## Precios\n\n45 EUR\n";
        std::fs::write(dir.path().join("nota.md"), content).unwrap();
        let manifest = manifest_with_workspace(dir.path());

        assert_eq!(extract_h1_title(content).as_deref(), Some("Nota"));

        let out = memory_index(&serde_json::json!({ "scope": "project" }), Some(&manifest), None)
            .await
            .unwrap();
        assert!(out.contains("Precios"), "{out}");

        let read = memory_read(
            &serde_json::json!({
                "path": dir.path().join("nota.md").display().to_string(),
                "section": "Precios"
            }),
            Some(&manifest),
            None,
        )
        .await
        .unwrap();
        assert!(read.contains("45 EUR"), "{read}");
        assert!(!read.contains("description"), "{read}");
    }

    #[tokio::test]
    async fn the_shared_scope_sends_the_description_to_the_server() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (server, seen) = fake_server("{}");
        let manifest = linked_manifest(&workspace, &server);

        memory_save(
            &serde_json::json!({
                "scope": "shared",
                "path": "precios.md",
                "content": "# Precios\n\n45 EUR.\n",
                "description": "Precios acordados con el cliente"
            }),
            Some(&manifest),
            Some("t0k"),
        )
        .await
        .unwrap();

        let (head, body) = seen.recv().unwrap();
        assert!(
            head.starts_with("PUT /api/memory/project:simracing/precios.md "),
            "{head}"
        );
        // The frontmatter travels inside the JSON content string.
        let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
        let sent_content = sent["content"].as_str().unwrap();
        assert_eq!(
            note_description(sent_content).as_deref(),
            Some("Precios acordados con el cliente"),
            "{sent_content}"
        );

        // Without the argument nothing is invented here: the server keeps the
        // old one, and the content travels exactly as it was given.
        memory_save(
            &serde_json::json!({
                "scope": "shared",
                "path": "precios.md",
                "content": "# Precios\n\n50 EUR.\n"
            }),
            Some(&manifest),
            Some("t0k"),
        )
        .await
        .unwrap();
        let (_, body) = seen.recv().unwrap();
        let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(sent["content"].as_str().unwrap(), "# Precios\n\n50 EUR.\n");
    }

    #[test]
    fn the_index_line_shows_the_description_instead_of_only_the_title() {
        let dir = tempfile::tempdir().unwrap();
        upsert_memory_index_entry(dir.path(), "a.md", "Título", Some("Para qué sirve")).unwrap();
        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(index.contains("- [a.md](a.md) — Para qué sirve"), "{index}");

        // Without one, the line is what it always was.
        upsert_memory_index_entry(dir.path(), "b.md", "Otro título", None).unwrap();
        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert!(index.contains("- [b.md](b.md) — Otro título"), "{index}");

        // Updating keeps one line per note.
        upsert_memory_index_entry(dir.path(), "a.md", "Título nuevo", Some("Otra descripción"))
            .unwrap();
        let index = std::fs::read_to_string(dir.path().join("MEMORY.md")).unwrap();
        assert_eq!(
            index.lines().filter(|l| l.contains("a.md")).count(),
            1,
            "{index}"
        );
        assert!(index.contains("— Otra descripción"), "{index}");
    }

    // --- Encargo 276: the shared index route the server was missing ---

    #[tokio::test]
    async fn the_shared_index_reader_accepts_the_entries_wrapper_too() {
        // `GET /api/memory` answers `{"entries":[…]}` and the per-scope route
        // answers a bare list. One parser reads both, so a server answering
        // either shape is understood.
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (server, _seen) = fake_server(
            r#"{"entries":[{"scope":"project:simracing","name":"nota.md","title":"Nota"}]}"#,
        );
        let manifest = linked_manifest(&workspace, &server);

        let out = memory_index(
            &serde_json::json!({"scope": "shared"}),
            Some(&manifest),
            Some("t0k"),
        )
        .await
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            parsed["shared"]["files"][0]["path"],
            "shared:nota.md",
            "{parsed}"
        );
    }

    #[tokio::test]
    async fn the_shared_index_reader_understands_the_servers_fixed_answer() {
        // The same fixed text the server's route test answers with and the
        // TUI's reader checks (encargo 276): the three sides read one
        // contract, so they cannot drift apart in silence.
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (server, _seen) = fake_server(blazer_common::agentsmd::MEMORY_SCOPE_INDEX_JSON);
        let manifest = linked_manifest(&workspace, &server);

        let out = memory_index(
            &serde_json::json!({"scope": "shared"}),
            Some(&manifest),
            Some("t0k"),
        )
        .await
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        let paths: Vec<&str> = parsed["shared"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            vec!["shared:decisiones.md", "shared:precios.md", "shared:vieja.md"],
            "{parsed}"
        );
    }
}
#[cfg(test)]
mod project_scope_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_local_scope_on_a_server_surface_says_so_instead_of_looking_empty() {
        // The live failure, 2026-08-16: asked what was in the project's memory,
        // the agent called scope `project` — the reasonable guess — got an empty
        // index, and told the user with total confidence that nothing was saved.
        // The memory was in `workspace` the whole time. Since 30-11 `project`
        // IS `workspace`, so that guess now lands in the right folder; the two
        // names that still mean nothing on a server say so.
        let manifest = serde_json::json!({
            "memory": {
                "dirs": {
                    "workspace": "/opt/blazer/data/projects/power-amp/memory",
                    "platform": "/opt/blazer/data/memory/platform/web",
                    "global": "/opt/blazer/data/memory/global",
                }
            }
        })
        .to_string();

        assert_eq!(
            resolve_scope_dir("project", Some(&manifest)).unwrap(),
            Path::new("/opt/blazer/data/projects/power-amp/memory"),
            "`project` is another name for `workspace`, on every surface"
        );

        for scope in ["user", "local"] {
            let error = resolve_scope_dir(scope, Some(&manifest))
                .expect_err("a local scope does not exist on a server surface");
            let message = error.to_string();
            assert!(
                message.contains("does not exist on this surface"),
                "{scope}: must say the scope is wrong, not return a path: {message}"
            );
            // The name it is offered is `project`: `workspace` is the old
            // spelling of the same folder, answered in silence and not taught
            // (lote 208, decided 11-12).
            assert!(
                message.contains("'project'"),
                "{scope}: must name the scope to use instead: {message}"
            );
            assert!(
                !message.contains("workspace"),
                "{scope}: the old spelling is not offered any more: {message}"
            );
        }

        // And the scopes that DO exist still resolve.
        assert!(resolve_scope_dir("workspace", Some(&manifest)).is_ok());
    }

    #[test]
    fn a_local_surface_keeps_its_local_scopes() {
        // The TUI in direct mode has no workspace/platform/global dirs, so the
        // folder is derived from the project root — and it is the same folder
        // the TUI advertises as `workspace`.
        let root = Path::new("/home/u/code/thing");
        // Both sides read `BLAZER_HOME`; another test may move it between the
        // two reads unless the globals are held (intermittent red, 03-12).
        let _globals = crate::test_support::hold_the_globals();
        let manifest = serde_json::json!({
            "memory": { "dirs": { "project_root": root.display().to_string() } }
        })
        .to_string();
        assert_eq!(
            resolve_scope_dir("project", Some(&manifest)).unwrap(),
            project_memory_dir(None, Some(root)).unwrap()
        );
    }

    /// The two halves of one reading: where the project's notes go
    /// (`project_memory_dir`) and the folder they have to be under
    /// (`blazer_workspaces_dir`). Both come from `BLAZER_HOME`, so the reading
    /// is taken inside the crate-wide lock every test that pins the home holds:
    /// a sibling's pin landing between the halves would name two folders
    /// (intermittent red of 04-12, see the tests below).
    fn project_memory_and_the_folder_it_must_be_under(root: &Path) -> (PathBuf, PathBuf) {
        let _globals = crate::test_support::hold_the_globals();
        (
            project_memory_dir(None, Some(root)).unwrap(),
            crate::blazer_workspaces_dir()
                .join(crate::workspace_id_from_path(root))
                .join("memory"),
        )
    }

    #[test]
    fn project_memory_lives_in_blazer_home_not_in_the_repo() {
        // Decided 30-11: never inside the repository, where git would see it,
        // and where the design already had the same notes under `workspace`.
        let root = Path::new("/tmp/p/projects/amp");
        let (dir, expected) = project_memory_and_the_folder_it_must_be_under(root);
        assert_eq!(dir, expected);
        assert!(
            !dir.starts_with(root),
            "project memory must not live inside the project: {}",
            dir.display()
        );
    }

    /// The intermittent red of 04-12: the test above failed once in the full
    /// core suite and passed three times alone.
    ///
    /// It reads `BLAZER_HOME` twice — once inside `project_memory_dir`, once
    /// inside `blazer_workspaces_dir` — and nothing in between. A sibling test
    /// that pins the home for the length of its own guard lands in that gap, and
    /// the two halves of one reading then name different folders. The suite runs
    /// in parallel, so the pins come and go while this test reads; what a
    /// reading has to survive is their pins, not their absence.
    ///
    /// With both halves inside the crate-wide lock no pin can land between them
    /// and 2.000 readings all name one folder. With the halves apart, the same
    /// loop catches two folders in the first few readings.
    #[test]
    fn the_project_memory_folder_is_read_while_no_other_test_moves_the_home() {
        use std::sync::atomic::{AtomicBool, Ordering};

        /// Pins that come and go at once: three is what makes the race certain
        /// without turning the test into a scheduling benchmark.
        const SIBLINGS: usize = 3;
        /// Readings asked for while they pin. Cheap: under the lock the whole
        /// test is a few hundredths of a second.
        const READINGS: usize = 2_000;

        let pinned = blazer_common::machine_guard::unique_temp_path("blazer-memory-pinned");
        let root = Path::new("/tmp/p/projects/amp");
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let siblings: Vec<_> = (0..SIBLINGS)
                .map(|_| {
                    scope.spawn(|| {
                        while !stop.load(Ordering::Relaxed) {
                            // The pin *is* the lock and the variable: a sibling
                            // holds them between two of its own readings, and
                            // that is the moment a reading without the lock is
                            // caught in.
                            crate::test_support::with_blazer_home_pinned(&pinned, || {});
                        }
                    })
                })
                .collect();
            let mut wrong = Vec::new();
            for _ in 0..READINGS {
                let (dir, expected) = project_memory_and_the_folder_it_must_be_under(root);
                if dir != expected {
                    wrong.push(format!(
                        "one reading named two folders: {} and {}",
                        dir.display(),
                        expected.display()
                    ));
                    break;
                }
            }
            stop.store(true, Ordering::Relaxed);
            for sibling in siblings {
                let _ = sibling.join();
            }
            assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        });
    }

    #[test]
    fn local_scope_is_unchanged_and_still_distinct_from_project() {
        // `.blazer/` is a different scope with a different meaning; moving
        // project memory must not have collapsed the two.
        let root = Path::new("/tmp/p/projects/amp");
        assert_eq!(
            local_scope_dir("local", Some(root)).unwrap(),
            root.join(".blazer")
        );
        assert_ne!(
            local_scope_dir("local", Some(root)).unwrap(),
            project_memory_dir(None, Some(root)).unwrap()
        );
    }

    #[test]
    fn a_project_scope_without_a_project_is_an_error_not_a_guess() {
        assert!(project_memory_dir(None, None).is_err());
        assert!(local_scope_dir("project", None).is_err(), "never a repo path");
    }

    // ---- the three levels, and the old names out of the way (lote 15) ----

    /// A manifest naming each of the three folders, the way a local runtime
    /// builds it.
    fn manifest_of_three_levels(workspace: &Path, platform: &Path, global: &Path) -> String {
        serde_json::json!({
            "memory": {
                "workspace": workspace.display().to_string(),
                "platform": platform.display().to_string(),
                "global": global.display().to_string(),
            }
        })
        .to_string()
    }

    fn a_note_in(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), format!("# {name}\n\nAlgo.\n")).unwrap();
    }

    /// `all` is what the model asks for by default, so it is the answer that
    /// teaches the names. It said `workspace`, the old name of the level the
    /// instructions call `project` (2026-12-01).
    #[tokio::test]
    async fn memory_index_all_names_the_three_levels_as_they_are_taught() {
        // A plain tempdir: the manifest names every folder, so nothing here has
        // to touch `HOME` (and steal it from a test running at once).
        let dir = tempfile::TempDir::new().unwrap();
        let dir = dir.path().join("memo");
        let (workspace, platform, global) = (
            dir.join("workspace"),
            dir.join("platform"),
            dir.join("global"),
        );
        a_note_in(&workspace, "del-proyecto.md");
        a_note_in(&platform, "de-la-instalacion.md");
        a_note_in(&global, "de-todas.md");

        let manifest = manifest_of_three_levels(&workspace, &platform, &global);
        let out = memory_index(&serde_json::json!({ "scope": "all" }), Some(&manifest), None)
            .await
            .expect("memory_index should succeed");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();

        assert!(
            v.get("project").is_some(),
            "the project's own notes have to answer to their level: {out}"
        );
        assert!(
            v.get("workspace").is_none(),
            "the old name is still a section of its own: {out}"
        );
        assert!(v.get("platform").is_some(), "{out}");
        assert!(v.get("global").is_some(), "{out}");
    }

    /// The input still accepts the old names (a session that asks for
    /// `workspace` gets the project's notes); what changes is what is offered.
    #[tokio::test]
    async fn memory_index_still_reads_the_old_name_when_asked_for_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let dir = dir.path().join("memo-vieja");
        let (workspace, platform, global) = (
            dir.join("workspace"),
            dir.join("platform"),
            dir.join("global"),
        );
        a_note_in(&workspace, "del-proyecto.md");

        let manifest = manifest_of_three_levels(&workspace, &platform, &global);
        let out = memory_index(&serde_json::json!({ "scope": "workspace" }), Some(&manifest), None)
            .await
            .expect("an old name is still a name");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(
            v.get("workspace").is_some(),
            "a session asking for the old name found nothing: {out}"
        );
    }

    #[tokio::test]
    async fn memory_index_rejects_an_unknown_scope_with_the_three_levels() {
        let manifest = serde_json::json!({}).to_string();
        let err = memory_index(&serde_json::json!({ "scope": "bogus" }), Some(&manifest), None)
            .await
            .expect_err("an unknown scope is an error");
        let msg = err.to_string();
        assert!(msg.contains("bogus"), "{msg}");
        for scope in ["global", "platform", "project"] {
            assert!(msg.contains(scope), "the error does not offer {scope}: {msg}");
        }
        for old in ["workspace", "user", "local", "project_config"] {
            assert!(
                !msg.contains(old),
                "a name that is no longer taught is still offered ({old}): {msg}"
            );
        }
    }

    #[tokio::test]
    async fn memory_save_without_a_scope_offers_the_three_levels() {
        let manifest = serde_json::json!({}).to_string();
        let err = memory_save(
            &serde_json::json!({ "path": "x.md", "content": "hi" }),
            Some(&manifest),
            None,
        )
        .await
        .expect_err("a save with no scope is an error");
        let msg = err.to_string();
        for scope in ["global", "platform", "project"] {
            assert!(msg.contains(scope), "the error does not offer {scope}: {msg}");
        }
        for old in ["workspace", "user", "local"] {
            assert!(
                !msg.contains(old),
                "a name that is no longer taught is still offered ({old}): {msg}"
            );
        }
    }
}
