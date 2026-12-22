use std::path::PathBuf;

use blazer_common::{
    load_all_memory_files_with_options, ClientSurface, MemoryRoot, MemoryScope, PromptWorkload,
    ToolType,
};
use blazer_core::{find_project_root, run_git};
use serde_json::{json, Value};

use crate::backend::BackendRouteHandles;
use crate::config::Config;
use crate::files::{
    artifacts_dir, current_workspace_id, global_memory_dir, logs_dir, platform_memory_dir,
    project_assets_dir, repo_worktree_dir, scratch_dir, session_workspace_dir,
    workspace_memory_dir, workspace_root_dir,
};
use crate::mcp_config;

/// Whether this server can bring a bubblewrap jail up. `pub(crate)` because the
/// `/status` card asks the same question the manifest answers (lot 197).
pub(crate) fn bubblewrap_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        return std::process::Command::new("bwrap")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
    }

    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

fn memory_scope_label(scope: MemoryScope) -> &'static str {
    match scope {
        MemoryScope::Managed => "managed",
        MemoryScope::User => "user",
        MemoryScope::Project => "project",
        MemoryScope::Local => "local",
        // One vocabulary with the tools (decided 2026-01-12): the project level
        // is called `project`; `workspace` is its older name on this surface.
        MemoryScope::Workspace => "project",
        MemoryScope::Platform => "platform",
        MemoryScope::Global => "global",
    }
}

fn memory_title(content: &str, path: &std::path::Path) -> String {
    content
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
            path.file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("memory")
                .replace(['_', '-'], " ")
        })
}

/// True for surfaces that embed blazer-core locally (TUI, FenixPad).
/// These clients store sessions locally (~/.blazer/…), operate directly in
/// projectRoot, and must NOT see server-internal storage paths or the
/// blazer-remote session repo worktree.
fn is_local_client(surface: ClientSurface) -> bool {
    matches!(
        surface,
        ClientSurface::Tui | ClientSurface::FenixPad | ClientSurface::Unknown
    )
}

/// The tool a runtime hands its model to run a command.
///
/// The web chat drives the runner through `workspace_exec`: a JSON call whose
/// arguments are the command, a cwd and a profile, answered with a record. A
/// coder job is the TUI's coding agent moved to the server (lote 166), so it
/// gets `bash` and `git` — the names and schemas a coding model is trained on —
/// with the same runner jail underneath. Deciding it here, from the pair that
/// already decides the tool list and the workspace, is what keeps "if this is
/// the coder" out of the rest of the code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShellTool {
    /// `bash` and `git`, both jailed by the job's runner.
    Shell,
    /// The `workspace_exec` wrapper over the same jail.
    Wrapper,
}

fn shell_tool(surface: ClientSurface, workload: PromptWorkload) -> ShellTool {
    // An autonomous turn is the coder: the job that clones a repo, works on it
    // and pushes a branch. Everything else that reaches a runner keeps the web
    // chat's wrapper, which is what it has always had.
    if matches!(surface, ClientSurface::Web) && workload == PromptWorkload::Autonomous {
        ShellTool::Shell
    } else {
        ShellTool::Wrapper
    }
}

