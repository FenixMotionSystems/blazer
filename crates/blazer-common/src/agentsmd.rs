use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A remote memory entry fetched from the server's `/api/memory` endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteMemoryEntry {
    pub scope: String,
    pub name: String,
    pub title: Option<String>,
    /// What the note is for and when to open it, when the note carries one
    /// in its frontmatter — the same field the server's index exposes.
    pub description: Option<String>,
}

/// Longest a note's description can be. It rides in the frontmatter of the
/// note, in its MEMORY.md index line and in the prompt's index line, so it
/// stays one short line. It lives here so the save path (blazer-core) and
/// the index readers cannot drift to two different caps.
pub const MAX_DESCRIPTION_CHARS: usize = 200;

/// How many of the project's shared notes the prompt lists. The rest are one
/// `memory_index` away; hundreds of lines would ride in every request.
pub const MAX_SHARED_NOTES_IN_PROMPT: usize = 100;

/// Collapse a text to one line: every whitespace run (newlines included)
/// becomes a single space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Collapse a raw description to the one line that gets stored and shown:
/// one line, cut at [`MAX_DESCRIPTION_CHARS`]. What is stored can therefore
/// never break the frontmatter line or the index line it is shown in.
pub fn sanitize_description(raw: &str) -> String {
    one_line(raw).chars().take(MAX_DESCRIPTION_CHARS).collect()
}

/// The fixed body `GET /api/memory/{scope}` answers with, shared by the
/// server's route test and by both client readers (the TUI's and the core
/// tool's) so the three sides check one contract and cannot drift apart in
/// silence (encargo 276). One note with a title and a description, one with
/// only a title, and one old enough to have neither.
pub const MEMORY_SCOPE_INDEX_JSON: &str = r#"[{"scope":"project:simracing","name":"decisiones.md","title":"Decisiones","description":"Qué se decidió y cuándo abrirla"},{"scope":"project:simracing","name":"precios.md","title":"Precios 2026"},{"scope":"project:simracing","name":"vieja.md","title":null}]"#;

/// The notes of one scope as `GET /api/memory/{scope}` answers them.
///
/// Two shapes are accepted on purpose: the bare list the per-scope route
/// returns and the `{"entries":[…]}` wrapper `GET /api/memory` has always
/// answered — installed clients already parse both, so a server answering
/// either is understood. `None` when the body is not a list of notes at all:
/// the callers decide what that means (the prompt says nothing; the tool
/// reports that the index could not be read, which is not the same as empty).
///
/// `scope` is the name this side gives the entries — `shared` on a linked
/// machine, the word `memory_read` takes. The server's own scope string
/// (`project:<slug>`) is its business, not the model's.
///
/// Names are trimmed and nameless entries dropped; titles and descriptions
/// are one line each, cut at [`MAX_DESCRIPTION_CHARS`] — the prompt block must
/// not grow without limit.
pub fn remote_memory_entries_from_json(
    body: &str,
    scope: &str,
) -> Option<Vec<RemoteMemoryEntry>> {
    let parsed: serde_json::Value = serde_json::from_str(body).ok()?;
    let items = match &parsed {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(map) => map.get("entries")?.as_array()?,
        _ => return None,
    };
    Some(
        items
            .iter()
            .filter_map(|entry| {
                let name = entry.get("name")?.as_str()?.trim();
                if name.is_empty() {
                    return None;
                }
                Some(RemoteMemoryEntry {
                    scope: scope.to_string(),
                    name: name.to_string(),
                    title: entry
                        .get("title")
                        .and_then(|value| value.as_str())
                        .map(sanitize_description)
                        .filter(|title| !title.is_empty()),
                    description: entry
                        .get("description")
                        .and_then(|value| value.as_str())
                        .map(sanitize_description)
                        .filter(|description| !description.is_empty()),
                })
            })
            .collect(),
    )
}

const MAX_FILE_SIZE_BYTES: u64 = 40 * 1024;
const MAX_INCLUDE_DEPTH: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemoryScope {
    Managed,
    User,
    Project,
    Local,
    Workspace,
    Platform,
    Global,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRoot {
    pub path: PathBuf,
    pub scope: MemoryScope,
}

impl MemoryRoot {
    pub fn new(path: PathBuf, scope: MemoryScope) -> Self {
        Self { path, scope }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryFrontmatter {
    pub memory_type: Option<String>,
    pub priority: Option<u32>,
    pub scope: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryFileInfo {
    pub path: PathBuf,
    pub scope: MemoryScope,
    pub content: String,
    pub frontmatter: MemoryFrontmatter,
}

pub fn build_memory_prompt(anchor: Option<&Path>) -> String {
    build_memory_prompt_with_roots(anchor, &[], &[])
}

pub fn build_memory_prompt_with_roots(
    anchor: Option<&Path>,
    extra_roots: &[MemoryRoot],
    remote_entries: &[RemoteMemoryEntry],
) -> String {
    build_memory_prompt_with_options(anchor, extra_roots, remote_entries, true)
}

/// `build_memory_prompt_with_roots` with the Claude memory switch explicit:
/// when `claude_memory` is on, `~/.claude/CLAUDE.md` (Claude Code's user
/// memory) is indexed too — read-only, like every other candidate.
pub fn build_memory_prompt_with_options(
    anchor: Option<&Path>,
    extra_roots: &[MemoryRoot],
    remote_entries: &[RemoteMemoryEntry],
    claude_memory: bool,
) -> String {
    let files = load_all_memory_files_with_options(anchor, extra_roots, claude_memory);
    render_memory_prompt(files, remote_entries)
}

/// Longest an instruction file goes into the prompt; the rest is read on demand.
pub const INSTRUCTION_FILE_MAX_CHARS: usize = 20_000;

/// AGENTS.md, CLAUDE.md and the managed rules are instructions: they go into
/// the prompt whole, as Codex, opencode and Claude Code do. Listed only, an
/// agent followed them when it chose to open them (2026-10-31).
fn is_instruction_file(file: &MemoryFileInfo) -> bool {
    file.scope == MemoryScope::Managed
        || matches!(
            file.path.file_name().and_then(|name| name.to_str()),
            Some("AGENTS.md" | "CLAUDE.md")
        )
}

pub(crate) fn render_memory_prompt(
    files: Vec<MemoryFileInfo>,
    remote_entries: &[RemoteMemoryEntry],
) -> String {
    if files.is_empty() && remote_entries.is_empty() {
        return String::new();
    }
    let (instructions, notes): (Vec<_>, Vec<_>) = files.into_iter().partition(is_instruction_file);

    let mut sections = Vec::new();
    for file in &instructions {
        let body = file.content.trim();
        let body = match body.char_indices().nth(INSTRUCTION_FILE_MAX_CHARS) {
            Some((cut, _)) => format!(
                "{}\n[… cut here; read the rest with memory_read {}]",
                &body[..cut],
                file.path.display()
            ),
            None => body.to_string(),
        };
        sections.push(format!(
            "Instructions from {} ({}):\n{}",
            file.path.display(),
            memory_scope_label(file.scope),
            body
        ));
    }
    if notes.is_empty() && remote_entries.is_empty() {
        return sections.join("\n\n");
    }

    let mut lines = vec![
        "Memory files are available in this runtime. Treat the list below as an index and read the file you need on demand instead of assuming its full contents.".to_string(),
    ];

    // Local files
    for file in notes {
        lines.push(format!(
            "- [{}] {} — {}",
            memory_scope_label(file.scope),
            memory_title(&file),
            file.path.display()
        ));
    }

    // Remote entries: the project's memory on the server. Named the way
    // `memory_read` takes them (`shared:nota.md`), not as an /api/memory URL —
    // the tool had no way to open one of those, so the index advertised files
    // the model could never read (DA6).
    if !remote_entries.is_empty() {
        lines.push(String::new());
        lines.push(
            "This project has two memories and they coexist. `project` is this folder's own: \
             the notes on this machine, which no other machine and not the web can see. \
             `shared` is the project's memory on the server: the web and every machine linked \
             to this project read it. Both are indexed below; save to the one you mean, and \
             say which in the note itself when it matters."
                .to_string(),
        );
        for entry in remote_entries.iter().take(MAX_SHARED_NOTES_IN_PROMPT) {
            // The same rule the local index line (MEMORY.md) uses: the
            // description when the note carries one — it says what the note
            // is for and when to open it — and the title otherwise.
            let text = entry
                .description
                .as_deref()
                .or(entry.title.as_deref())
                .unwrap_or(&entry.name);
            lines.push(format!(
                "- [{}] {} — {}:{}",
                entry.scope, text, entry.scope, entry.name
            ));
        }
        // Said, not hidden: a list cut in silence reads as the whole memory.
        let left_out = remote_entries
            .len()
            .saturating_sub(MAX_SHARED_NOTES_IN_PROMPT);
        if left_out > 0 {
            lines.push(format!(
                "[… {left_out} more shared notes; list them all with memory_index scope=\"shared\"]"
            ));
        }
    }

    sections.push(lines.join("\n"));
    sections.join("\n\n")
}

pub fn load_all_memory_files(anchor: Option<&Path>) -> Vec<MemoryFileInfo> {
    load_all_memory_files_with_roots(anchor, &[])
}

pub fn load_all_memory_files_with_roots(
    anchor: Option<&Path>,
    extra_roots: &[MemoryRoot],
) -> Vec<MemoryFileInfo> {
    load_all_memory_files_with_options(anchor, extra_roots, true)
}

/// `load_all_memory_files_with_roots` with the Claude memory switch explicit
/// (see `build_memory_prompt_with_options`).
pub fn load_all_memory_files_with_options(
    anchor: Option<&Path>,
    extra_roots: &[MemoryRoot],
    claude_memory: bool,
) -> Vec<MemoryFileInfo> {
    load_all_memory_files_from(
        anchor,
        Some(&crate::machine_guard::blazer_dir()),
        crate::env::home_dir().as_deref(),
        extra_roots,
        claude_memory,
    )
}

/// `blazer_dir` is Blazer's own folder (`~/.blazer`, or the barrier's in a
/// build under test); `home` is the person's, and it stays the real one: the
/// only thing read through it is `~/.claude/CLAUDE.md`, which is Claude Code's
/// file and not ours.
fn load_all_memory_files_from(
    anchor: Option<&Path>,
    blazer_dir: Option<&Path>,
    home: Option<&Path>,
    extra_roots: &[MemoryRoot],
    claude_memory: bool,
) -> Vec<MemoryFileInfo> {
    let project_root = find_project_root(anchor).or_else(|| anchor.map(Path::to_path_buf));
    let mut files = Vec::new();
    let mut seen = HashSet::new();

    if let Some(blazer_dir) = blazer_dir {
        let managed_rules = blazer_dir.join("rules");
        push_markdown_dir(&mut files, &mut seen, &managed_rules, MemoryScope::Managed);

        for candidate in [blazer_dir.join("AGENTS.md"), blazer_dir.join("CLAUDE.md")] {
            push_memory_file(&mut files, &mut seen, &candidate, MemoryScope::User);
        }
    }

    if let Some(home) = home {
        // Claude Code's user memory, read-only like every other candidate.
        // Same User scope: it is the same kind of user-level guidance, just
        // authored for a different tool. This one keeps the person's real home
        // on purpose: `~/.claude` is another tool's folder, never Blazer's.
        if claude_memory {
            push_memory_file(
                &mut files,
                &mut seen,
                &home.join(".claude").join("CLAUDE.md"),
                MemoryScope::User,
            );
        }
    }

    if let Some(project_root) = project_root.as_deref() {
        for candidate in [
            project_root.join("AGENTS.md"),
            project_root.join("CLAUDE.md"),
        ] {
            push_memory_file(&mut files, &mut seen, &candidate, MemoryScope::Project);
        }

        for candidate in [
            project_root.join(".blazer").join("AGENTS.md"),
            project_root.join(".blazer").join("CLAUDE.md"),
        ] {
            push_memory_file(&mut files, &mut seen, &candidate, MemoryScope::Local);
        }
    }

    for root in extra_roots {
        push_markdown_dir(&mut files, &mut seen, &root.path, root.scope);
    }

    files
}

fn push_markdown_dir(
    files: &mut Vec<MemoryFileInfo>,
    seen: &mut HashSet<PathBuf>,
    dir: &Path,
    scope: MemoryScope,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        })
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths {
        push_memory_file(files, seen, &path, scope);
    }
}

fn push_memory_file(
    files: &mut Vec<MemoryFileInfo>,
    seen: &mut HashSet<PathBuf>,
    path: &Path,
    scope: MemoryScope,
) {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !seen.insert(canonical) {
        return;
    }
    if let Some(file) = load_memory_file(path, scope) {
        files.push(file);
    }
}

fn memory_scope_label(scope: MemoryScope) -> &'static str {
    match scope {
        MemoryScope::Managed => "managed",
        MemoryScope::User => "user",
        MemoryScope::Project => "project",
        MemoryScope::Local => "local",
        // The level is `project` in the tools and here (decided 2026-01-12):
        // one vocabulary for the model, whichever runtime it runs on. A
        // server-managed runtime reached the same folder as `workspace`.
        MemoryScope::Workspace => "project",
        MemoryScope::Platform => "platform",
        MemoryScope::Global => "global",
    }
}

fn memory_title(file: &MemoryFileInfo) -> String {
    file.content
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("# ")
                .or_else(|| trimmed.strip_prefix("## "))
                .or_else(|| trimmed.strip_prefix("### "))
                .map(|title| title.trim().to_string())
                .filter(|title| !title.is_empty())
        })
        .unwrap_or_else(|| {
            file.path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("memory")
                .replace(['_', '-'], " ")
        })
}