/// `name=<8 hex of sha256>/<bytes>` for each prompt part, space-separated.
/// Logged once per web turn so a prompt-cache miss can be traced to the part
/// that changed between two turns of the same session.
pub fn prompt_fingerprint(parts: &[(&str, &str)]) -> String {
    use sha2::{Digest, Sha256};
    parts
        .iter()
        .map(|(name, text)| {
            let digest = Sha256::digest(text.as_bytes());
            let short: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
            format!("{name}={short}/{}", text.len())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// How MCP servers are added and managed, told the way THIS surface does it.
/// The TUI and FenixPad have `/mcp` orders and their own `~/.blazer/mcp.json`;
/// the web manages the server's MCP in its settings, and its chat runs in a
/// sandbox that cannot edit the server's config, so it must point the person
/// there rather than promise to do it.
fn mcp_section(
    surface: ClientSurface,
    config_path: Option<String>,
    servers: Vec<String>,
    doc_path: Option<String>,
) -> Value {
    let reminder = "Only server names should be assumed from ambient reminders; inspect resources/prompts/tools explicitly before relying on them.";
    if is_local_client(surface) {
        serde_json::json!({
            "supported": true,
            "configPath": config_path,
            "configuredServers": servers,
            "documentationPath": doc_path,
            "slashCommands": [
                "/mcp",
                "/mcp registry",
                "/mcp file",
                "/mcp reload",
                "/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]",
                "/mcp add http <name> <url>",
                "/mcp add sse <name> <url>",
                "/mcp remove <name>"
            ],
            "notes": [
                "The person adds and manages MCP servers with the /mcp orders above.",
                "If they explicitly want you to set one up, edit the config file above and then run /mcp reload.",
                reminder
            ]
        })
    } else {
        serde_json::json!({
            "supported": true,
            "configuredServers": servers,
            "howToAdd": "In the web app: Settings (Ajustes) → Integrations (Integraciones) → MCP → «Añadir un servidor» / add a server, or pick one from the catalogue there. Adding, connecting and restarting servers all happen in that screen.",
            "notes": [
                "You cannot add or change MCP servers from this chat: your commands run in a sandbox that does not reach the server's configuration. Point the person to the settings screen above; you may prepare the values they will paste (name, URL, command).",
                "There are no /mcp orders in the web chat.",
                reminder
            ]
        })
    }
}

/// The connectors in `mcp.json`: where the file is, their names, and whether
/// any of them runs on this machine (the only ones a closed backend may use).
fn configured_mcp_servers() -> (Option<String>, Vec<String>, bool) {
    let config_path = mcp_config::McpConfig::default_path()
        .ok()
        .map(|path| path.display().to_string());

    let mut stays_here = false;
    let mut servers = match mcp_config::McpConfig::load_default() {
        Ok(Some(config)) => {
            stays_here = config
                .mcp_servers
                .values()
                .any(|server| !blazer_mcp::config_reaches_outside(server));
            config.mcp_servers.keys().cloned().collect::<Vec<_>>()
        }
        _ => Vec::new(),
    };
    servers.sort();

    (config_path, servers, stays_here)
}

fn project_memory_dir(storage_root: &std::path::Path, slug: &str) -> PathBuf {
    let own = storage_root.join("projects").join(slug).join("memory");
    let marker = own.join(".bound-to");
    if let Ok(target) = std::fs::read_to_string(marker) {
        let target = target.trim();
        if crate::sync::is_safe_slug(target) {
            return storage_root.join("projects").join(target).join("memory");
        }
    }
    own
}

fn mcp_autoconfig_doc_path(cwd: Option<&PathBuf>) -> Option<String> {
    let cwd = cwd?;
    ["docs/ops/MCP_AUTOCONFIG.md", "MCP_AUTOCONFIG.md"]
        .into_iter()
        .map(|relative| cwd.join(relative))
        .find(|path| path.exists())
        .map(|path| path.display().to_string())
}

fn git_info_json(project_root: Option<&PathBuf>, session_repo: Option<&PathBuf>) -> Value {
    let project_branch = project_root
        .and_then(|path| run_git(path, &["branch", "--show-current"]).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    let project_head = project_root
        .and_then(|path| run_git(path, &["rev-parse", "--short", "HEAD"]).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    let session_repo_exists = session_repo
        .map(|path| run_git(path, &["rev-parse", "--is-inside-work-tree"]).is_ok())
        .unwrap_or(false);

    let session_branch = session_repo
        .filter(|_| session_repo_exists)
        .and_then(|path| run_git(path, &["branch", "--show-current"]).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    let session_head = session_repo
        .filter(|_| session_repo_exists)
        .and_then(|path| run_git(path, &["rev-parse", "--short", "HEAD"]).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    json!({
        "projectRoot": project_root.map(|path| path.display().to_string()),
        "projectBranch": project_branch,
        "projectHead": project_head,
        "sessionRepoDir": session_repo.filter(|_| session_repo_exists).map(|path| path.display().to_string()),
        "sessionRepoActive": session_repo_exists,
        "sessionBranch": session_branch,
        "sessionHead": session_head,
        "notes": [
            "Autonomous runs can use a dedicated git worktree inside the session workspace.",
            "When a sessionRepoDir is present, prefer that repository root for edits, git status, commits, and experiments."
        ]
    })
}

fn available_host_tools_json(
    surface: ClientSurface,
    workload: PromptWorkload,
    allow_outbound_api: bool,
    vision_supported: bool,
    has_mcp: bool,
    has_oracle: bool,
    blocked_tools: &[String],
    research_turn: bool,
) -> Vec<Value> {
    let restrict_web_chat =
        matches!(surface, ClientSurface::Web) && workload == PromptWorkload::Chat;
    let tools = if restrict_web_chat {
        // Web chat: no oracle (requires interactive agent session). File tools
        // are path-confined by HostPathPolicy (write_roots = repo/artifacts/
        // scratch/logs; attachments stay read-only), and the runner workspace
        // is volume-shared into this container at the same /workspaces path —
        // so write_file/edit_file give a direct, structured way to create and
        // patch workspace files without going through bash heredocs in
        // workspace_exec. Mirror: system_prompt.rs `should_expose_in_prompt`.
        let mut tools = vec![
            ToolType::ReadFile,
            ToolType::WriteFile,
            ToolType::EditFile,
            ToolType::NotebookEdit,
            ToolType::ListDir,
            ToolType::Grep,
            ToolType::Glob,
            ToolType::WorkspaceExec,
            ToolType::WorkspacePersist,
            ToolType::WorkspacePutAttachment,
            ToolType::WorkspaceManage,
            ToolType::WorkspaceGuide,
            ToolType::ArtifactList,
            ToolType::ArtifactRead,
            ToolType::ArtifactPublish,
            ToolType::Canvas,
            ToolType::ToolSearch,
            ToolType::HostCapabilities,
            ToolType::AskUser,
            ToolType::WebFetch,
            ToolType::WebSearch,
            ToolType::YoutubeSearch,
            ToolType::YoutubeInspect,
            ToolType::YoutubeFrames,
            ToolType::StorageRead,
            ToolType::StorageWrite,
            ToolType::ContactsRead,
            ToolType::ContactsWrite,
            ToolType::GithubRead,
            ToolType::GithubWrite,
            ToolType::FigmaInspect,
            ToolType::FigmaExport,
            ToolType::MailRead,
            ToolType::MailWrite,
            ToolType::ImageAnalysis,
            ToolType::MemoryIndex,
            ToolType::MemoryRead,
            ToolType::MemorySave,
            ToolType::SkillIndex,
            ToolType::SkillRead,
            ToolType::SkillWrite,
            ToolType::SkillRefine,
            ToolType::SkillDelete,
            ToolType::SkillProposals,
            ToolType::KnowledgeSearch,
            ToolType::KnowledgeRead,
            ToolType::Ocr,
            ToolType::ReadAttachmentPages,
            ToolType::RenderPdfPages,
            // Paid generation, and only because this surface now has the
            // card: `web/src/lib/components/chat/GenerationCard.svelte` asks
            // before anything runs, letting the person change the prompt, the
            // model, the effort, the size, the aspect and the duration and see
            // the price (priced by `POST /api/generation/card`, which reads the
            // same catalog and the same fal rate as the TUI). The core makes it
            // ask ALWAYS — `always_requires_approval`, checked before the
            // permission mode, so `auto` and YOLO ask too. The test at the
            // bottom of this file holds the two halves together: no card, no
            // tool.
            ToolType::GenerateImage,
            ToolType::GenerateVideo,
            // Lote 246: the catalog search only reads (no card needed, no
            // spend), so the web chat is offered it next to the generation
            // tools it feeds. Mirror: system_prompt.rs should_expose_in_prompt.
            ToolType::FindGenerationModels,
            // Lote 135d: los ajustes del servidor. La lista es el permiso de
            // ejecución del turno (`execute_unprotected` la consulta), así que
            // sin estas dos filas el chat de la web tendría el desk y no podría
            // llamarlo. `set_config` pregunta siempre —también en `auto` y en
            // `yolo`— y `plan`/`swarm` lo rechazan, que es la regla del lote; el
            // `preview` del cambio viaja en el `tool_request` y la tarjeta del
            // chat lo pinta (`web/src/lib/components/chat/MessageList.svelte`).
            ToolType::ReadConfig,
            ToolType::SetConfig,
        ];
        // Deep Research turns (spec §B3): the plan tools ARE the research
        // plan, so they are admitted here (the `research` agent definition
        // does NOT block them, unlike `investigate`). `propose_plan` is the
        // approval gate that puts that plan in front of the user — a role
        // `ask_user` used to play, badly: given a tool that means "ask the
        // human something", the model wrote the plan's own sub-questions as
        // questions for the user and announced an approval nobody had given.
        // Mirror: system_prompt.rs `should_expose_in_prompt` (research_turn).
        if research_turn {
            tools.extend([
                ToolType::PlanList,
                ToolType::PlanRead,
                ToolType::PlanWrite,
                ToolType::PlanEdit,
                ToolType::ProposePlan,
            ]);
        }
        tools
    } else {
        let is_tui_or_fenixpad = matches!(surface, ClientSurface::Tui | ClientSurface::FenixPad);
        let mut tools = vec![
            ToolType::ReadFile,
            ToolType::WriteFile,
            ToolType::EditFile,
            ToolType::NotebookEdit,
            ToolType::ListDir,
            ToolType::MoveFile,
            ToolType::CopyFile,
            ToolType::Grep,
            ToolType::Glob,
            ToolType::Bash,
            ToolType::Git,
            ToolType::WorkspaceExec,
            ToolType::Canvas,
            ToolType::ToolSearch,
            ToolType::HostCapabilities,
            ToolType::AskUser,
            ToolType::WebFetch,
            ToolType::WebSearch,
            ToolType::YoutubeSearch,
            ToolType::YoutubeInspect,
            ToolType::YoutubeFrames,
            ToolType::StorageRead,
            ToolType::StorageWrite,
            ToolType::ContactsRead,
            ToolType::ContactsWrite,
            ToolType::GithubRead,
            ToolType::GithubWrite,
            ToolType::FigmaInspect,
            ToolType::FigmaExport,
            ToolType::MailRead,
            ToolType::MailWrite,
            ToolType::ImageAnalysis,
            ToolType::OracleCall,
            ToolType::McpCall,
            ToolType::MemoryIndex,
            ToolType::MemoryRead,
            ToolType::MemorySave,
            ToolType::SkillIndex,
            ToolType::SkillRead,
            ToolType::SkillWrite,
            ToolType::SkillRefine,
            ToolType::SkillDelete,
            ToolType::SkillProposals,
            ToolType::KnowledgeSearch,
            ToolType::KnowledgeRead,
            ToolType::RenderPdfPages,
            // Lote 246: the catalog search only reads, so a headless surface
            // (a coder job, a TUI in server mode) is offered it even though it
            // is not offered the paid generation tools, which need a card
            // nobody here can answer.
            ToolType::FindGenerationModels,
        ];
        // Artifact tools only make sense for web surface (they require an artifact panel to display)
        if !is_tui_or_fenixpad {
            tools.extend([
                ToolType::ArtifactList,
                ToolType::ArtifactRead,
                ToolType::ArtifactPublish,
            ]);
        }
        // SuperShell tools: only available on TUI and FenixPad (require PTY/terminal)
        if is_tui_or_fenixpad {
            tools.extend([
                ToolType::SuperShellSpawn,
                ToolType::SuperShellWrite,
                ToolType::SuperShellRead,
                ToolType::SuperShellListExecutions,
                ToolType::SuperShellKill,
            ]);
        }
        // A coder job's shell is `bash` (and `git`) in the runner's jail, so the
        // wrapper that drives that same jail for the web chat is not offered:
        // two doors to one room, and the model was walking through the wrong one
        // and losing a turn (lote 166). The artifact family goes with it — it is
        // the chat's panel and download button, and a job has neither: its
        // deliverable is a branch and a pull request.
        if shell_tool(surface, workload) == ShellTool::Shell {
            tools.retain(|tool| {
                !matches!(
                    tool,
                    ToolType::WorkspaceExec
                        | ToolType::WorkspacePersist
                        | ToolType::WorkspacePutAttachment
                        | ToolType::WorkspaceManage
                        | ToolType::WorkspaceGuide
                        | ToolType::ArtifactList
                        | ToolType::ArtifactRead
                        | ToolType::ArtifactPublish
                )
            });
        }
        tools
    };

    tools
        .into_iter()
        .filter(|tool| match tool {
            ToolType::WebFetch
            | ToolType::WebSearch
            | ToolType::YoutubeSearch
            | ToolType::YoutubeInspect
            | ToolType::GithubRead
            | ToolType::GithubWrite
            | ToolType::FigmaInspect => allow_outbound_api,
            ToolType::YoutubeFrames | ToolType::FigmaExport => {
                allow_outbound_api && vision_supported
            }
            ToolType::ImageAnalysis => vision_supported,
            // Rendering PDF pages to images is only useful if the pages can then
            // be *seen*: gate it on the same vision signal as image_analysis.
            // Without a vision route the manifest steers the model to `ocr`.
            ToolType::RenderPdfPages => vision_supported,
            ToolType::OracleCall => has_oracle,
            ToolType::McpCall => has_mcp,
            _ => true,
        })
        .filter(|tool| !blocked_tools.contains(&tool.name().to_string()))
        .map(|tool| {
            let guidance = tool.guidance();
            json!({
                "id": tool.name(),
                "summary": guidance.get("summary").cloned().unwrap_or_else(|| Value::String(tool.description().to_string())),
                "whenToUse": guidance.get("whenToUse").cloned().unwrap_or_else(|| json!([])),
                "avoidWhen": guidance.get("avoidWhen").cloned().unwrap_or_else(|| json!([])),
                "examples": guidance.get("examples").cloned().unwrap_or_else(|| json!([])),
                "schemaHint": tool.prompt_description(),
            })
        })
        .collect()
}

fn tool_profiles_json(is_local: bool) -> Value {
    let mut profiles = vec![
        json!({
            "id": "docs_lab",
            "status": "available_now",
            "purpose": "Document inspection, extraction, and conversion around uploaded files.",
            "bestFor": ["pdf", "docx", "markdown", "text", "csv", "json"],
            "outputAreas": ["artifacts", "scratch", "logs"],
            "notes": [
                "Use attachment paths and scratch scripts for extraction or conversion work.",
                "PDF text extraction is still limited; the host can store PDFs and let tools/scripts inspect them."
            ]
        }),
        json!({
            "id": "python_lab",
            "status": "available_now",
            "purpose": "Generate scripts, reports, structured data outputs, and artifacts.",
            "bestFor": ["analysis", "report generation", "format conversion", "plots", "automation"],
            "outputAreas": ["artifacts", "scratch", "logs"],
            "notes": [
                "Prefer scratch for intermediate files and artifacts for user-facing outputs.",
                "Useful for turning uploaded structured data into reports or downloadable files."
            ]
        }),
    ];

    // git_lab implies an isolated session repo worktree — only relevant for
    // server-managed surfaces (web, blazer-remote). Local clients (TUI/FenixPad)
    // use git directly on the project repo via the Git tool.
    if !is_local {
        profiles.push(json!({
            "id": "git_lab",
            "status": "available_now",
            "purpose": "Work on an isolated repo worktree tied to the current session.",
            "bestFor": ["edits", "tests", "commits", "branch work", "autonomous coding tasks"],
            "outputAreas": ["repo", "logs"],
            "notes": [
                "When a session repo is present, prefer it over the project root for edits and git operations.",
                "This is isolation-by-worktree, not a VM."
            ]
        }));
    }

    profiles.push(json!({
        "id": "cad_lab",
        "status": "planned",
        "purpose": "Future STEP/STL/3MF/CAD generation and inspection workflows.",
        "bestFor": ["step", "stl", "3mf", "cadquery", "freecad", "openscad"],
        "outputAreas": ["artifacts", "scratch", "logs"],
        "notes": [
            "Reserved for future CAD-specific toolchains or containerized profiles."
        ]
    }));

    let mut summary = vec![
        "docs_lab: inspect and convert document-style inputs",
        "python_lab: script-driven analysis, reporting, and file generation",
    ];
    if !is_local {
        summary.push("git_lab: isolated repo worktree for edits, commits, and experimentation");
    }
    summary.push("cad_lab: planned profile for STEP/STL/3MF/CAD workflows");

    json!({
        "summary": summary,
        "profiles": profiles
    })
}

/// Which project this turn's memory belongs to.
///
/// The client's answer wins over the disk lookup, and that order is the whole
/// point: an ephemeral session is deliberately kept out of the session index,
/// so the lookup returns nothing for it — but being unsaved is not the same as
/// being outside the project. Trusting the disk first meant a temporary chat
/// opened inside a project was handed the generic workspace memory and then
/// told the user, with confidence, that it had nothing saved.
///
/// Local clients (TUI, FenixPad) get `None` regardless: they work in a real
/// directory on the user's machine, not in a server-side project tree.
fn resolve_project_scope(
    is_local: bool,
    from_client: Option<&str>,
    from_index: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if is_local {
        return None;
    }
    from_client
        .map(str::trim)
        .filter(|slug| !slug.is_empty())
        .map(str::to_string)
        .or_else(from_index)
}

pub fn build_host_capabilities_manifest(
    config: &Config,
    routes: &BackendRouteHandles,
    surface: ClientSurface,
    workload: PromptWorkload,
    session_id: Option<&str>,
    // The project this turn belongs to, straight from the client. Takes
    // precedence over looking the session up on disk, because an ephemeral
    // session is deliberately absent from the index — and being unsaved is not
    // the same as being outside the project.
    project_scope_override: Option<&str>,
    runner: Option<(&str, &str)>,
    // The workspace's living skill doc (`WORKSPACE.md`), if any — injected so the
    // agent reads "how to use this, what's here, known issues" before acting.
    runner_doc: Option<&str>,
    // A nudge to consolidate look-alike ephemeral workspaces, if they're piling up.
    runner_consolidation: Option<&str>,
    // Catalog of session attachments (id, name, kind, size) — injected so the model
    // knows what files it can pull with workspace_put_attachment.
    available_attachments: Option<Value>,
    blocked_tools: &[String],
    // Deep Research turn flag: admits the plan tools + flags the runtime.
    research_turn: bool,
    // (run_id, run_dir) when the run dir exists — confines file tools to it
    // and echoes the run id on server-tool requests. None = research turn
    // with degraded storage (run creation failed).
    research_run: Option<(&str, &std::path::Path)>,
) -> Value {
    let backend = &routes.agent;
    let fim_backend = &routes.fim;
    let vision_backend = &routes.vision;
    let oracle_backend = &routes.oracle;
    let cwd = std::env::current_dir().ok();
    let workspace_id = current_workspace_id();
    let (mcp_config_path, mcp_servers, connector_stays_here) = configured_mcp_servers();
    // A closed backend keeps `mcp_call` only for the connectors that run on
    // this machine; the ones that go out are not offered (decided 03-12).
    let has_mcp =
        !mcp_servers.is_empty() && (config.backend.allow_outbound_api || connector_stays_here);
    let mcp_doc_path = mcp_autoconfig_doc_path(cwd.as_ref());
    let storage_root_raw = PathBuf::from(&config.storage.worktrees_dir);
    let storage_root = if storage_root_raw.is_absolute() {
        storage_root_raw
    } else {
        std::env::current_dir()
            .unwrap_or_default()
            .join(&storage_root_raw)
    };
    let is_local = is_local_client(surface);
    let session_project_scope = resolve_project_scope(is_local, project_scope_override, || {
        session_id.and_then(|sid| crate::runner::project_scope_for_session(config, sid))
    });
    let project_root = session_project_scope
        .as_deref()
        .map(|slug| storage_root.join("projects").join(slug))
        .or_else(|| find_project_root(cwd.as_deref()));
    let platform_memory = platform_memory_dir(&storage_root, surface.as_str());
    let global_memory = global_memory_dir(&storage_root);
    let bubblewrap_available = bubblewrap_available();
    let server_platform = std::env::consts::OS;
    // For local clients (TUI/FenixPad) workspace memory is stored on the client
    // machine alongside sessions: ~/.blazer/workspaces/{id}/memory/.
    // Server-managed surfaces (web, blazer-remote) use server storage.
    let workspace_memory = if let Some(slug) = session_project_scope.as_deref() {
        project_memory_dir(&storage_root, slug)
    } else if is_local {
        blazer_core::blazer_dir()
            .join("workspaces")
            .join(&workspace_id)
            .join("memory")
    } else {
        workspace_memory_dir(&storage_root)
    };
    let restrict_web_chat =
        matches!(surface, ClientSurface::Web) && workload == PromptWorkload::Chat;
    // How this server contains a command, as the sessions status card and the
    // manifest both name it (lot 197, decision 12). `no_platform_jail` is its
    // own value: `advisory_workspace` is a machine without `bwrap`, which
    // somebody can install, and a Windows or macOS server is a different answer
    // that nobody can fix that way.
    let jail_state = crate::sessions::SandboxStatus::of(
        blazer_core::tools::jail::Platform::here(),
        bubblewrap_available,
    );
    let isolation_mode = if jail_state.state == "no-platform" {
        "no_platform_jail"
    } else if restrict_web_chat && bubblewrap_available {
        "bubblewrap_artifact_workspace"
    } else {
        "advisory_workspace"
    };
    // blazer-remote session repo worktree: only for server-managed autonomous runs,
    // never exposed to local surfaces (TUI/FenixPad) or plain web chat.
    let session_repo = if is_local || restrict_web_chat {
        None
    } else {
        session_id.map(|sid| repo_worktree_dir(&storage_root, sid))
    };
    let git = if restrict_web_chat {
        git_info_json(None, None)
    } else {
        git_info_json(project_root.as_ref(), session_repo.as_ref())
    };

    // For local surfaces the agent only needs to know projectRoot (where tools
    // actually operate). Server storage internals are irrelevant and confusing.
    let workspace = if is_local {
        let local_session_hint = session_id
            .map(|sid| format!("~/.blazer/workspaces/{}/sessions/{}/", workspace_id, sid));
        json!({
            "surface": surface.as_str(),
            "workspaceId": workspace_id,
            "sessionId": session_id,
                "projectRoot": project_root.as_ref().map(|p| p.display().to_string()),
                "projectScope": session_project_scope.clone(),
            "sessionStoredLocally": true,
            "localSessionDir": local_session_hint,
            "memoryDir": workspace_memory.display().to_string(),
            "note": "Tools operate inside projectRoot. Session transcript is stored locally by the client at localSessionDir. Server storage paths are not relevant for this surface."
        })
    } else {
        session_id.map(|sid| {
            let root = session_workspace_dir(&storage_root, sid);
            let mut json = json!({
                "workspaceId": workspace_id,
                "sessionId": sid,
                "sessionBound": true,
                "projectScope": session_project_scope.clone(),
                "workspaceRoot": workspace_root_dir(&storage_root).display().to_string(),
                "root": root.display().to_string(),
                "repoDir": if restrict_web_chat {
                    Value::Null
                } else {
                    Value::String(repo_worktree_dir(&storage_root, sid).display().to_string())
                },
                // Where uploads ACTUALLY land (project_assets_dir). This used to
                // advertise the per-session attachments dir, which uploads stopped
                // writing to long ago: the directory was empty, and because this
                // value also seeds the file-tool path jail, the agent was denied
                // read_file on the very attachment the user had just given it.
                // One source of truth — the upload path and this must never
                // diverge again.
                "attachmentsDir": project_assets_dir(&storage_root, session_project_scope.as_deref()).display().to_string(),
                "artifactsDir": artifacts_dir(&storage_root, sid).display().to_string(),
                "scratchDir": scratch_dir(&storage_root, sid).display().to_string(),
                "logsDir": logs_dir(&storage_root, sid).display().to_string(),
                "memoryDir": workspace_memory.display().to_string(),
                "preferredGenerationDir": artifacts_dir(&storage_root, sid).display().to_string(),
                "projectRoot": if restrict_web_chat {
                    Value::Null
                } else {
                    project_root
                        .as_ref()
                        .map(|path| Value::String(path.display().to_string()))
                        .unwrap_or(Value::Null)
                },
            });
            // Deep Research: advertise the run so core confines file tools to
            // it (read-only) and echoes the run id on server-tool requests.
            if let Some((run_id, run_dir)) = research_run {
                if let Some(obj) = json.as_object_mut() {
                    obj.insert("researchRun".to_string(), Value::String(run_id.to_string()));
                    obj.insert(
                        "researchDir".to_string(),
                        Value::String(run_dir.display().to_string()),
                    );
                }
            }
            json
        })
        .unwrap_or_else(|| json!({
            "workspaceId": workspace_id,
            "sessionId": Value::Null,
            "sessionBound": false,
            "workspaceRoot": workspace_root_dir(&storage_root).display().to_string(),
            "root": Value::Null,
            "repoDir": Value::Null,
            "attachmentsDir": Value::Null,
            "artifactsDir": Value::Null,
            "scratchDir": Value::Null,
            "logsDir": Value::Null,
            "memoryDir": workspace_memory.display().to_string(),
            "preferredGenerationDir": Value::Null,
            "projectRoot": project_root.as_ref().map(|path| path.display().to_string()),
        }))
    };

    let memory_files = load_all_memory_files_with_options(
        project_root.as_deref().or(cwd.as_deref()),
        &[
            MemoryRoot::new(workspace_memory.clone(), MemoryScope::Workspace),
            MemoryRoot::new(platform_memory.clone(), MemoryScope::Platform),
            MemoryRoot::new(global_memory.clone(), MemoryScope::Global),
        ],
        config.agent.claude_code_skills_enabled,
    )
    .into_iter()
    .map(|file| {
        json!({
            "title": memory_title(&file.content, &file.path),
            "path": file.path.display().to_string(),
            "scope": memory_scope_label(file.scope),
            "memoryType": file.frontmatter.memory_type,
            "priority": file.frontmatter.priority,
        })
    })
    .collect::<Vec<_>>();
    let has_oracle = routes.configured_oracle_provider_id.is_some();
    let tool_inventory = available_host_tools_json(
        surface,
        workload,
        config.backend.allow_outbound_api,
        vision_backend.config.vision_supported_for_active_model(),
        has_mcp,
        has_oracle,
        blocked_tools,
        research_turn,
    );

    // The memory-scope enum lists two runtimes' names side by side and only one
    // family exists in any given session. A model asked "what is in this
    // project's memory?" reasonably reaches for the scope literally called
    // `project`, indexes nothing, and reports an empty directory with complete
    // confidence — observed live on 2026-08-16, on a project whose memory was
    // sitting in `workspace` all along.
    let memory_notes = {
        let mut notes = vec![
            // One name per level (decided 11-12): `workspace` is the old
            // spelling of `project`, still answered when a conversation that
            // learned it asks, and no longer taught here.
            json!("Three memory levels: `project` for this project's shared context, `platform` for app/surface-level preferences, and `global` only when the user explicitly wants cross-surface carry-over."),
            json!("Call memory_index(scope) to browse files with section line ranges. Call memory_read(path, section?) to load a file or a specific section. Call memory_save(scope, path, content, description?) to persist notes — description is one line: what the note is for and when to open it."),
            json!("Only the scopes listed in memory.dirs above exist on this surface. `user` and `local` are LOCAL-runtime scope names and index nothing here — do not use them, and never read an empty result from one as evidence that nothing is stored."),
        ];
        if let Some(slug) = session_project_scope.as_deref() {
            notes.push(json!(format!(
                "This session belongs to project '{slug}'. Its memory is the `project` scope — that is where to look for, and where to save, anything project-specific."
            )));
        }
        serde_json::Value::Array(notes)
    };

    let mut manifest = json!({
        "schema": "blazer.host_capabilities/v1",
        "summary": {
            "executionMode": "server",
            "surface": surface.as_str(),
            "workload": workload.as_str(),
            "provider": backend.config.display_name(&backend.id),
            "model": backend.config.model_name,
            "workspaceId": workspace_id,
            "hasSessionWorkspace": session_id.is_some(),
            "availableTopics": ["summary", "runtime", "backend", "workspace", "storage", "attachments", "artifacts", "tools", "tool_profiles", "memory", "multimodal", "limits", "policy", "git", "mcp"],
            "callForDetails": "Call host_capabilities(topic) with one of: workspace, storage, attachments, artifacts, tools, tool_profiles, memory, multimodal, backend, limits, policy, git, mcp. Call tool_search(query) if you need exact tool names or schemas."
        },
        "runtime": {
            "executionMode": "server",
            "surface": surface.as_str(),
            "workload": workload.as_str(),
            "research": research_turn,
            "assistantName": config.agent.assistant_name,
            "serverPlatform": server_platform,
            "recommendedServerPlatform": "linux",
            "recommendedDeployment": "ubuntu_server",
            "wslSupported": true,
            "bubblewrapAvailable": bubblewrap_available,
            "jailState": jail_state,
            "isolationMode": isolation_mode,
        },
        "backend": {
            "providerId": backend.id,
            "providerKind": backend.config.provider,
            "providerLabel": backend.config.display_name(&backend.id),
            "baseUrl": backend.config.base_url,
            "model": backend.config.model_name,
            "contextSize": backend.config.context_size_for_active_model(),
            "visionSupported": backend.config.vision_supported_for_active_model(),
            "allowOutboundApi": config.backend.allow_outbound_api,
            "routes": {
                "agent": {
                    "configuredProviderId": Value::Null,
                    "providerId": backend.id,
                    "providerKind": backend.config.provider,
                    "providerLabel": backend.config.display_name(&backend.id),
                    "baseUrl": backend.config.base_url,
                    "model": backend.config.model_name,
                    "visionSupported": backend.config.vision_supported_for_active_model(),
                },
                "fim": {
                    "configuredProviderId": routes.configured_fim_provider_id,
                    "providerId": fim_backend.id,
                    "providerKind": fim_backend.config.provider,
                    "providerLabel": fim_backend.config.display_name(&fim_backend.id),
                    "baseUrl": fim_backend.config.base_url,
                    "model": fim_backend.config.model_name,
                    "visionSupported": fim_backend.config.vision_supported_for_active_model(),
                },
                "vision": {
                    "configuredProviderId": routes.configured_vision_provider_id,
                    "providerId": vision_backend.id,
                    "providerKind": vision_backend.config.provider,
                    "providerLabel": vision_backend.config.display_name(&vision_backend.id),
                    "baseUrl": vision_backend.config.base_url,
                    "model": vision_backend.config.model_name,
                    "visionSupported": vision_backend.config.vision_supported_for_active_model(),
                },
                "oracle": {
                    "configuredProviderId": routes.configured_oracle_provider_id,
                    "providerId": oracle_backend.id,
                    "providerKind": oracle_backend.config.provider,
                    "providerLabel": oracle_backend.config.display_name(&oracle_backend.id),
                    "baseUrl": oracle_backend.config.base_url,
                    "model": oracle_backend.config.model_name,
                    "enabled": routes.configured_oracle_provider_id.is_some(),
                }
            }
        },
        "limits": {
            "contextSize": backend.config.context_size_for_active_model(),
            "allowOutboundApi": config.backend.allow_outbound_api,
            "visionSupported": vision_backend.config.vision_supported_for_active_model(),
            "hardIsolation": restrict_web_chat && bubblewrap_available,
            "notes": [
                "The host uses per-session workspaces and optional repo worktrees, not VM-grade isolation.",
                if restrict_web_chat && bubblewrap_available {
                    "bubblewrap is available on this server, so web-originated workspace_exec runs are confined to the session artifact workspace."
                } else {
                    "bubblewrap is not available on this server, so workspace_exec falls back to a constrained process model rooted in the session workspace."
                },
                "The server is Linux-first. Windows clients can talk to it remotely, but sandboxing is defined on the Linux/WSL server side.",
                "Network/web tools depend on allowOutboundApi.",
                "Large chats are expected to compact automatically rather than forcing a new session."
            ]
        },
        "workspace": workspace,
        "storage": if is_local {
            json!({
                "sessionStoredLocally": true,
                "localLayout": {
                    "root": format!("~/.blazer/workspaces/{}/sessions/<session_id>/", workspace_id),
                    "conversation": "conversation.jsonl",
                    "assets": "assets/ (images and binary files, referenced by relative path)",
                    "memory": "memory/ (session-scoped memory notes)"
                },
                "workspaceMemoryDir": workspace_memory.display().to_string(),
                "notes": [
                    "Session transcript and assets are stored locally on the client machine.",
                    "The server provides LLM inference, MCP relay, and shared memory — not session file storage.",
                    "File operations target projectRoot directly; no session sandbox applies."
                ]
            })
        } else {
            json!({
                "workspaceRoot": workspace_root_dir(&storage_root).display().to_string(),
                "workspaceMemoryDir": workspace_memory.display().to_string(),
                "platformMemoryDir": platform_memory.display().to_string(),
                "globalMemoryDir": global_memory.display().to_string(),
                "sessionLayout": {
                    "conversation": "conversation.jsonl",
                    "attachments": "session-local uploaded input files",
                    "artifacts": "user-facing generated output files",
                    "scratch": "throwaway intermediate files and experiments",
                    "logs": "execution traces, conversion notes, and diagnostics",
                    "repo": "isolated git worktree for autonomous coding when available"
                },
                "notes": [
                    "Attachments are the input side of a session; artifacts are the output side.",
                    "Scratch is the safe place for intermediate conversion steps, extracted files, temporary scripts, and experiments.",
                    "Workspace memory is shared across sessions for the same workspace.",
                    "Platform memory is shared across the same surface on this server.",
                    "Global memory is shared across all server-backed surfaces.",
                    "For the web surface, treat this layout as the primary sandbox boundary."
                ]
            })
        },
        "git": git,
        "attachments": {
            "supported": {
                "text": true,
                "code": true,
                "markdown": true,
                "spreadsheet": true,
                "docx": true,
                "pdf": true,
                "image": vision_backend.config.vision_supported_for_active_model(),
                "audio": false,
                "video": false,
            },
            "parsers": {
                "text": "inline preview",
                "code": "inline preview",
                "markdown": "inline preview",
                "spreadsheet": "text preview for text-like inputs",
                "docx": "basic text extraction",
                "pdf": "text extraction via pdf-extract when parsing succeeds",
                "image": if vision_backend.config.vision_supported_for_active_model() { "can be sent to the configured vision-capable backend" } else { "stored only; no configured backend currently supports vision" },
                "audio": "not supported yet",
                "video": "not supported yet",
            },
            "notes": [
                "Uploaded files are listed in the workspace's available_attachments catalog; pull one into the active workspace with workspace_put_attachment, then read it from attachments/<name> (a relative path).",
                "When a message references uploaded attachments, the host injects attachment context automatically.",
                if vision_backend.config.vision_supported_for_active_model() {
                    "PDF workflow: (1) the extracted text layer is available inline — prefer it. (2) For figures, diagrams, charts or scanned/image-only pages, call render_pdf_pages(attachment_id, pages=\"6-10,13\") to rasterise those pages, then view each produced PNG with image_analysis. (3) If the PDF has no useful text layer and you only need the text, use ocr."
                } else {
                    "PDF workflow: the extracted text layer is available inline — prefer it. No vision route is configured, so figures/scans cannot be seen; for scanned/image-only PDFs use ocr to recover the text."
                }
            ]
        },
        "multimodal": {
            "imageInput": vision_backend.config.vision_supported_for_active_model(),
            "audioInput": false,
            "videoInput": false,
            "notes": [
                "Image understanding depends on the configured vision route supporting vision.",
                "Audio and video ingestion are not wired yet; files can still be stored in attachments for later host-side processing."
            ]
        },
        "artifacts": {
            "generationSupported": true,
            "publishSupported": true,
            "listSupported": true,
            "downloadSupported": true,
            "rest": {
                "list": "GET /api/artifacts/:session_id",
                "publish": "POST /api/artifacts/publish/:session_id",
                "download": "GET /api/artifacts/download/:session_id/:artifact_id"
            },
            "expectedUsage": [
                "Place final user-facing files here.",
                "Use scratch for temporary conversion steps, then promote only the final result to artifacts."
            ],
            "notes": [
                "Generate outputs inside the session artifacts directory when creating files for the user.",
                if bubblewrap_available {
                    "This host does not provide a VM or microVM yet, but the web surface is confined with bubblewrap to the session artifact workspace."
                } else {
                    "This host does not provide a VM or microVM yet; without bubblewrap, treat the session workspace as the preferred scratch area, not as hard isolation."
                }
            ]
        },
        "tools": {
            "discovery": {
                "preferred": "Call tool_search(query, include_schema=true) when you know the job but not the exact tool name or arguments.",
                "fallback": "Call /api/tools/schema or inspect tool metadata if a client surface exposes it.",
                "notes": [
                    "Tool descriptions are intentionally concise; inspect guidance/examples when the task is ambiguous.",
                    "Use host_capabilities first when the question is about the host, storage layout, or runtime limits instead of a single tool."
                ]
            },
            "available": tool_inventory
        },
        "tool_profiles": tool_profiles_json(is_local),
        "mcp": mcp_section(surface, mcp_config_path, mcp_servers, mcp_doc_path),
        "memory": {
            "indexOnly": true,
            "strategy": "Titles and paths are discoverable here; read the underlying file on demand instead of assuming its contents.",
            "dirs": {
                "workspace": workspace_memory.display().to_string(),
                "platform": platform_memory.display().to_string(),
                "global": global_memory.display().to_string(),
                "project_root": project_root.as_ref().map(|p| p.display().to_string()),
            },
            "defaultWriteScope": if session_project_scope.is_some() {
                "project"
            } else {
                match surface {
                ClientSurface::Web => "platform",
                ClientSurface::Tauri => "platform",
                ClientSurface::Tui | ClientSurface::FenixPad | ClientSurface::BlazerRemote => "project",
                ClientSurface::Unknown => "project",
                }
            },
            "availableWriteScopes": ["project", "platform", "global"],
            "files": memory_files,
            "notes": memory_notes
        },
        "policy": {
            "preferredScratchArea": "session artifacts directory",
            "hardIsolation": false,
            "notes": [
                "Do not claim sandbox or VM isolation unless the host_capabilities manifest says so.",
                "Prefer host_capabilities over assumptions whenever the task depends on uploads, artifacts, memory, multimodality, or server-only functions.",
                "Treat attachments as immutable inputs, artifacts as final outputs, and scratch as the place where you can freely experiment.",
                "On web-originated runs, prefer the artifact workspace over raw repo/filesystem operations."
            ]
        }
    });

    // When a blazer-runner workspace is wired in (web chat), advertise it: flip the
    // isolation mode and splice a `runner` block into `workspace` so the agent —
    // even a small model — knows it has a real, isolated, network-enabled sandbox
    // and exactly how to drive it via workspace_exec. The bearer token is NEVER
    // included here; blazer-core reads it from the environment.
    if let Some((base_url, workspace_id)) = runner {
        if let Some(runtime) = manifest.get_mut("runtime").and_then(|v| v.as_object_mut()) {
            runtime.insert("isolationMode".into(), json!("bubblewrap_runner_sidecar"));
            runtime.insert("bubblewrapAvailable".into(), json!(true));
        }
        if let Some(workspace) = manifest
            .get_mut("workspace")
            .and_then(|v| v.as_object_mut())
        {
            // The runner workspace is shared into the blazer container at the SAME
            // path (`/workspaces/<id>`), so the server's FILE tools (read/edit/list/
            // grep) operate on it DIRECTLY (path-confined) while shell exec
            // (bash/git/workspace_exec) routes into the jail. Point the absolute
            // paths at the shared-volume runner workspace.
            //
            // (Previously these were removed, forcing exec-only and leaving file
            // tools + attachments disconnected from the jail — the old
            // runner-attachments gap. The shared volume + these paths close it.)
            // `/workspaces` must match the runner's BLAZER_WORKSPACES_DIR and the
            // `blazer-workspaces:/workspaces` mount on the blazer service; both
            // sides read it through `runner::shared_workspaces_root()`.
            let ws_root = crate::runner::shared_workspaces_root()
                .join(workspace_id)
                .display()
                .to_string();
            workspace.insert("root".into(), json!(ws_root));
            workspace.insert("workspaceRoot".into(), json!(ws_root));
            workspace.insert("repoDir".into(), json!(format!("{ws_root}/repo")));
            workspace.insert(
                "attachmentsDir".into(),
                json!(format!("{ws_root}/attachments")),
            );
            workspace.insert("artifactsDir".into(), json!(format!("{ws_root}/artifacts")));
            workspace.insert("scratchDir".into(), json!(format!("{ws_root}/scratch")));
            workspace.insert("logsDir".into(), json!(format!("{ws_root}/logs")));
            workspace.insert(
                "attachmentsLayout".into(),
                json!("attachments/ (files you pull with workspace_put_attachment land here)"),
            );

            // Inject the attachments catalog so the model knows what files it can pull.
            if let Some(catalog) = available_attachments {
                workspace.insert("available_attachments".into(), catalog);
            }

            workspace.insert(
                "runner".into(),
                runner_block(
                    shell_tool(surface, workload),
                    base_url,
                    workspace_id,
                    session_project_scope.clone(),
                    runner_doc,
                    runner_consolidation,
                ),
            );
        }
    }

    manifest
}

/// The `runner` block of the manifest: how this runtime drives the jail.
///
/// Two shapes, one jail. The web chat's is `workspace_exec` — a wrapper with a
/// profile, a cwd and a record for a result, and the upload/publish loop of a
/// chat. A coder job's is `bash` and `git` in that same jail, working on the
/// clone it was given. Every string that names a tool is written here, from the
/// pair that decides the tool list, so no runtime is told about a shell it does
/// not have (lote 166: the coder read "run everything with workspace_exec" and
/// had been given `bash`).
fn runner_block(
    shell: ShellTool,
    base_url: &str,
    workspace_id: &str,
    owner_scope: Option<String>,
    runner_doc: Option<&str>,
    runner_consolidation: Option<&str>,
) -> Value {
    let mut block = json!({
        "baseUrl": base_url,
        "workspaceId": workspace_id,
        "ownerScope": owner_scope,
        "isolation": "Each command runs in a bubblewrap jail that sees ONLY this workspace's dirs (repo/scratch/artifacts/logs) — never the host. Network IS available (clone, pip, npm, cargo).",
        "layout": {
            "repo": "git clones go here (read-write)",
            "scratch": "your working dir and $HOME (read-write)",
            "artifacts": "write FINAL user-facing files here (PDFs, binaries, reports)",
            "logs": "command logs"
        },
        "profiles": runner_profiles_json(),
        "heavyToolsNote": "Heavy/specialised tools (LaTeX, KiCad/EDA, FreeCAD/OpenSCAD CAD) are not preinstalled; they are separate ephemeral recipes — mention them to the user rather than trying to apt-install inside the jail (the system is read-only there).",
        "consolidationHint": runner_consolidation,
    });
    let Some(fields) = block.as_object_mut() else {
        return block;
    };
    // Which tool drives the jail. Written down so every reader — the prompt
    // hint below and any place that words instructions — reads the same answer
    // instead of re-deriving it from the surface and the workload.
    fields.insert(
        "shell".into(),
        json!(match shell {
            ShellTool::Shell => "bash",
            ShellTool::Wrapper => "workspace_exec",
        }),
    );
    match shell {
        ShellTool::Wrapper => {
            fields.insert(
                "howToUse".into(),
                json!([
                    "Run everything with the workspace_exec tool. Paths are relative to the workspace root.",
                    "Clone a repo:   workspace_exec command=\"git clone --depth 1 <url> .\" cwd=\"repo\" profile=\"git_lab\"",
                    "Read a file:    workspace_exec command=\"cat repo/<name>/README.md\"",
                    "Search code:    workspace_exec command=\"rg -n <pattern> repo/<name>\"",
                    "List/tree:      workspace_exec command=\"ls repo\"  or  \"tree -L 2 repo/<name>\"",
                    "Make a PDF:     workspace_exec command=\"md2pdf in.md ../artifacts/out.pdf\" cwd=\"scratch\" profile=\"docs_lab\"",
                    "Show a result:  render visual/binary output to a PNG in artifacts/ (vis_pdf, matplotlib savefig) so vision can see it."
                ]),
            );
            fields.insert(
                "lifecycle".into(),
                json!("This workspace is EPHEMERAL — it is garbage-collected when idle. If it turns out reusable (configured repo, installed toolchain, useful state), propose keeping it to the user, then call workspace_persist(name?) — the approval prompt is their accept. When you persist, first bring WORKSPACE.md (the workspace's guide) up to date with workspace_guide so it reflects the kept state, and also save a short reusable recipe with skill_write(category='workspace') describing what it's for and its setup steps."),
            );
            fields.insert(
                "switching".into(),
                json!("This is the session's BASIC workspace, for simple stuff. For something more involved, switch with workspace_manage: action='list' shows the cooked templates and any promoted workspaces (with status: idle / in_use / executing); action='attach' template=<id> spins up a fresh cooked workspace and switches to it; action='attach' workspace_id=<id> joins an existing promoted one; action='reset' returns here. A switch takes effect immediately: your very next tool call already runs in the new workspace, and the switch result hands you that workspace's guide (WORKSPACE.md) and toolchain. Promote a workspace with workspace_persist so other sessions can see and attach it."),
            );
            fields.insert(
                "fileTools".into(),
                json!("read_file/write_file/edit_file/list_dir/grep/glob operate DIRECTLY on this workspace (it is volume-shared with the host at the same path) and are confined to its dirs. PREFER them over bash heredocs in workspace_exec for creating, patching and searching files — use workspace_exec for running programs (compilers, interpreters, converters). Uploaded attachments are read-only."),
            );
            // The workspace's own guide. `current` stays for host_capabilities
            // readers, but the model does not depend on calling that tool: the
            // first workspace_exec result carries the guide (see
            // blazer-core `tools::workspace_guide`).
            fields.insert("skill".into(), runner_skill_json(runner_doc));
        }
        ShellTool::Shell => {
            fields.insert(
                "howToUse".into(),
                json!([
                    "Run everything with the `bash` tool: `command` runs inside this workspace's bubblewrap jail (network available), and it starts in the repo this job cloned.",
                    "Look around:     bash command=\"git status\"   ·   bash command=\"ls\"   ·   bash command=\"git log --oneline -10\"",
                    "Search code:     bash command=\"rg -n <pattern>\"",
                    "Build and test:  bash command=\"cargo test\" (or npm test, go test, pytest …)",
                    "Commit and push: the `git` tool — subcommand=\"add\"/\"commit\"/\"push\" — which signs the commit for you.",
                    "Open the pull request: bash command=\"gh pr create --title … --body …\" (gh is authenticated inside the jail).",
                    "Show a result:   render visual/binary output to a PNG in artifacts/ (vis_pdf, matplotlib savefig) so vision can see it."
                ]),
            );
            fields.insert(
                "lifecycle".into(),
                json!("This workspace belongs to THIS job and is thrown away with it. There is nothing to persist: what survives is the branch pushed and the pull request opened."),
            );
            fields.insert(
                "fileTools".into(),
                json!("read_file/write_file/edit_file/list_dir/grep/glob operate DIRECTLY on the repo (it is volume-shared with the host at the same path) and are confined to this workspace's dirs. They are what you read and edit with; `bash` is for running things (builds, tests, git), not for cat or sed."),
            );
        }
    }
    block
}

/// The workspace templates the runner can cook, as the model sees them. `tools`
/// mirrors each profile's `toolchain` in blazer-runner `profiles.rs` (the runner
/// image ships them: deploy/Dockerfile.blazer-runner). 2026-10-22: `compile` did
/// not list cmake/ninja/pkg-config, so a model asked for a C/Rust build only
/// found out cmake was missing by trying it.
fn runner_profiles_json() -> Value {
    json!([
        {"id": "repo_analysis", "for": "clone & investigate code", "tools": "git, rg, fd, bat, tree, cloc, jq"},
        {"id": "docs", "for": "documents & PDF (no LaTeX)", "tools": "md2pdf, pandoc, typst, reportlab, vis_pdf", "exec_profile": "docs_lab"},
        {"id": "node", "for": "JS/TS", "tools": "bun, node, npm"},
        {"id": "python", "for": "Python + fast installs", "tools": "python3, uv, pip", "exec_profile": "python_lab"},
        {"id": "data", "for": "data & charts", "tools": "pandas, duckdb, matplotlib", "exec_profile": "python_lab"},
        {"id": "go", "for": "Go", "tools": "go, gofmt"},
        {"id": "compile", "for": "C/C++/Rust (ephemeral)", "tools": "gcc, g++, make, cmake, ninja, pkg-config, cargo, rustc"}
    ])
}

/// The `skill` block of the runner manifest: how the workspace's guide works.
fn runner_skill_json(runner_doc: Option<&str>) -> Value {
    json!({
        "file": "WORKSPACE.md",
        "summary": "This workspace carries a living guide that records what it's for, what's already here (cloned repos, installed toolchains, artifacts), known gotchas and a self-improvement log. It is the workspace's own how-to: not memory, not skills, not project docs.",
        "howToUse": [
            "You do not have to fetch it: the first workspace_exec result of a session opens with the current guide (and again after it changes), and a workspace switch hands over the new workspace's guide.",
            "workspace_guide action=read returns it again at any time.",
            "KEEP it current with workspace_guide action=edit (old_string/new_string, or append + section to add a dated line): when you install a tool, hit a gotcha or learn a faster path. It only ever touches the workspace you are in. On persist, make sure it reflects the kept state.",
            "A tool is missing? There is no apt/root: install it inside the workspace with uv/pip/cargo/npm/go or a static binary in scratch/bin, then note it with workspace_guide.",
        ],
        "current": runner_doc,
    })
}

pub fn build_host_capabilities_prompt_hint(manifest: &Value) -> String {
    let surface = manifest
        .get("runtime")
        .and_then(|value| value.get("surface"))
        .and_then(|value| value.as_str())
        .unwrap_or("unknown");
    let workload = manifest
        .get("runtime")
        .and_then(|value| value.get("workload"))
        .and_then(|value| value.as_str())
        .unwrap_or("chat");
    let is_local = matches!(surface, "tui" | "fenixpad" | "unknown");
    let is_web_chat = surface == "web" && workload == "chat";
    let workspace = manifest.get("workspace").unwrap_or(&Value::Null);
    let provider = manifest
        .get("backend")
        .and_then(|value| value.get("providerLabel"))
        .and_then(|value| value.as_str())
        .unwrap_or("server backend");
    let model = manifest
        .get("backend")
        .and_then(|value| value.get("model"))
        .and_then(|value| value.as_str())
        .unwrap_or("unspecified");
    let fim_model = manifest
        .get("backend")
        .and_then(|value| value.get("routes"))
        .and_then(|value| value.get("fim"))
        .and_then(|value| value.get("model"))
        .and_then(|value| value.as_str())
        .unwrap_or(model);
    let vision_model = manifest
        .get("backend")
        .and_then(|value| value.get("routes"))
        .and_then(|value| value.get("vision"))
        .and_then(|value| value.get("model"))
        .and_then(|value| value.as_str())
        .unwrap_or(fim_model);
    let mcp_servers = manifest
        .get("mcp")
        .and_then(|value| value.get("configuredServers"))
        .and_then(|value| value.as_array())
        .map(|servers| {
            servers
                .iter()
                .filter_map(|server| server.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mcp_hint = if mcp_servers.is_empty() {
        String::new()
    } else {
        format!(
            "\nConfigured MCP servers: {}. If you need MCP details or setup instructions, call host_capabilities(\"mcp\") before relying on them.",
            mcp_servers.join(", ")
        )
    };

    // The agent designer is not a local agent and has no workspace: it writes
    // one agent's draft with two tools. The paragraphs below describe artifacts,
    // a sandbox, an isolation mode and a project root — none of which the
    // designer has — so it gets a line that is true instead (P5).
    if surface == "web" && workload == "designer" {
        // The tool names come from the one list the turn is built with, so this
        // line cannot go on promising a set the designer does not have (P5).
        let tools = blazer_core::agent::designer::TOOLS
            .iter()
            .map(|tool| format!("`{}`", tool.name()))
            .collect::<Vec<_>>()
            .join(", ");
        return format!(
            "Agent backend: {} / {}.\nYou are the agent designer for this turn: your tools are {}. There is no workspace, no shell and no file access here.",
            provider, model, tools
        );
    }

    if is_local {
        let project_root = workspace
            .get("projectRoot")
            .and_then(|value| value.as_str())
            .unwrap_or("(project root not detected)");
        return format!(
            "Agent backend: {} / {}. FIM backend model: {}. Vision backend model: {}.\nWorking directory (projectRoot): {}. Use file and git tools directly against projectRoot.\nSession transcript stored locally by the client. Call host_capabilities(topic?) for details on tools, memory, git, mcp, backend.{}",
            provider, model, fim_model, vision_model, project_root, mcp_hint
        );
    }

    let artifacts_dir = workspace
        .get("artifactsDir")
        .and_then(|value| value.as_str())
        .unwrap_or("not yet assigned");
    let attachments_dir = workspace
        .get("attachmentsDir")
        .and_then(|value| value.as_str())
        .unwrap_or("not yet assigned");
    let _scratch_dir = workspace
        .get("scratchDir")
        .and_then(|value| value.as_str())
        .unwrap_or("not yet assigned");
    let _logs_dir = workspace
        .get("logsDir")
        .and_then(|value| value.as_str())
        .unwrap_or("not yet assigned");
    let repo_dir = workspace
        .get("repoDir")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty());
    let session_branch = manifest
        .get("git")
        .and_then(|value| value.get("sessionBranch"))
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty());
    let isolation_mode = manifest
        .get("runtime")
        .and_then(|value| value.get("isolationMode"))
        .and_then(|value| value.as_str())
        .unwrap_or("advisory_workspace");
    let bubblewrap_available = manifest
        .get("runtime")
        .and_then(|value| value.get("bubblewrapAvailable"))
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let git_hint = match (repo_dir, session_branch) {
        _ if is_web_chat => String::new(),
        (Some(repo_dir), Some(branch)) => format!(
            "\nAutonomous repo worktree: {} (branch {}). Prefer this root for edits, git, and experiments.",
            repo_dir, branch
        ),
        (Some(repo_dir), None) => format!(
            "\nAutonomous repo worktree: {}. Prefer this root for edits, git, and experiments.",
            repo_dir
        ),
        _ => String::new(),
    };

    let has_runner = workspace.get("runner").is_some();
    // The shell this workspace is driven with, as the manifest itself wrote it:
    // `workspace_exec` (the web chat's wrapper) or `bash` (a coder job's own
    // shell, lote 166). Reading it beats re-deriving it from surface+workload,
    // which is the one place that decision lives.
    let drives_a_bash_shell = workspace
        .get("runner")
        .and_then(|runner| runner.get("shell"))
        .and_then(|shell| shell.as_str())
        == Some("bash");
    let workspace_hint = if is_web_chat && has_runner {
        // Runner-backed: one tool (workspace_exec) drives an isolated, network-enabled
        // jail. Keep it concrete and step-by-step so even a small model follows it.
        "\nYou have an ISOLATED SANDBOX WORKSPACE (a bubblewrap jail with network). \
         Drive it with workspace_exec. Layout (paths relative to the workspace root): \
         repo/ (clone code here), scratch/ (working dir + $HOME), artifacts/ (put FINAL files for the user here), logs/.\n\
         The clone → investigate → produce loop:\n\
         1. Clone:   workspace_manage action=\"clone\" url=\"<url>\"  (GitHub goes through the account connected to Blazer, so private repos work; plain git clone has no credentials. Same call again = pull)\n\
         2. Look:    workspace_exec command=\"ls repo\"  then  \"tree -L 2 repo/<name>\"\n\
         3. Read:    workspace_exec command=\"cat repo/<name>/<file>\"   (read_file/list_dir do NOT see this workspace — only uploads)\n\
         4. Search:  workspace_exec command=\"rg -n <pattern> repo/<name>\"\n\
         5. Produce: write outputs into artifacts/ (e.g. typst/pandoc for PDFs, profile=\"docs_lab\").\n\
         Specialised toolchains via profile: docs (PDF), python/data, node, go, compile (C/C++/Rust). \
         When a result is visual/binary, render a PNG into artifacts/ so vision can see it. \
         Call host_capabilities(\"workspace\") for the full profile list and examples."
            .to_string()
    } else if is_web_chat {
        // Jail-relative layout only — the runner-backed workspace sees these as
        // relative dirs, NOT the server's host paths. Emitting absolute
        // /opt/blazer/data/... paths here was the source of the "phantom path"
        // failures (the model tried to cd into paths that don't exist in the jail).
        "\nWorkspace layout (paths are relative to the workspace root):\n  attachments/ (inputs you pulled with workspace_put_attachment)\n  scratch/ (working area; cwd persists between workspace_exec calls)\n  artifacts/ (final outputs for user download)\n  logs/ (execution traces)\nTo work on an uploaded file: first workspace_put_attachment(attachment_id), then read it from attachments/<name>. Use workspace_exec for shell commands. NEVER use absolute host paths like /opt/blazer/...; they do not exist inside the workspace.".to_string()
    } else if has_runner && drives_a_bash_shell {
        // The coder: a shell with no wrapper around it. The tool block teaches
        // the command; this line says which shell it is, where it starts and
        // that the jail — not a prompt — is what contains it. The last sentence
        // is there because the web surface's own text is the chat's: it talks
        // about publishing files to a panel a job does not have.
        let deliverable = " A job's deliverable is the branch and the pull request, not a file to publish: there is no artifact panel here.";
        match repo_dir {
            Some(repo_dir) => format!(
                "\nYour shell is `bash`, and `git` runs in the same place: every command executes INSIDE this workspace's bubblewrap jail (network available) and starts in the repo at {repo_dir}. The file tools read and edit that repo directly — they are what you edit with; `bash` is for running builds, tests and git. There is no wrapper tool to call: the command IS the call.{deliverable}"
            ),
            None => format!(
                "\nYour shell is `bash`, and `git` runs in the same place: every command executes INSIDE this workspace's bubblewrap jail (network available). The file tools read and edit this workspace directly — they are what you edit with; `bash` is for running builds, tests and git. There is no wrapper tool to call: the command IS the call.{deliverable}"
            ),
        }
    } else {
        String::new()
    };

    // This sits near the top of the system prompt, and everything after the
    // first difference is read again by a local model: with the chat's own
    // folders here, every new web chat cost ~18,000 tokens before its first
    // word (16-12). A chat has its layout in `workspace_hint`, relative and the
    // same for all; the exact paths are one `host_capabilities` call away.
    let folders = if is_web_chat {
        String::new()
    } else {
        format!(
            "\nPreferred generated-file area: {artifacts_dir}.\nUploaded inputs for this session live under: {attachments_dir}."
        )
    };

    format!(
        "This run is server-managed. If you need exact host details, call host_capabilities(topic?: str).\nAgent backend: {} / {}.\nFIM backend model: {}.\nVision backend model: {}.{}\nIsolation mode: {} (bubblewrap available: {}).\nUseful detail topics: tools, workspace, storage, attachments, artifacts, memory, git, mcp, policy, backend.\nDo not assume VM-grade isolation unless host_capabilities explicitly says so.{}{}{}",
        provider, model, fim_model, vision_model, folders, isolation_mode, bubblewrap_available, workspace_hint, git_hint, mcp_hint
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 29-11: asked in the web chat how to add Cloudflare's MCP, Inkling
    /// answered with `/mcp add http …` "in the TUI", because this section gave
    /// every surface the TUI's orders. The web has its own place (Ajustes →
    /// MCP) and the chat there cannot touch the server's config.
    /// One line per web turn naming each prompt part by a short hash and its
    /// length, so two turns of a session can be compared in the log. Needed
    /// for the 29-11 cache miss: the 2nd turn re-read all 16.7k tokens, which
    /// means something near the start of the prompt changed.
    /// 30-11 (DA1): the designer's manifest carried no `runtime`, so this hint
    /// treated it as a local agent and told it to "use file and git tools
    /// directly against projectRoot" — a project root that does not exist, plus
    /// artifacts, a sandbox and an isolation mode it has nothing to do with
    /// (P5). What it reads now is what it is: a web session that writes one
    /// agent's draft.
    #[test]
    fn the_designer_is_told_what_it_is_and_not_where_its_project_root_would_be() {
        let hint = build_host_capabilities_prompt_hint(&blazer_core::agent::designer::manifest());
        for not_its in ["project root not detected", "git tools", "bubblewrap"] {
            assert!(!hint.contains(not_its), "the designer reads {not_its}: {hint}");
        }
        // Every tool the turn is built with, by name, and no other: the hint and
        // the manifest come from the same list now (P5).
        for tool in blazer_core::agent::designer::TOOLS {
            assert!(hint.contains(tool.name()), "{tool:?} is missing: {hint}");
        }
        assert!(hint.contains("agent designer"), "{hint}");
    }

    /// DA2, task 3: every name in the one family table is a tool the web chat
    /// really offers. A family that outlives its tool is how `file_read` got
    /// into the form and blocked nothing (P10): the designer validates against
    /// this table, and the chat picks from `available_host_tools_json`.
    #[test]
    fn every_tool_family_is_offered_by_the_web_chat() {
        let offered = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true,
            true,
            false,
            false,
            &[],
            false,
        );
        let offered: Vec<String> = offered
            .iter()
            .filter_map(|entry| entry.get("id").and_then(|id| id.as_str()))
            .map(str::to_string)
            .collect();
        for family in blazer_common::tools::agent_tool_families() {
            for tool in family.tools {
                let name = tool.name();
                assert!(
                    offered.iter().any(|id| id == name),
                    "family `{}` offers `{name}`, which the web chat does not have",
                    family.key
                );
            }
        }
    }

    /// 16-12: every new web chat made the local model read ~18,000 tokens again,
    /// about 20 s before the first word. The hint sits near the top of the
    /// system prompt and carried this chat's own folders, so no two chats began
    /// alike and the model server could reuse nothing. The chat never needed
    /// them: the same hint tells it not to use host paths.
    #[test]
    fn two_web_chats_read_the_same_hint() {
        let hint_of = |session: &str| {
            build_host_capabilities_prompt_hint(&serde_json::json!({
                "runtime": { "surface": "web", "workload": "chat" },
                "workspace": {
                    "attachmentsDir": format!("/opt/blazer/data/assets/{session}"),
                    "artifactsDir": format!("/opt/blazer/data/sessions/{session}/artifacts"),
                }
            }))
        };
        let first = hint_of("chat-one");
        assert_eq!(first, hint_of("chat-two"));
        assert!(!first.contains("/opt/blazer/data/"), "{first}");
        assert!(first.contains("attachments/"), "the layout stays: {first}");
    }

    /// The control: a surface with no relative layout of its own still reads
    /// where its folders are.
    #[test]
    fn a_coding_run_still_reads_its_folders() {
        let hint = build_host_capabilities_prompt_hint(&serde_json::json!({
            "runtime": { "surface": "web", "workload": "coding" },
            "workspace": { "attachmentsDir": "/srv/in", "artifactsDir": "/srv/out" }
        }));
        assert!(hint.contains("/srv/in") && hint.contains("/srv/out"), "{hint}");
    }

    /// The control: without `runtime` the same hint is the local one. That is
    /// what the designer used to read, and why the manifest needed the key.
    #[test]
    fn a_manifest_without_a_runtime_is_still_read_as_a_local_agent() {
        let manifest = serde_json::json!({ "tools": { "available": [] } });
        let hint = build_host_capabilities_prompt_hint(&manifest);
        assert!(hint.contains("project root not detected"), "{hint}");
        assert!(hint.contains("git tools"), "{hint}");
    }

    #[test]
    fn the_prompt_fingerprint_changes_only_for_the_part_that_changed() {
        let a = prompt_fingerprint(&[("system", "base"), ("hint", "ws v1")]);
        let b = prompt_fingerprint(&[("system", "base"), ("hint", "ws v2")]);
        let (a_sys, b_sys) = (a.split(' ').next().unwrap(), b.split(' ').next().unwrap());
        assert_eq!(a_sys, b_sys, "the unchanged part keeps its print");
        assert_ne!(a, b);
        assert!(a.starts_with("system=") && a.contains(" hint=") && a.contains("/4"));
    }

    #[test]
    fn the_web_is_told_its_own_way_to_add_an_mcp_not_the_tuis() {
        let web = mcp_section(ClientSurface::Web, None, Vec::new(), None).to_string();
        assert!(!web.contains("/mcp add"), "web got TUI orders: {web}");
        assert!(web.contains("Ajustes"), "web lacks its settings path: {web}");

        let tui = mcp_section(ClientSurface::Tui, None, Vec::new(), None).to_string();
        assert!(tui.contains("/mcp add http"), "TUI lost its orders: {tui}");
    }

    /// 2026-11-29: generating an image or a video costs money, so it asks
    /// ALWAYS — every surface, every mode, `auto` and YOLO included — on a card
    /// where the person has the last word (prompt, model, effort, size, aspect,
    /// duration, and the price).
    ///
    /// Since 2026-11-29 (batch 4) the web chat HAS that card
    /// (`web/src/lib/components/chat/GenerationCard.svelte`, priced by
    /// `POST /api/generation/card`), so the web chat is offered both tools —
    /// and only the web chat: `Web/Coding`, `Web/Autonomous` and the TUI's
    /// server-mode turns have no card, so a paid generation there would wait
    /// for an approval nobody can give.
    ///
    /// And offering them is not what makes it ask: the decision is enforced in
    /// the core (`always_requires_approval`), which is checked BEFORE the
    /// permission mode, so `auto` and YOLO ask too. This test holds both
    /// halves together, because either one alone is a lie: the tools without
    /// the card is a server spending its own keys on a model's say-so, and the
    /// card without the tools is a promise the web cannot keep.
    #[test]
    fn the_web_chat_is_offered_generation_because_it_has_the_last_word_card() {
        let web_chat = tool_ids(ClientSurface::Web, PromptWorkload::Chat, true, true);
        for paid in ["generate_image", "generate_video"] {
            assert!(
                web_chat.iter().any(|id| id == paid),
                "{paid} is missing from the web chat: the card can price a generation nobody can ask for"
            );
            // The other half: without this the card is bypassed in auto/YOLO.
            let tool = blazer_common::ToolType::from_name(paid).expect("a real tool");
            assert!(
                blazer_core::agent::always_requires_approval(&tool),
                "{paid} must ask in EVERY mode, on every surface, card or no card"
            );
        }

        // Surfaces with no card are not offered it: the approval would never
        // arrive and the turn would hang until it gave up.
        for (surface, workload) in [
            (ClientSurface::Web, PromptWorkload::Coding),
            (ClientSurface::Web, PromptWorkload::Autonomous),
            (ClientSurface::Tui, PromptWorkload::Coding),
        ] {
            let ids = tool_ids(surface, workload, true, true);
            for paid in ["generate_image", "generate_video"] {
                assert!(
                    !ids.iter().any(|id| id == paid),
                    "{paid} reached {surface:?}/{workload:?}, which has no last-word card: generating would be approved by nobody"
                );
            }
        }
    }

    /// Lote 244, live 2026-12-17: the test above held the server's half of the
    /// promise while the core's half filtered the paid tools back out of the
    /// turn's allowlist, so every call to generate_image was dropped before
    /// the gate could raise the card (server log: «native tool call
    /// 'generate_image' not in prompt allowlist — dropped», and the turn ended
    /// with no card). The manifest this file writes must survive the core's
    /// own filter intact; this test walks the same path the turn does, from
    /// this file's list to the allowlist the agent runs with.
    #[test]
    fn the_web_chat_manifest_survives_the_cores_own_allowlist() {
        let available = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true,
            true,
            true,
            true,
            &[],
            false,
        );
        let manifest = serde_json::json!({
            "runtime": { "surface": "web", "workload": "chat" },
            "tools": { "available": available },
        });
        let prompt_tools = blazer_core::tools::system_prompt::prompt_tools_from_host_manifest(
            Some(&manifest.to_string()),
            blazer_core::tools::SessionTools::CLOSED,
        );
        for paid in ["generate_image", "generate_video"] {
            let tool = blazer_common::ToolType::from_name(paid).expect("a real tool");
            assert!(
                prompt_tools.contains(&tool),
                "{paid} is in the server's web-chat manifest but not in the turn's allowlist: every call to it is dropped before the card can ask"
            );
        }
    }

    /// Lote 246: the catalog search reaches the web chat like the generation
    /// tools it feeds, survives the core's own allowlist (the lote 244 bug),
    /// and asks nobody — it only reads. A headless coder job is offered it
    /// too, though never the paid generation tools.
    #[test]
    fn the_catalog_search_reaches_the_web_chat_and_the_coder_without_asking() {
        let tool = blazer_common::ToolType::FindGenerationModels;
        assert_eq!(tool.name(), "find_generation_models");
        assert!(
            !blazer_core::agent::always_requires_approval(&tool),
            "the search only reads catalogs: it must not ask"
        );

        // The web chat's manifest offers it, and the turn's allowlist keeps it.
        let web_chat = tool_ids(ClientSurface::Web, PromptWorkload::Chat, true, true);
        assert!(
            web_chat.iter().any(|id| id == "find_generation_models"),
            "the web chat lost the catalog search: {web_chat:?}"
        );
        let available = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true,
            true,
            true,
            true,
            &[],
            false,
        );
        let manifest = serde_json::json!({
            "runtime": { "surface": "web", "workload": "chat" },
            "tools": { "available": available },
        });
        let prompt_tools = blazer_core::tools::system_prompt::prompt_tools_from_host_manifest(
            Some(&manifest.to_string()),
            blazer_core::tools::SessionTools::CLOSED,
        );
        assert!(
            prompt_tools.contains(&tool),
            "find_generation_models is in the server's web-chat manifest but not in the turn's allowlist: every call to it would be dropped (the lote 244 bug)"
        );

        // A coder job (autonomous, no card, nobody to ask) is offered the
        // search but never the paid generation tools.
        let coder = tool_ids(ClientSurface::Web, PromptWorkload::Autonomous, true, true);
        assert!(
            coder.iter().any(|id| id == "find_generation_models"),
            "a headless coder job lost the catalog search: {coder:?}"
        );
        for paid in ["generate_image", "generate_video"] {
            assert!(
                !coder.iter().any(|id| id == paid),
                "{paid} reached a coder job, which has no card to ask with"
            );
        }
    }

    fn tool_ids(
        surface: ClientSurface,
        workload: PromptWorkload,
        has_oracle: bool,
        has_mcp: bool,
    ) -> Vec<String> {
        available_host_tools_json(
            surface,
            workload,
            true,
            true,
            has_mcp,
            has_oracle,
            &[],
            false,
        )
        .iter()
        .filter_map(|tool| tool["id"].as_str().map(str::to_string))
        .collect()
    }

    /// The web-chat tool list is an allowlist, and its whole job is to keep
    /// the tools that reach outside the sandbox — a shell, the host's git, a
    /// paid external model, anything that spawns more agents — away from a
    /// surface anyone can reach with a browser. Nothing else enforces it: add
    /// a tool to the wrong `vec!` and it is simply exposed.
    ///
    /// Stated as "these must be absent" rather than as the exact list, so
    /// adding a harmless tool does not fail the test while adding a dangerous
    /// one does.
    #[test]
    fn the_client_answer_beats_the_disk_lookup() {
        // The bug this closes: a temporary chat inside a project. It is kept
        // out of the session index on purpose, so the lookup finds nothing —
        // and the agent was handed generic workspace memory and reported the
        // project's own notes as "nothing saved".
        assert_eq!(
            resolve_project_scope(false, Some("power-amp-1-5kw"), || None),
            Some("power-amp-1-5kw".to_string())
        );
    }

    #[test]
    fn without_a_client_answer_the_disk_still_decides() {
        // Reconnects and replays arrive with no per-turn project; those sessions
        // are in the index and must keep resolving as they always did.
        assert_eq!(
            resolve_project_scope(false, None, || Some("zorro".to_string())),
            Some("zorro".to_string())
        );
        assert_eq!(resolve_project_scope(false, None, || None), None);
    }

    #[test]
    fn a_blank_slug_is_not_an_answer() {
        // An empty string means "global chat", not "a project named nothing",
        // and must not shadow a real binding on disk.
        assert_eq!(
            resolve_project_scope(false, Some("   "), || Some("zorro".to_string())),
            Some("zorro".to_string())
        );
    }

    #[test]
    fn a_local_client_never_gets_a_server_project() {
        // The TUI works in a real directory on the user's machine; handing it a
        // server-side project tree would point its memory somewhere that does
        // not exist for it.
        assert_eq!(
            resolve_project_scope(true, Some("power-amp-1-5kw"), || Some("zorro".into())),
            None
        );
    }

    #[test]
    fn web_chat_is_never_handed_a_tool_that_reaches_past_the_sandbox() {
        // Asked for with everything the server could possibly offer.
        let ids = tool_ids(ClientSurface::Web, PromptWorkload::Chat, true, true);

        for forbidden in [
            ToolType::Bash,
            ToolType::Git,
            ToolType::OracleCall,
            ToolType::SubAgent,
            ToolType::SubAgentInject,
            ToolType::SubAgentResume,
            ToolType::SwarmSpawn,
            ToolType::SwarmAdd,
            ToolType::SwarmClose,
            ToolType::SwitchMode,
            ToolType::MoveFile,
            ToolType::CopyFile,
        ] {
            assert!(
                !ids.iter().any(|id| id == forbidden.name()),
                "web chat was handed `{}`",
                forbidden.name()
            );
        }

        // And it still gets the tools it is supposed to work with, so the
        // guarantee cannot be met by handing it nothing.
        for expected in [
            ToolType::ReadFile,
            ToolType::WriteFile,
            ToolType::WorkspaceExec,
            ToolType::ArtifactPublish,
        ] {
            assert!(
                ids.iter().any(|id| id == expected.name()),
                "web chat lost `{}`",
                expected.name()
            );
        }
    }

    /// Every web-chat hint says an upload must be pulled with
    /// `workspace_put_attachment` before it can be opened. The list never had
    /// it, so a zip the person uploaded could not be unpacked at all
    /// (live session 2026-10-19).
    #[test]
    fn web_chat_has_the_tool_that_brings_uploads_into_the_workspace() {
        let ids = tool_ids(ClientSurface::Web, PromptWorkload::Chat, false, false);
        assert!(
            ids.iter()
                .any(|id| id == ToolType::WorkspacePutAttachment.name()),
            "web chat cannot pull its own uploads: {ids:?}"
        );
    }

    /// The guide tool exists only where a runner workspace does (web chat): a
    /// TUI has no WORKSPACE.md to read or edit.
    #[test]
    fn web_chat_has_workspace_guide_and_the_tui_does_not() {
        let web = tool_ids(ClientSurface::Web, PromptWorkload::Chat, false, false);
        assert!(web.iter().any(|id| id == "workspace_guide"), "{web:?}");
        let tui = tool_ids(ClientSurface::Tui, PromptWorkload::Chat, false, false);
        assert!(!tui.iter().any(|id| id == "workspace_guide"), "{tui:?}");
    }

    /// 2026-10-22: MiMo worked a whole C/Rust task in the `compile` workspace and
    /// only learned cmake was missing by trying it. The manifest must say what each
    /// profile has, matching the runner image.
    #[test]
    fn the_manifest_lists_cmake_ninja_pkg_config_under_compile() {
        let profiles = runner_profiles_json();
        let compile = profiles
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "compile")
            .expect("compile profile listed");
        let tools = compile["tools"].as_str().unwrap();
        for tool in [
            "gcc",
            "g++",
            "make",
            "cmake",
            "ninja",
            "pkg-config",
            "cargo",
            "rustc",
        ] {
            assert!(tools.contains(tool), "compile tools lack {tool}: {tools}");
        }
        // Every template the runner can cook is described.
        for id in ["repo_analysis", "docs", "node", "python", "data", "go"] {
            assert!(
                profiles.as_array().unwrap().iter().any(|p| p["id"] == id),
                "profile {id} missing"
            );
        }
    }

    #[test]
    fn the_skill_block_teaches_the_guide_flow_and_the_no_apt_rule() {
        let skill = runner_skill_json(Some("DOC"));
        assert_eq!(skill["current"], "DOC");
        let how = skill["howToUse"].to_string();
        for needle in [
            "first workspace_exec result",
            "workspace_guide",
            "no apt/root",
            "scratch/bin",
        ] {
            assert!(how.contains(needle), "howToUse lacks {needle:?}: {how}");
        }
        assert!(skill["summary"]
            .as_str()
            .unwrap()
            .contains("not memory, not skills, not project docs"));
    }

    /// The same restriction is keyed on BOTH surface and workload: a web
    /// client doing agent work is a different thing from web chat, and a TUI
    /// is not restricted at all. Getting either half wrong would silently
    /// widen or cripple the surface.
    #[test]
    fn the_restriction_is_web_chat_only() {
        let tui = tool_ids(ClientSurface::Tui, PromptWorkload::Chat, true, true);
        assert!(
            tui.iter().any(|id| id == ToolType::Bash.name()),
            "a local TUI keeps its shell"
        );
        assert!(
            tui.iter().any(|id| id == ToolType::OracleCall.name()),
            "and its oracle when one is configured"
        );
    }

    /// Lote 166: a coder job is the TUI's coding agent moved to the server, so
    /// it is offered the same tools under the same names — `bash`, `git`, the
    /// file tools a coding model is trained on — and not the web chat's
    /// `workspace_exec` wrapper, which is a different shape for the same runner
    /// jail. Behind `bash` the executor routes into that jail
    /// (`core::tools::shell_should_use_runner`), never to a shell on the host.
    #[test]
    fn a_coder_job_gets_the_tuis_shell_and_not_the_web_chats_wrapper() {
        let coder = tool_ids(ClientSurface::Web, PromptWorkload::Autonomous, true, true);
        for expected in [
            ToolType::Bash,
            ToolType::Git,
            ToolType::ReadFile,
            ToolType::WriteFile,
            ToolType::EditFile,
            ToolType::ListDir,
            ToolType::Grep,
            ToolType::Glob,
            ToolType::AskUser,
        ] {
            assert!(
                coder.iter().any(|id| id == expected.name()),
                "a coder job works like the TUI and lost `{}`: {coder:?}",
                expected.name()
            );
        }
        assert!(
            !coder.iter().any(|id| id == ToolType::WorkspaceExec.name()),
            "the wrapper is the web chat's; offering it is the turn the coder lost: {coder:?}"
        );

        // The web chat keeps its own: this is a coder decision, not a removal.
        let web = tool_ids(ClientSurface::Web, PromptWorkload::Chat, true, true);
        assert!(
            web.iter().any(|id| id == ToolType::WorkspaceExec.name()),
            "the web chat still drives the jail through workspace_exec"
        );
        assert!(!web.iter().any(|id| id == ToolType::Bash.name()));
    }

    /// Deep Research turns admit the plan tools (spec §B3) — the research
    /// plan IS a plan file, and its approval gate runs on plan_write/
    /// plan_edit. Regular web chat must NOT get them, and research must not
    /// get anything else the sandbox rule forbids.
    #[test]
    fn research_turns_admit_plan_tools_and_only_plan_tools() {
        let research_ids: Vec<String> = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true,
            true,
            true,
            true,
            &[],
            true,
        )
        .iter()
        .filter_map(|tool| tool["id"].as_str().map(str::to_string))
        .collect();

        for expected in [
            ToolType::PlanList,
            ToolType::PlanRead,
            ToolType::PlanWrite,
            ToolType::PlanEdit,
        ] {
            assert!(
                research_ids.iter().any(|id| id == expected.name()),
                "research turn lost `{}`",
                expected.name()
            );
        }

        // Still never: anything that reaches past the sandbox.
        for forbidden in [
            ToolType::Bash,
            ToolType::Git,
            ToolType::OracleCall,
            ToolType::SubAgent,
            ToolType::SwarmSpawn,
            ToolType::SwitchMode,
        ] {
            assert!(
                !research_ids.iter().any(|id| id == forbidden.name()),
                "research turn was handed `{}`",
                forbidden.name()
            );
        }

        // Regression: the SAME call without the research flag is a plain web
        // chat turn — no plan tools.
        let plain_ids: Vec<String> = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true,
            true,
            true,
            true,
            &[],
            false,
        )
        .iter()
        .filter_map(|tool| tool["id"].as_str().map(str::to_string))
        .collect();
        assert!(!plain_ids.iter().any(|id| id == ToolType::PlanWrite.name()));
        assert!(!plain_ids.iter().any(|id| id == ToolType::PlanEdit.name()));
    }

    /// The gate tool rides with the plan tools. The methodology prompt tells a
    /// research run to call `propose_plan` and wait for the verdict; a run that
    /// is not handed the tool stalls at a gate it cannot open. Plain web chat
    /// has no plan to propose, so it must not see it.
    #[test]
    fn research_turns_are_handed_the_plan_gate() {
        let ids = |research_turn: bool| -> Vec<String> {
            available_host_tools_json(
                ClientSurface::Web,
                PromptWorkload::Chat,
                true,
                true,
                true,
                true,
                &[],
                research_turn,
            )
            .iter()
            .filter_map(|tool| tool["id"].as_str().map(str::to_string))
            .collect()
        };

        let research_ids = ids(true);
        assert!(
            research_ids
                .iter()
                .any(|id| id == ToolType::ProposePlan.name()),
            "a research turn cannot open its own gate without `propose_plan`"
        );
        // ask_user stays: it is still the tool for a genuine clarification.
        assert!(research_ids.iter().any(|id| id == ToolType::AskUser.name()));

        assert!(
            !ids(false)
                .iter()
                .any(|id| id == ToolType::ProposePlan.name()),
            "plain web chat has no plan to propose"
        );
    }

    /// Capability gates are AND, not OR: a tool nobody configured stays out
    /// even on an unrestricted surface.
    #[test]
    fn an_unconfigured_capability_is_not_offered() {
        let without = tool_ids(ClientSurface::Tui, PromptWorkload::Chat, false, false);
        assert!(!without.iter().any(|id| id == ToolType::OracleCall.name()));
        assert!(!without.iter().any(|id| id == ToolType::McpCall.name()));
    }

    #[test]
    fn test_available_host_tools_json_filtering() {
        let blocked = vec!["web_fetch".to_string(), "bash".to_string()];
        let tools = available_host_tools_json(
            ClientSurface::Tui,
            PromptWorkload::Chat,
            true,  // allow_outbound_api
            true,  // vision_supported
            false, // has_mcp
            false, // has_oracle
            &blocked,
            false,
        );

        for tool in tools {
            let id = tool.get("id").unwrap().as_str().unwrap();
            assert_ne!(id, "web_fetch");
            assert_ne!(id, "bash");
        }
    }

    // Lote 135d: el par de la configuración. El chat de la web es la superficie
    // donde el servidor corre sus propias herramientas y donde hay una persona
    // para contestar la pregunta, así que es donde el desk del servidor existe —
    // y donde las dos tienen que estar en la lista, porque la lista es lo que
    // `execute_unprotected` consulta antes de ejecutar. El coder no las lleva (su
    // turno es `autonomous` y no tiene a quién preguntar).
    #[test]
    fn the_web_chat_carries_the_config_pair_and_the_coder_does_not() {
        let has = |tools: &[Value], id: &str| {
            tools
                .iter()
                .any(|t| t.get("id").and_then(|v| v.as_str()) == Some(id))
        };
        let web = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true,
            false,
            false,
            false,
            &[],
            false,
        );
        assert!(has(&web, "read_config"), "read_config is missing: {web:?}");
        assert!(has(&web, "set_config"), "set_config is missing: {web:?}");

        let coder = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Autonomous,
            true,
            false,
            false,
            false,
            &[],
            false,
        );
        assert!(
            !has(&coder, "set_config"),
            "a coder job has nobody to answer «¿lo cambio?», so it is not offered: {coder:?}"
        );
    }

    // Reported live 2026-07-01: a project-scoped web chat session had knowledge
    // correctly ingested (LanceDB populated) and the embeddings route fully
    // healthy, yet every knowledge_search call was rejected at execution time
    // with "Tool 'knowledge_search' is not exposed in this runtime" — because
    // ToolExecutor::execute() cross-checks each call against this manifest's
    // "available" tool list, and knowledge_search was never added to it (the
    // Fase 3 RAG work wired the executor + the prompt-hint text, but not this
    // allowlist). Web chat is the surface the bug was reported on; TUI/FenixPad
    // server-mode share the same code path, so both must carry the tool too.
    #[test]
    fn knowledge_search_is_available_for_web_chat() {
        let tools = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true,
            false,
            false,
            false,
            &[],
            false,
        );
        assert!(
            tools
                .iter()
                .any(|t| t.get("id").and_then(|v| v.as_str()) == Some("knowledge_search")),
            "knowledge_search missing from web chat host capabilities manifest"
        );
    }

    /// Does the schema ask for `key`? At the root, or inside one of the
    /// alternatives it keeps — the wire moves a root `anyOf` under `allOf`
    /// (`blazer_common::llm::wire_parameters`), so the requirement is one
    /// level down as often as it is at the top.
    fn schema_asks_for(schema: &Value, key: &str) -> bool {
        let at_root = schema
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|item| item.as_str() == Some(key)));
        at_root
            || ["allOf", "anyOf", "oneOf"].iter().any(|branch_key| {
                schema
                    .get(branch_key)
                    .and_then(Value::as_array)
                    .is_some_and(|branches| branches.iter().any(|b| schema_asks_for(b, key)))
            })
    }

    /// Lote 154 (07-12 02:18, production): in the web chat against a local
    /// llama-server, `web_fetch` and `web_search` were called over and over
    /// with `arguments: {}` — "Missing 'url' argument", "Missing 'query'
    /// argument" — while `workspace_exec` kept its arguments in the *same*
    /// session. The model was not confused; the grammar was. Both schemas
    /// asked for their argument through a root `anyOf` ("url or urls"), and
    /// llama.cpp turns a root alternative into a tool-call grammar that admits
    /// nothing else than the empty object. `youtube_search` had the same shape
    /// and the same fate.
    ///
    /// What this holds: the list the web chat offers, as it goes out on the
    /// wire, names its arguments and asks for them.
    #[test]
    fn the_web_chat_offers_web_fetch_and_web_search_with_their_arguments() {
        let offered: Vec<ToolType> = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true,
            true,
            false,
            false,
            &[],
            false,
        )
        .iter()
        .filter_map(|entry| entry.get("id").and_then(|id| id.as_str()))
        .filter_map(ToolType::from_name)
        .collect();
        let wire = |name: &str| {
            let tool = offered
                .iter()
                .find(|tool| tool.name() == name)
                .unwrap_or_else(|| panic!("{name} is not offered by the web chat"));
            blazer_common::llm::NativeToolDef::from_tool_type(tool).parameters
        };

        let fetch = wire("web_fetch");
        assert_eq!(fetch["properties"]["url"]["type"], "string");
        assert!(
            schema_asks_for(&fetch, "url"),
            "web_fetch arrives without asking for url: {fetch}"
        );
        let search = wire("web_search");
        assert_eq!(search["properties"]["query"]["type"], "string");
        assert!(
            schema_asks_for(&search, "query"),
            "web_search arrives without asking for query: {search}"
        );

        // The whole list, not just the two that were reported: every tool the
        // chat offers has to name its arguments, and none may ask for them
        // through the shape that a local grammar cannot express.
        for tool in &offered {
            let params = blazer_common::llm::NativeToolDef::from_tool_type(tool).parameters;
            for key in ["anyOf", "oneOf"] {
                assert!(
                    params.get(key).is_none(),
                    "{} goes out with a root {key}: {params}",
                    tool.name()
                );
            }
            assert!(
                params["properties"]
                    .as_object()
                    .is_some_and(|properties| !properties.is_empty()),
                "{} is offered with no properties at all: {params}",
                tool.name()
            );
        }
    }

    // Phase 4 vision: render_pdf_pages must be gated on a vision path. With no
    // vision route it is hidden (and the model falls back to `ocr`); with one it
    // is exposed. Mirrors the image_analysis gate.
    #[test]
    fn render_pdf_pages_gated_on_vision_route() {
        let has = |tools: &[Value], id: &str| {
            tools
                .iter()
                .any(|t| t.get("id").and_then(|v| v.as_str()) == Some(id))
        };

        // No vision route → render_pdf_pages hidden, ocr still there as fallback.
        let no_vision = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true,  // allow_outbound_api
            false, // vision_supported
            false, // has_mcp
            false, // has_oracle
            &[],
            false,
        );
        assert!(
            !has(&no_vision, "render_pdf_pages"),
            "render_pdf_pages must be hidden when no vision route is configured"
        );
        assert!(
            has(&no_vision, "ocr"),
            "ocr must remain available as the text fallback"
        );

        // Vision route present → render_pdf_pages is exposed.
        let with_vision = available_host_tools_json(
            ClientSurface::Web,
            PromptWorkload::Chat,
            true, // allow_outbound_api
            true, // vision_supported
            false,
            false,
            &[],
            false,
        );
        assert!(
            has(&with_vision, "render_pdf_pages"),
            "render_pdf_pages must be exposed when a vision route exists"
        );
    }

    #[test]
    fn knowledge_search_is_available_for_non_restricted_surfaces() {
        let tools = available_host_tools_json(
            ClientSurface::Tui,
            PromptWorkload::Autonomous,
            true,
            false,
            false,
            false,
            &[],
            false,
        );
        assert!(
            tools
                .iter()
                .any(|t| t.get("id").and_then(|v| v.as_str()) == Some("knowledge_search")),
            "knowledge_search missing from non-restricted host capabilities manifest"
        );
    }
}