fn load_memory_file(path: &Path, scope: MemoryScope) -> Option<MemoryFileInfo> {
    let metadata = std::fs::metadata(path).ok()?;
    if metadata.len() > MAX_FILE_SIZE_BYTES {
        return None;
    }

    let raw = std::fs::read_to_string(path).ok()?;
    let (frontmatter, body) = parse_frontmatter(&raw);
    let mut visited = HashSet::new();
    visited.insert(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    let content = expand_includes(
        body,
        path.parent().unwrap_or_else(|| Path::new(".")),
        &mut visited,
        0,
    );

    Some(MemoryFileInfo {
        path: path.to_path_buf(),
        scope,
        content,
        frontmatter,
    })
}

fn parse_frontmatter(content: &str) -> (MemoryFrontmatter, &str) {
    if !content.starts_with("---") {
        return (MemoryFrontmatter::default(), content);
    }

    let after_first = &content[3..];
    let Some(end) = after_first.find("\n---") else {
        return (MemoryFrontmatter::default(), content);
    };

    let yaml = after_first[..end].trim();
    let body = &after_first[end + 4..];
    let mut frontmatter = MemoryFrontmatter::default();
    for line in yaml.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().to_string();
        match key.trim() {
            "memory_type" => frontmatter.memory_type = Some(value),
            "priority" => frontmatter.priority = value.parse().ok(),
            "scope" => frontmatter.scope = Some(value),
            _ => {}
        }
    }

    (frontmatter, body.trim_start_matches('\n'))
}

fn expand_includes(
    content: &str,
    base_dir: &Path,
    visited: &mut HashSet<PathBuf>,
    depth: usize,
) -> String {
    if depth >= MAX_INCLUDE_DEPTH {
        return content.to_string();
    }

    let mut result = String::with_capacity(content.len());
    for line in content.lines() {
        let trimmed = line.trim();
        let Some(include_target) = trimmed.strip_prefix("@include ") else {
            result.push_str(line);
            result.push('\n');
            continue;
        };

        let include_path = resolve_include_path(include_target.trim(), base_dir);
        let canonical = include_path
            .canonicalize()
            .unwrap_or_else(|_| include_path.clone());
        if !visited.insert(canonical) {
            result.push_str(&format!(
                "<!-- circular @include {} skipped -->\n",
                include_target.trim()
            ));
            continue;
        }

        match std::fs::metadata(&include_path) {
            Ok(metadata) if metadata.len() <= MAX_FILE_SIZE_BYTES => {
                match std::fs::read_to_string(&include_path) {
                    Ok(included) => {
                        let expanded = expand_includes(
                            &included,
                            include_path.parent().unwrap_or(base_dir),
                            visited,
                            depth + 1,
                        );
                        result.push_str(&expanded);
                        if !expanded.ends_with('\n') {
                            result.push('\n');
                        }
                    }
                    Err(_) => {
                        result.push_str(&format!(
                            "<!-- @include {} not found -->\n",
                            include_target.trim()
                        ));
                    }
                }
            }
            Ok(_) => {
                result.push_str(&format!(
                    "<!-- @include {} exceeds 40KB limit -->\n",
                    include_target.trim()
                ));
            }
            Err(_) => {
                result.push_str(&format!(
                    "<!-- @include {} not found -->\n",
                    include_target.trim()
                ));
            }
        }
    }

    result
}

fn resolve_include_path(include_target: &str, base_dir: &Path) -> PathBuf {
    if let Some(rest) = include_target.strip_prefix("~/") {
        // `~/` in an include names the person's own file, not Blazer's folder:
        // the real home is the right answer even in a build under test.
        if let Some(home) = crate::env::home_dir() {
            return home.join(rest);
        }
    }

    let path = Path::new(include_target);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    }
}

fn find_project_root(anchor: Option<&Path>) -> Option<PathBuf> {
    let start = anchor?;
    for ancestor in start.ancestors() {
        if ancestor.join(".blazer").join("config.toml").exists() {
            return Some(ancestor.to_path_buf());
        }
        if ancestor.join(".git").exists() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_frontmatter_strips_metadata() {
        let content = "---\nmemory_type: project\npriority: 5\nscope: local\n---\nHello";
        let (frontmatter, body) = parse_frontmatter(content);
        assert_eq!(frontmatter.memory_type.as_deref(), Some("project"));
        assert_eq!(frontmatter.priority, Some(5));
        assert_eq!(frontmatter.scope.as_deref(), Some("local"));
        assert_eq!(body.trim(), "Hello");
    }

    #[test]
    fn build_memory_prompt_loads_layered_files() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let project = temp.path().join("project");
        std::fs::create_dir_all(home.join(".blazer").join("rules")).unwrap();
        std::fs::create_dir_all(project.join(".blazer")).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();

        std::fs::write(
            home.join(".blazer").join("rules").join("00-base.md"),
            "managed",
        )
        .unwrap();
        std::fs::write(home.join(".blazer").join("AGENTS.md"), "user").unwrap();
        std::fs::write(project.join("CLAUDE.md"), "project").unwrap();
        std::fs::write(project.join(".blazer").join("AGENTS.md"), "local").unwrap();

        let files = load_all_memory_files_from(
            Some(&project),
            Some(&home.join(".blazer")),
            Some(&home),
            &[],
            true,
        );
        let combined = files
            .iter()
            .map(|file| file.content.trim().to_string())
            .collect::<Vec<_>>();

        assert_eq!(combined, vec!["managed", "user", "project", "local"]);
    }

    // 2026-10-31: AGENTS.md and CLAUDE.md were only listed, so an
    // agent followed them only if it chose to open them. Codex, opencode and
    // Claude Code put them in the prompt: they are instructions, not notes.
    #[test]
    fn instruction_files_go_in_whole_and_notes_stay_an_index() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let notes = temp.path().join("notes");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(
            project.join("AGENTS.md"),
            "# Reglas\nNunca hagas push sin preguntar.",
        )
        .unwrap();
        std::fs::write(
            notes.join("deploy.md"),
            "# Despliegue\nEl push a main despliega el servidor.",
        )
        .unwrap();
        let files = load_all_memory_files_from(
            Some(&project),
            None,
            None,
            &[MemoryRoot {
                path: notes.clone(),
                scope: MemoryScope::Workspace,
            }],
            true,
        );

        let prompt = render_memory_prompt(files, &[]);

        assert!(
            prompt.contains("Nunca hagas push sin preguntar."),
            "{prompt}"
        );
        assert!(prompt.contains("Despliegue"), "notes are listed: {prompt}");
        assert!(
            !prompt.contains("El push a main despliega el servidor."),
            "{prompt}"
        );
    }

    #[test]
    fn a_huge_instruction_file_is_cut_and_says_where_the_rest_is() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::write(
            project.join("CLAUDE.md"),
            "x".repeat(INSTRUCTION_FILE_MAX_CHARS * 2),
        )
        .unwrap();
        let files = load_all_memory_files_from(Some(&project), None, None, &[], true);

        let prompt = render_memory_prompt(files, &[]);

        assert!(prompt.len() < INSTRUCTION_FILE_MAX_CHARS + 2_000);
        assert!(prompt.contains("memory_read"), "{prompt}");
    }

    #[test]
    fn claude_user_memory_loads_only_when_the_flag_is_on() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let project = temp.path().join("project");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::write(home.join(".claude").join("CLAUDE.md"), "claude-user-memory").unwrap();

        let paths = |claude_memory: bool| {
            load_all_memory_files_from(Some(&project), None, Some(&home), &[], claude_memory)
                .iter()
                .map(|file| (file.path.clone(), file.scope))
                .collect::<Vec<_>>()
        };

        let on = paths(true);
        assert_eq!(
            on,
            vec![(home.join(".claude").join("CLAUDE.md"), MemoryScope::User)]
        );
        assert!(paths(false).is_empty());
    }

    #[test]
    fn expand_includes_supports_relative_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("extra.md"), "nested").unwrap();
        let mut visited = HashSet::new();
        let result = expand_includes("@include extra.md\nbody\n", root, &mut visited, 0);
        assert!(result.contains("nested"));
        assert!(result.contains("body"));
    }

    #[test]
    fn build_memory_prompt_loads_extra_roots() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let workspace_memory = temp.path().join("workspace-memory");
        let platform_memory = temp.path().join("platform-memory");
        let global_memory = temp.path().join("global-memory");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(&workspace_memory).unwrap();
        std::fs::create_dir_all(&platform_memory).unwrap();
        std::fs::create_dir_all(&global_memory).unwrap();

        std::fs::write(workspace_memory.join("workspace.md"), "# Workspace note").unwrap();
        std::fs::write(platform_memory.join("web.md"), "# Web memory").unwrap();
        std::fs::write(global_memory.join("shared.md"), "# Shared memory").unwrap();

        let files = load_all_memory_files_with_roots(
            Some(&project),
            &[
                MemoryRoot::new(workspace_memory, MemoryScope::Workspace),
                MemoryRoot::new(platform_memory, MemoryScope::Platform),
                MemoryRoot::new(global_memory, MemoryScope::Global),
            ],
        );

        let scopes = files.iter().map(|file| file.scope).collect::<Vec<_>>();
        assert!(scopes.contains(&MemoryScope::Workspace));
        assert!(scopes.contains(&MemoryScope::Platform));
        assert!(scopes.contains(&MemoryScope::Global));
    }

    #[test]
    fn remote_entries_are_named_the_way_memory_read_takes_them() {
        // The old line pinned `/api/memory/global/shared.md`, a URL no tool
        // could open: the index advertised notes the model could never read.
        // The entries now carry the name memory_read understands.
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();

        let remote_entries = vec![
            RemoteMemoryEntry {
                scope: "shared".to_string(),
                name: "precios.md".to_string(),
                title: Some("Precios 2026".to_string()),
                description: None,
            },
            RemoteMemoryEntry {
                scope: "shared".to_string(),
                name: "project.md".to_string(),
                title: None,
                description: None,
            },
        ];

        let prompt = build_memory_prompt_with_roots(Some(&project), &[], &remote_entries);
        assert!(prompt.contains("[shared] Precios 2026 — shared:precios.md"), "{prompt}");
        assert!(prompt.contains("[shared] project.md — shared:project.md"), "{prompt}");
        assert!(!prompt.contains("/api/memory/"), "{prompt}");
    }

    #[test]
    fn the_prompt_says_which_memory_is_the_folders_and_which_is_the_projects() {
        // Answer 6: they coexist. Both are indexed and the block says who sees
        // each one, so the model can tell where it is writing.
        let entries = vec![RemoteMemoryEntry {
            scope: "shared".to_string(),
            name: "precios.md".to_string(),
            title: Some("Precios 2026".to_string()),
            description: None,
        }];
        let prompt = render_memory_prompt(Vec::new(), &entries);
        assert!(prompt.contains("coexist"), "{prompt}");
        assert!(prompt.contains("`project`"), "{prompt}");
        assert!(prompt.contains("`shared`"), "{prompt}");
    }

    #[test]
    fn a_note_with_a_description_header_loads_as_it_always_did() {
        // Encargo 273: the description lives in the note's frontmatter. The
        // prompt loader already strips a frontmatter, so the header must not
        // leak into the body nor hide the H1 the index line is titled with.
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let memory = temp.path().join("memory");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(&memory).unwrap();
        std::fs::write(
            memory.join("riego.md"),
            "---\ndescription: \"Cuándo regar\"\n---\n# Riego\n\nPor la mañana.\n",
        )
        .unwrap();

        // claude_memory off: the test must not read the person's real home.
        let files = load_all_memory_files_with_options(
            Some(&project),
            &[MemoryRoot::new(memory, MemoryScope::Workspace)],
            false,
        );
        let note = files
            .iter()
            .find(|file| file.path.ends_with("riego.md"))
            .expect("the note is loaded");
        assert!(!note.content.contains("description:"), "{}", note.content);
        assert!(note.content.contains("# Riego"), "{}", note.content);

        let prompt = render_memory_prompt(files, &[]);
        assert!(prompt.contains("Riego"), "{prompt}");
        assert!(!prompt.contains("Cuándo regar"), "{prompt}");
    }

    // --- Encargo 276: the shared memory index the server lists ---

    #[test]
    fn the_shared_index_reader_understands_the_servers_fixed_answer() {
        // The fixed text both sides check (encargo 276): the server's route
        // test answers with these bytes, and this parser — the one the TUI
        // and the core tool share — must read them.
        let entries = remote_memory_entries_from_json(MEMORY_SCOPE_INDEX_JSON, "shared")
            .expect("the fixed answer is a list of notes");
        assert_eq!(
            entries,
            vec![
                RemoteMemoryEntry {
                    scope: "shared".into(),
                    name: "decisiones.md".into(),
                    title: Some("Decisiones".into()),
                    description: Some("Qué se decidió y cuándo abrirla".into()),
                },
                RemoteMemoryEntry {
                    scope: "shared".into(),
                    name: "precios.md".into(),
                    title: Some("Precios 2026".into()),
                    description: None,
                },
                RemoteMemoryEntry {
                    scope: "shared".into(),
                    name: "vieja.md".into(),
                    title: None,
                    description: None,
                },
            ]
        );
    }

    #[test]
    fn the_shared_index_reader_also_accepts_the_entries_wrapper() {
        // `GET /api/memory` has always answered `{"entries":[…]}`: a server
        // that answers the per-scope route with that shape is understood too.
        let wrapped = format!("{{\"entries\":{}}}", MEMORY_SCOPE_INDEX_JSON);
        let entries = remote_memory_entries_from_json(&wrapped, "shared")
            .expect("the wrapper is a list of notes too");
        assert_eq!(entries.len(), 3, "{entries:?}");
        assert_eq!(entries[0].name, "decisiones.md");
    }

    #[test]
    fn a_shared_index_that_is_not_a_list_names_no_notes() {
        assert!(remote_memory_entries_from_json("not json", "shared").is_none());
        assert!(remote_memory_entries_from_json(r#"{"error":"nope"}"#, "shared").is_none());
        assert!(
            remote_memory_entries_from_json(r#"{"entries":"nope"}"#, "shared").is_none()
        );
        // A list that is a list, even an empty one, is an answer.
        assert_eq!(remote_memory_entries_from_json("[]", "shared"), Some(vec![]));
    }

    #[test]
    fn a_wire_description_is_one_line_and_keeps_its_cap() {
        // The prompt block must not grow without limit: a description that
        // arrives with newlines or past the cap is cut the same way
        // `memory_save` cuts the ones it writes.
        let body = serde_json::json!([{
            "name": "a.md",
            "description": format!("  línea uno\nlínea dos  {}", "x".repeat(MAX_DESCRIPTION_CHARS))
        }])
        .to_string();
        let entries = remote_memory_entries_from_json(&body, "shared").unwrap();
        let description = entries[0].description.as_deref().unwrap();
        assert!(!description.contains('\n'), "{description:?}");
        assert!(
            description.chars().count() <= MAX_DESCRIPTION_CHARS,
            "{description:?}"
        );
        assert!(description.starts_with("línea uno línea dos"), "{description:?}");
    }

    #[test]
    fn the_prompt_caps_the_shared_notes_and_says_how_many_it_left_out() {
        let entries = |count: usize| -> Vec<RemoteMemoryEntry> {
            (0..count)
                .map(|n| RemoteMemoryEntry {
                    scope: "shared".into(),
                    name: format!("nota-{n}.md"),
                    title: None,
                    description: None,
                })
                .collect()
        };
        let listed = |prompt: &str| prompt.matches("- [shared] ").count();

        let full = render_memory_prompt(Vec::new(), &entries(MAX_SHARED_NOTES_IN_PROMPT));
        assert_eq!(listed(&full), MAX_SHARED_NOTES_IN_PROMPT);
        assert!(!full.contains("more shared notes"), "{full}");

        let cut = render_memory_prompt(Vec::new(), &entries(MAX_SHARED_NOTES_IN_PROMPT + 3));
        assert_eq!(listed(&cut), MAX_SHARED_NOTES_IN_PROMPT);
        assert!(cut.contains("3 more shared notes"), "{cut}");
        assert!(cut.contains("memory_index"), "{cut}");
    }

    #[test]
    fn the_prompt_shows_the_description_where_the_local_index_does() {
        // The local index line (MEMORY.md) shows the note's description when
        // it has one and its title otherwise; the shared line follows the
        // same rule, in the same shape — no new format.
        let entries = vec![
            RemoteMemoryEntry {
                scope: "shared".into(),
                name: "riego.md".into(),
                title: Some("Riego".into()),
                description: Some("Cuándo regar".into()),
            },
            RemoteMemoryEntry {
                scope: "shared".into(),
                name: "precios.md".into(),
                title: Some("Precios 2026".into()),
                description: None,
            },
        ];
        let prompt = render_memory_prompt(Vec::new(), &entries);
        assert!(
            prompt.contains("[shared] Cuándo regar — shared:riego.md"),
            "{prompt}"
        );
        assert!(
            prompt.contains("[shared] Precios 2026 — shared:precios.md"),
            "{prompt}"
        );
    }
}
