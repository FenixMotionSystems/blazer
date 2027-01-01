use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

// Re-export tool types from blazer-common (single source of truth)
pub use blazer_common::tools::{
    BashConfig, BashPermission, PermissionResult, SecurityRules, ToolType,
};

/// Whether anything in this process has wired a knowledge backend.
///
/// Advertising `knowledge_search` without one costs the model a whole turn: it
/// sees the tool, calls it, and is told the runtime has no RAG. The server
/// wires the backend **only when an embeddings provider is configured** (see
/// `main.rs`, `if let Some(engine) = rag_engine_for(..)`), so any deployment
/// without one was offering a tool that could never answer.
///
/// Process-global for the same reason computer-use is: availability is a
/// property of the runtime, not of one agent.
static KNOWLEDGE_AVAILABLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// True once a knowledge backend has been injected. Used by prompt assembly to
/// decide whether the knowledge tools are worth offering.
pub fn is_knowledge_search_available() -> bool {
    #[cfg(test)]
    if let Some(forced) = KNOWLEDGE_AVAILABLE_IN_THIS_TEST.with(|cell| cell.get()) {
        return forced;
    }
    KNOWLEDGE_AVAILABLE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Records that this runtime has a knowledge backend. Called by an agent that
/// carries one BEFORE it filters its tool list, so the first agent after a
/// restart offers the same tools as every later one (a changed list throws
/// away the whole prompt cache).
pub(crate) fn mark_knowledge_search_available() {
    KNOWLEDGE_AVAILABLE.store(true, std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    KNOWLEDGE_AVAILABLE_IN_THIS_TEST.with(|cell| {
        if cell.get().is_some() {
            cell.set(Some(true));
        }
    });
}

// Per test thread. The flag used to be forced process-wide, so a test that
// switched it off raced every other test reading it, and a test that needed
// it on only passed if some unrelated test had injected a backend first.
#[cfg(test)]
thread_local! {
    static KNOWLEDGE_AVAILABLE_IN_THIS_TEST: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// Force the flag for the calling test only, returning what it read before.
/// Production sets the real flag once, on injection, and never clears it.
#[cfg(test)]
pub(crate) fn set_knowledge_available_for_test(value: bool) -> bool {
    let previous = is_knowledge_search_available();
    KNOWLEDGE_AVAILABLE_IN_THIS_TEST.with(|cell| cell.set(Some(value)));
    previous
}

/// Server-side semantic knowledge retrieval (RAG). Implemented by blazer-server
/// over the RagEngine and injected into the ToolExecutor for a server-hosted core.
/// blazer-core never depends on the RAG implementation — this trait is the seam.
#[async_trait::async_trait]
pub trait KnowledgeSearch: Send + Sync {
    /// Returns a formatted result string for `query` within `project`.
    async fn search(&self, project: &str, query: &str, top_k: usize) -> anyhow::Result<String>;

    /// Returns the FULL text of the named knowledge document within `project`,
    /// or `Ok(None)` if no such document exists. `name` matches the manifest
    /// entry (with or without a `.md` extension). Default: not supported —
    /// runtimes without a document store (e.g. tests) fall through to `None`.
    async fn read_document(&self, _project: &str, _name: &str) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
}

/// What the designer's reading tools answer when nobody set a desk: the truth,
/// which is that this runtime has no catalogue to read.
const NOT_A_DESIGNER: &str =
    "This runtime has no tool catalogue: the agent designer's reading tools only \
     answer in the web server.";

/// The same answer, for callers outside this crate (the server's desk, when a
/// `test_agent` arrives at a runtime that cannot run one).
pub const NOT_A_DESIGNER_TEXT: &str = NOT_A_DESIGNER;

/// What the configuration designer's tools answer when nobody set a desk: the
/// truth, which is that this runtime has no `providers.json` to propose a change
/// to.
const NOT_A_CONFIG_DESIGNER: &str =
    "This runtime has no configuration folder: the configuration designer's tools only answer in \
     the web server.";

/// The desk the agent designer works at: its draft, and the catalogues it must
/// read to fill it with real names.
///
/// The two draft tools used to end at `{"ok":true}` and "it is above, in your
/// instructions": the browser filled the form and the server never saw the
/// draft (P7). The store is in `blazer-core::agent::draft`; what a value must
/// look like — a tool name that exists, a model the server serves, a document
/// the project has — is the server's, because only it can answer. Without one
/// of these the tools keep saying what a runtime with no project can say.
#[async_trait::async_trait]
pub trait DesignerDesk: Send + Sync {
    /// Apply one patch, save it, and answer with what the model reads: the
    /// draft as it now stands plus whatever needs correcting.
    async fn update(&self, args: &serde_json::Value) -> anyhow::Result<String>;

    /// The draft as it now stands, for a model that wants to re-read it.
    async fn read(&self) -> anyhow::Result<String>;

    /// The tools a saved agent may use, by family, with their real names.
    async fn tools(&self) -> anyhow::Result<String>;

    /// The models this server serves, so a recommendation resolves.
    async fn models(&self) -> anyhow::Result<String>;

    /// The project's knowledge documents, so the instructions can name one.
    async fn knowledge(&self) -> anyhow::Result<String>;

    /// The project's other agents, so two of them do not end up doing one job.
    async fn project_agents(&self) -> anyhow::Result<String>;

    /// Run the draft agent with one message and answer with what it did: its
    /// answer, the tools it used and what the trial cost. Only the server can
    /// do this — it needs a model, a tool catalogue and the project — so a
    /// runtime without a desk says exactly that (DA3, task 1).
    async fn test_agent(&self, _message: &str) -> anyhow::Result<String> {
        Ok(NOT_A_DESIGNER.to_string())
    }

    /// The hand edits the person made since the last turn, as one line, and
    /// forgets them: the designer hears about an edit once, at the end of the
    /// message it is answering (DA2, task 5).
    async fn take_manual_note(&self) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
}

// Re-export execution types from blazer-common protocol (also single source)
pub use blazer_common::protocol::{ToolExecution, ToolExecutionResult, ToolMetadata, ToolStatus};

pub use search::McpToolEntry;

pub mod artifact;
pub mod ask_user;
/// Tool implementations
pub mod bash;
pub mod supershell;
pub use supershell::{
    clean_notice_line, global_shell_registry, SuperShellEvent, SuperShellState,
};
pub mod bash_classifier;
pub mod browser;
/// What a server-side tool saved, carried to the machine that asked.
pub mod carried_files;
pub mod computer_use;
/// The desk `read_config` reads, and the answer it prints (lote 135b).
pub mod config;

/// Env vars are process-wide, so every test that sets them (FAL_KEY, the
/// BLAZER_* base overrides…) takes turns on THIS lock — one per module would
/// let two tests mutate the same variable under each other (lote 246: the
/// find_models tests and the generate tests collided on BLAZER_FAL_PRICING_URL).
#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub mod control_tokens;
pub mod env_request;
pub mod file;
pub mod find_models;
pub mod generate;
pub(crate) mod git_backup;
pub mod guardrails;
pub mod image;
pub mod jail;
pub mod jail_exit;
pub(crate) mod local_capabilities;
pub(crate) mod mcp_job;
pub mod memory;
pub mod notebook;
pub mod parser;
pub mod propose_plan;
pub mod process_tree;
pub mod result_cap;
pub mod rewind;
#[cfg(any(feature = "browser", feature = "computer-use"))]
pub mod screenshot_util;
/// Code mode (`run_script`): the script engine, and the calls it makes.
pub mod script;
pub mod search;
// Public because the configuration designer's turn filters what the person
// typed before it is composed (`secrets::redact_key_shapes`), and that filter
// belongs next to the one that masks the secrets Blazer already knows.
pub mod secrets;
pub mod skills;
pub mod skills_audit;
pub mod system_prompt;
pub mod task_registry;
pub mod web;
pub mod workspace;
pub mod workspace_guide;
#[cfg(feature = "extras")]
use blazer_extras::{contacts, figma, github, mail, storage, youtube};

pub use ask_user::*;
pub use bash::*;
pub use bash_classifier::{
    classify_bash_command, classify_bash_command_in, classify_git_call, decision_for,
    decision_without_a_reviewer, risk_reason, risk_warning, risk_warning_for, Decision,
    RiskContext, RiskLevel, RiskReason,
};
pub use file::*;
pub use image::*;
pub use parser::*;
pub use propose_plan::*;
pub use rewind::*;
pub use search::*;
pub use system_prompt::*;
pub use task_registry::*;
pub use web::*;

/// The internal server-to-server token, if the server exported it into our env.
/// Server-side tools that call back into `/api/tools/execute` (which is behind
/// the auth middleware) attach this so the self-call passes without a user token.
pub fn internal_server_token() -> Option<String> {
    std::env::var("BLAZER_INTERNAL_TOKEN")
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// True when the host capabilities manifest carries a runner-backed workspace.
/// When this is true, shell-type tools (bash, git) MUST execute inside the
/// runner's bubblewrap jail over HTTP rather than on the host — they must never
/// reach the local host execution path. The dispatch itself calls
/// `workspace::parse_runner` directly so it can use the `RunnerRef`; this boolean
/// seam exists for tests and external callers that only need the decision.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn shell_should_use_runner(manifest: Option<&str>) -> bool {
    crate::tools::workspace::parse_runner(manifest).is_some()
}

/// Single-quote shell-escape a string so it is one safe argument when the
/// runner executes a reconstructed command string through a shell in its jail.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A host manifest with `tools.available` cut to the tools this agent was
/// actually given. Everything else in the manifest is left as it was; a
/// manifest that does not parse, or carries no list, goes back untouched.
fn intersect_manifest_tools(manifest: &str, offered: &[ToolType]) -> String {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(manifest) else {
        return manifest.to_string();
    };
    let names: std::collections::HashSet<&str> = offered.iter().map(|tool| tool.name()).collect();
    let Some(available) = value
        .get_mut("tools")
        .and_then(|tools| tools.get_mut("available"))
        .and_then(|available| available.as_array_mut())
    else {
        return manifest.to_string();
    };
    available.retain(|entry| {
        entry
            .get("id")
            .and_then(|id| id.as_str())
            .is_some_and(|id| names.contains(id))
    });
    serde_json::to_string(&value).unwrap_or_else(|_| manifest.to_string())
}

// =============================================================================
// Tool Executor — Routes tool calls to implementations
// =============================================================================

/// The browser window one conversation drives, shared by every agent built for
/// it: a browsing task usually outlives a single message, and a browser that
/// died with the turn took its tabs and its logins with it (decision of 11-12,
/// question 24.4). A surface holds one of these per conversation and hands the
/// same one to each message's agent; the agent's own `Drop` never kills it.
#[cfg(feature = "browser")]
pub type BrowserSlot = std::sync::Arc<tokio::sync::Mutex<browser::session::BrowserSlotState>>;
#[cfg(not(feature = "browser"))]
pub type BrowserSlot = std::sync::Arc<tokio::sync::Mutex<Option<()>>>;

/// The window of a background task log that `read_task_output` returns.
///
/// ANSI escapes are stripped first: the child wrote them for a terminal, not
/// for the model's context, and they arrive as literal tokens. With `query`,
/// return the matching lines plus `context_lines` around each match, so a
/// filter on `-->` keeps the warning under the location instead of losing it;
/// without it, page from `offset` as before.
fn task_output_window(
    content: &str,
    offset: usize,
    query: Option<&str>,
    context_lines: usize,
) -> String {
    let cleaned = supershell::strip_ansi(content);
    let lines: Vec<&str> = cleaned.lines().collect();
    let query = query.map(str::trim).filter(|query| !query.is_empty());
    let Some(query) = query else {
        return lines[offset.min(lines.len())..].join("\n");
    };

    let mut keep = vec![false; lines.len()];
    for (i, line) in lines.iter().enumerate() {
        if line.contains(query) {
            let start = i.saturating_sub(context_lines);
            let end = (i + context_lines).min(lines.len().saturating_sub(1));
            for slot in &mut keep[start..=end] {
                *slot = true;
            }
        }
    }
    let out: Vec<&str> = lines
        .iter()
        .zip(keep)
        .filter_map(|(line, keep)| keep.then_some(*line))
        .collect();
    if out.is_empty() {
        return format!("(no lines matched {query:?})");
    }
    out.join("\n")
}

/// The doors a session opens by hand: the browser, computer use (desktop
/// automation) and code mode (`run_script`).
///
/// They are the AGENT's, not the program's (lote 110): two sessions in one
/// process can differ, a new session is born with them all closed, and nothing
/// is written down — the next process starts the same way. `/tools browser`,
/// `/tools computer-use` and `/tools script` are the only door that opens
/// them, and the value travels to the prompt with the tool list this switch
/// decides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionTools {
    pub browser: bool,
    pub computer_use: bool,
    /// Code mode: a script that calls the tools. Off by default because a
    /// model writes a script well or badly, and the design asks for it to be
    /// switched on per model once somebody has measured that.
    pub run_script: bool,
}

impl SessionTools {
    /// Everything closed: what a session starts with.
    pub const CLOSED: Self = Self {
        browser: false,
        computer_use: false,
        run_script: false,
    };
}

/// Manages tool execution lifecycle
pub struct ToolExecutor {
    host_capabilities_manifest: Option<String>,
    /// The manifest after a `workspace_manage` switch, when the session moved to
    /// another runner workspace DURING this turn. The manifest above is baked at
    /// agent build time with the workspace the turn started in; `execute` reads
    /// this one in preference so the next tool call already lands in the new
    /// workspace. Dies with the agent: the next turn rebuilds both from the
    /// server's binding, which the switch has already updated.
    switched_manifest: std::sync::Mutex<Option<String>>,
    /// The folder this agent's tools belong to. The host (`blazer run`,
    /// `blazer mcp`) keeps several agents in ONE process, each in its own
    /// folder, and hands out no host manifest: without this, a relative path
    /// and a command without `cwd` resolved against the folder the process was
    /// started in, so one agent edited and compiled in another's worktree.
    workspace_dir: std::sync::Mutex<Option<PathBuf>>,
    /// Whether this agent's `git` commits carry the Blazer co-author line.
    /// `None` (the TUI) leaves it to `BLAZER_COAUTHOR`; the host decides per
    /// agent, because one process runs several (encargo 44, point 8).
    coauthor: std::sync::Mutex<Option<bool>>,
    /// The tools this agent was actually given. Only used when there is no
    /// server manifest (TUI, embedded): `host_capabilities` and `tool_search`
    /// then describe THIS list instead of saying nothing / everything.
    offered_tools: Option<Vec<ToolType>>,
    /// Whose spend a paid tool (image, video) belongs to in the ledger:
    /// `(session, is a sub-agent, the conversation it was launched from)`.
    ledger_context: std::sync::Mutex<Option<(String, bool, Option<String>)>>,
    /// The account paying for this session's calls. Stamped on every ledger
    /// line this executor's tools file, exactly as the agent loop does.
    ledger_user: std::sync::Mutex<Option<String>>,
    /// Which zone of the book this run's spend belongs to, when the caller is
    /// not the person at the TUI: the host (`blazer mcp`, `blazer agents`)
    /// knows which surface launched it — `mcp`, `cli`, `deck`… — and without
    /// this every one of its agents filed as `tui` (9534 entries in November,
    /// all «tui»). `None` keeps the old answer: the manifest's surface, else
    /// `tui`.
    ledger_surface: std::sync::Mutex<Option<String>>,
    image_analysis_runtime: Option<image::ImageAnalysisRuntime>,
    /// Gates the read-only Claude Code fallback inside skill_read
    /// (`~/.claude/skills/<name>`). Default true; the agent builder sets it
    /// from `AgentConfig::claude_code_skills_enabled`.
    claude_code_skills: bool,
    /// Gates the built-in `customize-blazer` skill fallback inside
    /// skill_read. Default false (TUI-level skill); the agent builder sets it
    /// from `AgentConfig::builtin_customize_skill`.
    builtin_customize_skill: bool,
    pub injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    /// Where an out-of-band notice for the *person* goes. Separate from
    /// `injection_tx`, which speaks to the model: these are things the user
    /// should see and the model should not be handed.
    notice_tx: std::sync::Mutex<Option<tokio::sync::mpsc::Sender<crate::protocol::AgentMessage>>>,
    #[allow(dead_code)]
    persistent_shell: Mutex<Option<PersistentShell>>,
    search_keys: std::sync::Mutex<web::SearchKeys>,
    server_tool_base_url: std::sync::Mutex<Option<String>>,
    /// The account credential this caller uses to talk to blazer-server (the
    /// same one the relay and session sync use). Server-side tools forward it
    /// so a TUI on another machine does not need the server's internal token.
    /// Never logged, never formatted into an error: only sent as a bearer.
    server_auth_token: std::sync::Mutex<Option<String>>,
    /// Zone A `web_fetch` spill mode (`[tools.web] fetch_mode`). Context = legacy.
    web_fetch_mode: std::sync::Mutex<web::WebFetchMode>,
    /// Where spilled pages land; None → direct-mode `~/.blazer/tmp/web_fetch/`.
    web_fetch_dir: std::sync::Mutex<Option<std::path::PathBuf>>,
    /// Zone A filter pass for web_search: config from `[tools.web]` plus the
    /// `web_filter` workload hook (set by the host). None → legacy behavior.
    web_search_filter: std::sync::Mutex<
        Option<(
            web::WebSearchFilterConfig,
            Option<std::sync::Arc<dyn web::WebSearchFilterCall>>,
        )>,
    >,
    knowledge_search: std::sync::Mutex<Option<Arc<dyn KnowledgeSearch>>>,
    /// The agent draft the designer fills, when this runtime is the server
    /// that owns it. `None` in the TUI and in tests: those have no project,
    /// no catalogue of tools and no models to check a name against.
    designer_desk: std::sync::Mutex<Option<Arc<dyn DesignerDesk>>>,
    /// Lote 75 — the models a worker may be named on, each with its origin.
    /// The surface fills it (it is the only one that knows the server's
    /// catalogue and this machine's at once); `list_models` answers from it.
    model_choices: std::sync::Mutex<Vec<blazer_common::model_search::ModelChoice>>,
    /// The configuration designer's workbench: the two files it may propose a
    /// change to, and the secret the person typed in the panel. `None` outside
    /// a `config_designer` turn in the server.
    config_desk: std::sync::Mutex<Option<Arc<crate::agent::config_designer::Desk>>>,
    /// Where `read_config` reads Blazer's own settings (lote 135b). The registry
    /// is in `blazer-common`; the file whose bytes it reports is the surface's,
    /// so the surface fills this in. `None` is a runtime with no configuration
    /// folder (a test, a bare host) and the tool says exactly that.
    config_keys_desk: std::sync::Mutex<Option<Arc<dyn config::ConfigDesk>>>,
    project_slug: std::sync::Mutex<Option<String>>,
    /// A trial run of a draft agent (`test_agent`, the «Probar» tab). The agent
    /// is real — its prompt, its model, its tools — but a call that would leave
    /// Blazer is answered instead of made, so trying an agent never sends a mail
    /// or pays for a video (answer 3 of the design's §5).
    probe_mode: std::sync::atomic::AtomicBool,
    mcp_tools: Vec<McpToolEntry>,
    /// Where the current list of MCP tools comes from, when it can change.
    mcp_live: Option<Arc<dyn crate::agent::McpToolExecutor>>,
    /// Whether THIS agent may drive the browser and the desktop. Read in the
    /// dispatch below and in the prompt's tool list; set by the surface that
    /// owns the session (the TUI), and inherited by a child at birth.
    session_tools: std::sync::Mutex<SessionTools>,
    pub browser_session: BrowserSlot,
    /// The browser the person picked in the selector, when a surface with a
    /// selector (the TUI, the web's settings) has remembered one. Read by
    /// the browser tools at open time; `None` means "nobody has chosen",
    /// which falls back to the env var and then to the only installed
    /// browser. The agent cannot set it: a tool argument is not the
    /// person's choice.
    browser_preference: std::sync::Mutex<Option<String>>,
    /// The permission mode of the turn that is running. Only the YOLO jail
    /// reads it (P5): `bash` and `supershell_spawn` are wrapped in bubblewrap
    /// when the mode is `yolo` on Linux, and run as outside everywhere else.
    /// The agent loop stamps it before each call, because the person can change
    /// modes mid-session.
    permission_mode: std::sync::Mutex<crate::PermissionMode>,
    /// The home the jail mounts read-only. `None` is the person's own (`$HOME`);
    /// tests point it at a fixture so nothing they run can touch the real one.
    jail_home: std::sync::Mutex<Option<PathBuf>>,
    /// The environment the jail lets through, beside the variables every jail
    /// has: the person's own list plus the ones the agent asked for and was
    /// given (decision of 13-12, tanda A5). Set at every turn by the surface,
    /// added to while the turn runs; the values are read where the jail is
    /// built, so a value never sits in a card or a record.
    jail_pass_env: std::sync::Mutex<Vec<String>>,
    /// The places the person opened to the jail, read-write, beyond the
    /// workspace and the toolchain caches (lote 226): a shared lock such as
    /// `cargo-safe`'s lives outside the project, and inside the cage it was
    /// read-only, so every build stopped at `flock`. The list is the one the
    /// surface read from its config and already validated; the jail mounts
    /// what still exists.
    jail_writable_paths: std::sync::Mutex<Vec<PathBuf>>,
    /// The pass of the one command a person just let out of the `auto` jail
    /// (`jail_exit`). Spent by the next `bash`, whichever it is.
    jail_exit: std::sync::Mutex<Option<String>>,
}

#[derive(Clone, Debug)]
struct HostPathPolicy {
    surface: Option<String>,
    workspace_root: Option<PathBuf>,
    repo_dir: Option<PathBuf>,
    attachments_dir: Option<PathBuf>,
    artifacts_dir: Option<PathBuf>,
    scratch_dir: Option<PathBuf>,
    logs_dir: Option<PathBuf>,
    /// Session id advertised by the host manifest — echoed back to the server
    /// on remote tool calls so server-side handlers can resolve session-scoped
    /// paths (web_cache, research run dirs).
    session_id: Option<String>,
    /// Deep Research run id (manifest `workspace.researchRun`).
    research_run: Option<String>,
    /// Deep Research run dir (manifest `workspace.researchDir`) — file tools
    /// are confined to it (read-only) during research turns.
    research_dir: Option<PathBuf>,
}

impl HostPathPolicy {
    fn from_manifest(manifest: Option<&str>) -> Option<Self> {
        let manifest = manifest?;
        let value = serde_json::from_str::<serde_json::Value>(manifest).ok()?;
        let workspace = value.get("workspace")?;
        let runtime = value.get("runtime");
        Some(Self {
            surface: runtime
                .and_then(|value| value.get("surface"))
                .and_then(|value| value.as_str())
                .map(str::to_string),
            workspace_root: workspace
                .get("root")
                .and_then(|value| value.as_str())
                .map(PathBuf::from)
                .filter(|path| !path.as_os_str().is_empty()),
            // The cloned repo (runner-backed coder). File tools must be allowed to
            // read AND edit it directly via the shared volume — otherwise the agent
            // can only reach scratch/artifacts/… and flails trying to copy the repo.
            repo_dir: workspace
                .get("repoDir")
                .and_then(|value| value.as_str())
                .map(PathBuf::from)
                .filter(|path| !path.as_os_str().is_empty()),
            attachments_dir: workspace
                .get("attachmentsDir")
                .and_then(|value| value.as_str())
                .map(PathBuf::from)
                .filter(|path| !path.as_os_str().is_empty()),
            artifacts_dir: workspace
                .get("artifactsDir")
                .and_then(|value| value.as_str())
                .map(PathBuf::from)
                .filter(|path| !path.as_os_str().is_empty()),
            scratch_dir: workspace
                .get("scratchDir")
                .and_then(|value| value.as_str())
                .map(PathBuf::from)
                .filter(|path| !path.as_os_str().is_empty()),
            logs_dir: workspace
                .get("logsDir")
                .and_then(|value| value.as_str())
                .map(PathBuf::from)
                .filter(|path| !path.as_os_str().is_empty()),
            session_id: workspace
                .get("sessionId")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .filter(|value| !value.is_empty()),
            research_run: workspace
                .get("researchRun")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .filter(|value| !value.is_empty()),
            research_dir: workspace
                .get("researchDir")
                .and_then(|value| value.as_str())
                .map(PathBuf::from)
                .filter(|path| !path.as_os_str().is_empty()),
        })
    }

    fn is_web_surface(&self) -> bool {
        self.surface.as_deref() == Some("web")
    }

    /// Whether a `workspace_exec` on this host is contained by the server's
    /// runner. The web surface is the one the runner serves — bubblewrap when
    /// the server has it, a constrained process rooted in the session workspace
    /// when it does not — and it approves its commands on purpose. Every other
    /// surface would run the command with the process's own permissions, so it
    /// has to be graded (lote 114, §5.3).
    fn commands_run_in_the_jail(&self) -> bool {
        self.is_web_surface()
    }

    fn read_roots(&self) -> Vec<PathBuf> {
        [
            self.repo_dir.clone(),
            self.attachments_dir.clone(),
            self.artifacts_dir.clone(),
            self.scratch_dir.clone(),
            self.logs_dir.clone(),
            self.research_dir.clone(),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn write_roots(&self) -> Vec<PathBuf> {
        [
            self.repo_dir.clone(),
            self.artifacts_dir.clone(),
            self.scratch_dir.clone(),
            self.logs_dir.clone(),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

fn normalize_path(path: &Path) -> anyhow::Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(anyhow::anyhow!(
                        "Path traversal detected: {} would escape the root",
                        path.display()
                    ));
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

/// Resolve symlinks as far as the path exists on disk, then re-append any tail
/// that doesn't exist yet. Unlike [`normalize_path`] (purely lexical), this
/// defeats a symlink planted INSIDE the workspace that points outside it: the
/// existing symlink component is resolved to its real target before the
/// containment check. For a path whose final components don't exist yet (writing
/// a new file), the deepest existing ancestor is canonicalized and the tail
/// re-joined. On any failure it falls back to the lexical path so the caller's
/// containment check never *loosens*.
fn resolve_symlinks_best_effort(path: &Path) -> PathBuf {
    let mut ancestor = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&ancestor) {
            let mut result = real;
            for comp in tail.iter().rev() {
                result.push(comp);
            }
            return result;
        }
        match ancestor.file_name().map(|n| n.to_os_string()) {
            Some(name) => {
                if !ancestor.pop() {
                    return path.to_path_buf();
                }
                tail.push(name);
            }
            None => return path.to_path_buf(),
        }
    }
}

fn resolve_policy_path(raw: &str, policy: &HostPathPolicy) -> anyhow::Result<PathBuf> {
    let raw_path = PathBuf::from(raw);
    let path = if raw_path.is_absolute() {
        raw_path
    } else {
        policy
            .workspace_root
            .as_ref()
            .map(|root| root.join(raw_path))
            .ok_or_else(|| anyhow::anyhow!("Missing workspace root for server artifact policy"))?
    };
    normalize_path(&path)
}

/// The two gates [`ensure_policy_path`] puts in front of a model's path:
/// lexical containment, and the same question asked of the symlink-resolved
/// path. Shared with the generation output rule, which moves a file that
/// fails them instead of refusing the call.
fn within_roots(path: &Path, allowed_roots: &[PathBuf]) -> bool {
    let Ok(normalized_path) = normalize_path(path) else {
        return false;
    };
    // Gate 1 (lexical): rejects absolute-outside and `..` traversal.
    let lexically_contained = allowed_roots.iter().any(|root| match normalize_path(root) {
        Ok(normalized_root) => {
            normalized_path.starts_with(&normalized_root) || normalized_root == normalized_path
        }
        Err(_) => false,
    });
    if !lexically_contained {
        return false;
    }
    // Gate 2 (symlink-safe): `normalize_path` is purely lexical, so a symlink
    // planted inside the workspace (e.g. via workspace_exec) pointing outside it
    // passes gate 1 and is then followed by the OS at open time — reading/writing
    // host files beyond the jail. Resolve symlinks in the existing portion and
    // confirm the REAL target is still within a root. Roots are canonicalized too
    // so a workspace mounted under a symlinked prefix compares consistently.
    let real_path = resolve_symlinks_best_effort(path);
    allowed_roots.iter().any(|root| {
        let real_root = std::fs::canonicalize(root)
            .unwrap_or_else(|_| normalize_path(root).unwrap_or_else(|_| root.clone()));
        real_path.starts_with(&real_root) || real_root == real_path
    })
}

fn ensure_policy_path(
    raw: &str,
    allowed_roots: &[PathBuf],
    policy: &HostPathPolicy,
) -> anyhow::Result<PathBuf> {
    let path = resolve_policy_path(raw, policy)?;
    if within_roots(&path, allowed_roots) {
        return Ok(path);
    }
    let dirs_list = allowed_roots
        .iter()
        .map(|root| root.display().to_string())
        .collect::<Vec<_>>()
        .join("\n  ");
    Err(anyhow::anyhow!(
        "Path '{}' is outside the allowed workspace directories (or resolves outside them through a symlink). Valid roots for this operation:\n  {}\nUse absolute paths or paths relative to the workspace root.",
        raw,
        dirs_list
    ))
}

/// Where a paid generation may really write on a confined (web) surface.
///
/// A generation is billed before the file exists, so it must never land
/// where the session's own file tools cannot read it back. The web chat
/// confines read_file to the manifest's roots, and an `output_path` like
/// "media/x.png" resolves to the workspace root — outside every one of
/// them (lote 250: the image was paid for, saved, and then unreadable; the
/// agent had to pay a second generation to see it). What falls outside the
/// write roots but inside the workspace is re-rooted under `artifacts/` —
/// the folder the web publishes — keeping the name relative to the
/// workspace root, and the receipt reports the path actually written. A
/// path that leaves the workspace altogether is refused here, before
/// anything is spent, exactly as read_file refuses it.
fn generation_output_path(
    raw: &str,
    policy: &HostPathPolicy,
    write_roots: &[PathBuf],
) -> anyhow::Result<PathBuf> {
    let resolved = resolve_policy_path(raw, policy)?;
    if within_roots(&resolved, write_roots) {
        return Ok(resolved);
    }
    let roots_list = write_roots
        .iter()
        .map(|root| root.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let workspace_root = policy
        .workspace_root
        .as_ref()
        .and_then(|root| normalize_path(root).ok());
    let inside_workspace = workspace_root
        .as_ref()
        .is_some_and(|root| resolved.starts_with(root) || *root == resolved);
    if !inside_workspace {
        anyhow::bail!(
            "output_path '{raw}' leaves this session's workspace. The file tools here only reach: {roots_list}. Save under one of them (artifacts/ is the folder the person can download). Nothing was generated and nothing was charged."
        );
    }
    let Some(artifacts) = policy.artifacts_dir.as_ref() else {
        anyhow::bail!(
            "output_path '{raw}' is outside the folders this session can read back ({roots_list}), and the session has no artifacts folder to move the result into. Save under one of: {roots_list}. Nothing was generated and nothing was charged."
        );
    };
    // Keep the shape the model asked for: the path relative to the workspace
    // root ("media/x.png" -> "artifacts/media/x.png"). A "~/" name loses the
    // tilde: the server's home is not a place a session file can live.
    let relative = workspace_root
        .as_ref()
        .and_then(|root| resolved.strip_prefix(root).ok())
        .filter(|rel| !rel.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| resolved.file_name().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("generated"));
    let relative = match relative.strip_prefix("~") {
        Ok(stripped) => stripped.to_path_buf(),
        Err(_) => relative,
    };
    let target = normalize_path(&artifacts.join(relative))?;
    if !within_roots(&target, write_roots) {
        anyhow::bail!(
            "output_path '{raw}' could not be moved inside the allowed folders ({roots_list}). Nothing was generated and nothing was charged."
        );
    }
    Ok(target)
}

/// Whether `candidate` — an absolute path a model wrote — stays inside `root`.
///
/// These are the same two gates [`HostPathPolicy`] puts in front of a model's
/// path: `..` and an absolute path that leaves the root are refused lexically,
/// and a symlink *inside* the root whose real target is outside it is refused
/// too. It exists for callers where one folder is the whole permission (the
/// plans folder of a read-only child, `agent/subagent_policy.rs`), so they do
/// not grow a second, weaker idea of what "inside" means.
pub(crate) fn stays_inside(root: &Path, candidate: &Path) -> bool {
    let Ok(normalized_root) = normalize_path(root) else {
        return false;
    };
    let Ok(normalized) = normalize_path(candidate) else {
        // `..` above the root: the lexical gate in `ensure_policy_path`.
        return false;
    };
    if normalized != normalized_root && !normalized.starts_with(&normalized_root) {
        return false;
    }
    // Gate 2: the links that already exist may lead anywhere.
    let real_root = std::fs::canonicalize(root).unwrap_or(normalized_root);
    let real_candidate = resolve_symlinks_best_effort(candidate);
    real_candidate == real_root || real_candidate.starts_with(&real_root)
}

fn resolve_local_workspace_path(raw: &str, root: Option<&Path>) -> Option<PathBuf> {
    let root = root?;
    let raw_path = PathBuf::from(raw);
    Some(if raw_path.is_absolute() {
        raw_path
    } else {
        root.join(raw_path)
    })
}

/// Where `git` runs. Relative paths mean the same as in every other local
/// tool: relative to the agent's folder, not to whatever directory the process
/// happened to be started from. A path that is not a directory is refused
/// here, with the path in the message, instead of surfacing git's bare
/// `No such file or directory (os error 2)`.
fn resolve_git_cwd(raw: &str, root: Option<&Path>) -> anyhow::Result<PathBuf> {
    let raw_path = PathBuf::from(raw);
    let path = if raw_path.is_absolute() {
        raw_path
    } else if let Some(root) = root {
        root.join(&raw_path)
    } else {
        raw_path
    };
    let path = normalize_path(&path)?;
    if !path.is_dir() {
        return Err(anyhow::anyhow!(
            "git cwd '{}' is not a directory (resolved to {})",
            raw,
            path.display()
        ));
    }
    Ok(path)
}

/// The arguments as an object, whatever shape the model sent them in.
///
/// Writing a key (`sanitized["path"] = …`) panics on anything but an object or
/// null, and models do send other shapes: a ChatGPT subagent sent a glob's
/// arguments as a JSON *string* (03-12), which took a TUI thread down. A string
/// holding an object is that object; anything else that is not an object is
/// left out (the tool then reports its missing arguments as usual).
fn args_as_object(args: &serde_json::Value) -> serde_json::Value {
    match args {
        serde_json::Value::Object(_) => args.clone(),
        serde_json::Value::String(text) => match serde_json::from_str(text) {
            Ok(value @ serde_json::Value::Object(_)) => value,
            _ => serde_json::Value::Object(Default::default()),
        },
        _ => serde_json::Value::Object(Default::default()),
    }
}

/// The arguments a native tool call carries, or the reason they cannot be used.
///
/// Providers stream tool arguments as a JSON *string*, and a stream cut in the
/// middle hands back the first half — `{"path": "/home/user/proy` — which is
/// what the live capture shows: `arguments are not valid JSON (EOF while
/// parsing a string at line 1 column 45)`. Turned into an empty object, the
/// tool ran anyway and answered "Missing 'path' argument", which reads like the
/// model forgot its own call instead of like the answer was cut.
///
/// Refused here, the reason travels back as the tool's result and the model can
/// call it again with the whole object — the same place a failed tool speaks.
fn usable_arguments(args: serde_json::Value) -> anyhow::Result<serde_json::Value> {
    match &args {
        serde_json::Value::Object(_) => Ok(args),
        // A tool that takes nothing is called with nothing.
        serde_json::Value::Null => Ok(serde_json::Value::Object(Default::default())),
        serde_json::Value::String(text) if text.trim().is_empty() => {
            Ok(serde_json::Value::Object(Default::default()))
        }
        // Some providers hand the object over as the JSON text of one.
        serde_json::Value::String(text) => match serde_json::from_str(text) {
            Ok(value @ serde_json::Value::Object(_)) => Ok(value),
            _ => Err(cut_arguments(&args)),
        },
        _ => Err(cut_arguments(&args)),
    }
}

/// The error that goes back to the model when the call's arguments are not an
/// object: it has to see where it stopped, or it repeats the same call.
fn cut_arguments(args: &serde_json::Value) -> anyhow::Error {
    let arrived = match args {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    anyhow::anyhow!(
        "the tool arguments arrived cut, so nothing was run: they are not a JSON object. \
         What arrived: {} — call the tool again with the whole object",
        arrived.chars().take(200).collect::<String>()
    )
}

/// What the model reads when the turn's stop took the call with it.
///
/// It says what happened and nothing else: a stop is the person's decision, not
/// a failure of the tool, and the model must not go looking for a bug in it.
const STOPPED_WITH_THE_TURN: &str = "Stopped: the turn was interrupted while this call was \
     running, so it was cut short and has no result.";

/// How a tool takes the end of its turn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolStop {
    /// Dropping its future IS the stop: the socket closes, the handle is
    /// released, nothing is left running behind. Almost every tool is here.
    AtOnce,
    /// It stops itself, and only it knows how: `bash` and `git` own the process
    /// tree they started and kill it before answering, and `workspace_exec` a
    /// sandbox. Dropping them halfway would leave the command running with
    /// nobody left to stop it.
    InItsOwnHands,
    /// The request is already out and paid for — a generation — so it is never
    /// cut from the outside: the tool watches the turn's stop itself and takes
    /// the job out at the provider where that provider allows it, letting it
    /// finish where it does not (see `generate::cancellable_token`). Its answer
    /// is kept out of the session instead (see the stop door in the agent's run
    /// loop), so a call the person cancelled never writes into the next turn.
    AlreadyOut,
}

/// What stopping the turn may do to this tool.
fn tool_stop(tool: &ToolType) -> ToolStop {
    match tool {
        ToolType::Bash | ToolType::Git | ToolType::WorkspaceExec => ToolStop::InItsOwnHands,
        // `wait_task` stops itself too, and its answer is the one worth having:
        // the task is left RUNNING and the model is told so (`7f362713`). Cut
        // from the outside, that sentence would be lost.
        ToolType::WaitTask => ToolStop::InItsOwnHands,
        ToolType::GenerateImage | ToolType::GenerateVideo => ToolStop::AlreadyOut,
        _ => ToolStop::AtOnce,
    }
}

/// What a panic said, as one line for a log and for the model.
///
/// `panic!` carries either a `&str` or a `String`; anything else is a payload
/// nobody can read, and a tool error still has to say SOMETHING. Public because
/// the TUI reads the payload of a panicked task the same way, when the turn's
/// own task dies instead of a tool's.
pub fn panic_text(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "sin mensaje / no message".to_string()
    }
}

/// The failed result a tool's panic turns into, worded once for the two places
/// that catch one: [`ToolExecutor::execute_with_cancel`], which runs almost
/// every tool, and the orchestrator's own dispatch in the agent loop, which
/// runs the few the executor refuses (`subagent`, `mcp_call`, `run_script`,
/// the swarm). The model reads the same thing from both.
pub(crate) fn failed_after_panic(payload: &Box<dyn std::any::Any + Send>) -> anyhow::Error {
    let detail = panic_text(payload);
    anyhow::anyhow!(
        "la herramienta falló internamente: {detail}. / the tool failed \
         internally: {detail}. Nothing was left half-done that a retry cannot \
         finish; say what you were doing and try another way."
    )
}

/// Lote 114, §5.3 — the one question that separates a `workspace_exec` the
/// jail already contains (the web surface, with bubblewrap) from every other
/// place a command runs with the process's own permissions.
#[cfg(test)]
mod server_jail_tests {
    use super::*;

    fn policy(surface: &str) -> HostPathPolicy {
        let manifest = serde_json::json!({
            "runtime": { "surface": surface, "workload": "coding" },
            "workspace": { "root": "/tmp/blazer-jail-test" }
        })
        .to_string();
        HostPathPolicy::from_manifest(Some(&manifest)).expect("a manifest")
    }

    /// The web surface is the jail. Everything else — the TUI, an MCP or CLI
    /// host — runs the command with its own permissions, so it is graded.
    #[test]
    fn only_the_web_surface_is_the_jail() {
        assert!(
            policy("web").commands_run_in_the_jail(),
            "the web's commands run in the runner"
        );
        assert!(
            !policy("tui").commands_run_in_the_jail(),
            "the TUI executes on the person's machine"
        );
        assert!(!policy("mcp").commands_run_in_the_jail());
        assert!(
            HostPathPolicy::from_manifest(None).is_none(),
            "no manifest is the TUI: no jail"
        );
    }

    /// 183, §4, lote 4: the last place that read `HOME` and nothing else. On
    /// Windows there is no `HOME` — the person's folder is `USERPROFILE` — so
    /// the jail was handed no home at all and `~` inside it was the sandbox's
    /// own. `env::home_dir` is the one answer both platforms share.
    #[test]
    fn the_jail_mounts_the_home_windows_names() {
        let _home = crate::test_support::home_guard();
        std::env::remove_var("HOME");
        std::env::set_var("USERPROFILE", r"C:\Users\ana");

        let mounted = ToolExecutor::new().jail_home_path();

        std::env::remove_var("USERPROFILE");
        assert_eq!(mounted, Some(PathBuf::from(r"C:\Users\ana")));
    }
}

/// A tool that panics on purpose, in the calling thread's test only.
///
/// The only way to pin what a panic in a tool does to the turn: the executor's
/// match on `ToolType` is exhaustive, so a fake tool has no way in. Thread-local
/// because the tests share a process and must not arm each other's tools.
#[cfg(test)]
pub(crate) fn panic_on_the_next_call_to(tool: &'static str) {
    PANICKING_TOOL.with(|cell| cell.set(Some(tool)));
}

#[cfg(test)]
thread_local! {
    static PANICKING_TOOL: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

/// Fire the armed panic, once, if this is the tool it was armed for, by name:
/// the tools the orchestrator answers itself never reach
/// [`ToolExecutor::execute_unprotected`], and they are armed and fired from
/// their own dispatch (see `catching_panics` in the run loop).
#[cfg(test)]
pub(crate) fn panic_on_purpose_named(tool: &str) {
    let armed = PANICKING_TOOL.with(|cell| {
        let armed = cell.get() == Some(tool);
        if armed {
            cell.set(None);
        }
        armed
    });
    if armed {
        panic!("the tool blew up on purpose (test hook)");
    }
}

/// Fire the armed panic, once, if this is the tool it was armed for.
#[cfg(test)]
fn panic_on_purpose(tool: &ToolType) {
    panic_on_purpose_named(tool.name());
}

/// Resolve the relative paths in a local runtime's arguments against `root`,
/// the agent's folder. Absolute paths are left alone; so is every argument
/// when the runtime knows no folder at all.
fn resolve_local_args(
    tool: &ToolType,
    args: &serde_json::Value,
    root: Option<&Path>,
) -> serde_json::Value {
    let mut sanitized = args_as_object(args);
    let resolve = |raw: &str| -> Option<serde_json::Value> {
        resolve_local_workspace_path(raw, root)
            .map(|path| serde_json::Value::String(path.display().to_string()))
    };
    // A missing path is the folder itself: list_dir, grep and glob all default
    // to the working directory, which is the agent's, not the process's.
    let resolve_or_root = || -> Option<serde_json::Value> {
        root.map(|root| serde_json::Value::String(root.display().to_string()))
    };
    match tool {
        ToolType::ReadFile | ToolType::WriteFile | ToolType::EditFile | ToolType::NotebookEdit => {
            if let Some(path) = sanitized.get("path").and_then(|value| value.as_str()) {
                if let Some(resolved) = resolve(path) {
                    sanitized["path"] = resolved;
                }
            }
        }
        ToolType::ListDir => {
            let resolved = sanitized
                .get("path")
                .and_then(|value| value.as_str())
                .and_then(resolve)
                .or_else(resolve_or_root);
            if let Some(resolved) = resolved {
                sanitized["path"] = resolved;
            }
        }
        ToolType::Grep | ToolType::Search | ToolType::Glob => {
            let resolved = sanitized
                .get("path")
                .and_then(|value| value.as_str())
                .and_then(resolve)
                .or_else(resolve_or_root);
            if let Some(resolved) = resolved {
                sanitized["path"] = resolved;
            }
        }
        ToolType::CopyFile => {
            for key in ["from", "to"] {
                if let Some(resolved) = sanitized
                    .get(key)
                    .and_then(|value| value.as_str())
                    .and_then(resolve)
                {
                    sanitized[key] = resolved;
                }
            }
        }
        ToolType::MoveFile => {
            for key in ["from", "to", "src", "dst"] {
                if let Some(resolved) = sanitized
                    .get(key)
                    .and_then(|value| value.as_str())
                    .and_then(resolve)
                {
                    sanitized[key] = resolved;
                }
            }
        }
        _ => {}
    }
    sanitized
}

/// Why a local call cannot be resolved without a folder.
enum NeedsAFolder {
    /// The call names a relative path.
    Path(String),
    /// The call asks for the folder itself: `list_dir`, `glob` and `grep`
    /// default to the working folder when they are given no path.
    TheFolder,
}

/// The argument that needs a folder the runtime does not have.
///
/// A local runtime resolves relative paths against the agent's folder (see
/// [`resolve_local_args`]). With none, the only folder left is the process's,
/// and that one belongs to no agent: one process carries several sessions in
/// several projects. The call is refused with the path in the message instead
/// of quietly landing in the wrong project.
fn path_that_needs_a_folder(tool: &ToolType, args: &serde_json::Value) -> Option<NeedsAFolder> {
    let relative = |key: &str| -> Option<NeedsAFolder> {
        let raw = args.get(key)?.as_str()?.trim();
        (!raw.is_empty() && !Path::new(raw).is_absolute())
            .then(|| NeedsAFolder::Path(raw.to_string()))
    };
    match tool {
        ToolType::ReadFile | ToolType::WriteFile | ToolType::EditFile | ToolType::NotebookEdit => {
            relative("path")
        }
        ToolType::ListDir | ToolType::Grep | ToolType::Search | ToolType::Glob => {
            match args.get("path").and_then(|value| value.as_str()) {
                Some(raw) if !raw.trim().is_empty() => relative("path"),
                _ => Some(NeedsAFolder::TheFolder),
            }
        }
        ToolType::CopyFile => relative("from").or_else(|| relative("to")),
        ToolType::MoveFile => ["from", "to", "src", "dst"]
            .iter()
            .find_map(|key| relative(key)),
        _ => None,
    }
}

fn sanitize_args_for_host_policy(
    tool: &ToolType,
    args: &serde_json::Value,
    manifest: Option<&str>,
    agent_dir: Option<&Path>,
) -> anyhow::Result<serde_json::Value> {
    let policy = HostPathPolicy::from_manifest(manifest);
    // A local runtime resolves relative paths against the agent's folder: its
    // manifest's root when the runtime handed one (the TUI, a server
    // workspace), else the folder the agent was built for. That fallback is
    // what the host needs — several agents in one process, no manifest — so a
    // relative path never lands in the process's own folder.
    let local_root = policy
        .as_ref()
        .and_then(|policy| policy.workspace_root.clone())
        .or_else(|| agent_dir.map(Path::to_path_buf));
    let Some(policy) = policy.filter(|policy| policy.is_web_surface()) else {
        let Some(local_root) = local_root else {
            return match path_that_needs_a_folder(tool, args) {
                Some(NeedsAFolder::Path(path)) => Err(anyhow::anyhow!(
                    "esta sesión no tiene carpeta, así que la ruta relativa «{path}» de `{}` no \
                     se puede resolver: manda una ruta absoluta o abre la sesión en una carpeta. \
                     No se tocó nada. / this session has no folder, so the relative path \
                     \"{path}\" of `{}` cannot be resolved: send an absolute path or open the \
                     session in a folder. Nothing was touched.",
                    tool.name(),
                    tool.name()
                )),
                Some(NeedsAFolder::TheFolder) => Err(anyhow::anyhow!(
                    "esta sesión no tiene carpeta y `{}` trabaja sobre ella cuando no le das \
                     ruta: manda una ruta absoluta o abre la sesión en una carpeta. No se tocó \
                     nada. / this session has no folder, and `{}` works on it when no path is \
                     given: send an absolute path or open the session in a folder. Nothing was \
                     touched.",
                    tool.name(),
                    tool.name()
                )),
                None => Ok(args_as_object(args)),
            };
        };
        return Ok(resolve_local_args(tool, args, Some(&local_root)));
    };

    let mut sanitized = args_as_object(args);
    let read_roots = policy.read_roots();
    let write_roots = policy.write_roots();

    match tool {
        ToolType::ReadFile => {
            let path = sanitized
                .get("path")
                .and_then(|value| value.as_str())
                .ok_or_else(|| anyhow::anyhow!("Missing 'path' argument"))?;
            let resolved = ensure_policy_path(path, &read_roots, &policy)?;
            sanitized["path"] = serde_json::Value::String(resolved.display().to_string());
        }
        ToolType::ListDir => {
            let path = sanitized
                .get("path")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .or_else(|| {
                    policy
                        .artifacts_dir
                        .as_ref()
                        .map(|path| path.display().to_string())
                })
                .ok_or_else(|| {
                    anyhow::anyhow!("No artifacts directory is available for this session")
                })?;
            let resolved = ensure_policy_path(&path, &read_roots, &policy)?;
            sanitized["path"] = serde_json::Value::String(resolved.display().to_string());
        }
        ToolType::Grep | ToolType::Search | ToolType::Glob => {
            let path = sanitized
                .get("path")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .or_else(|| {
                    policy
                        .attachments_dir
                        .as_ref()
                        .map(|path| path.display().to_string())
                })
                .ok_or_else(|| {
                    anyhow::anyhow!("No attachments directory is available for this session")
                })?;
            let resolved = ensure_policy_path(&path, &read_roots, &policy)?;
            sanitized["path"] = serde_json::Value::String(resolved.display().to_string());
        }
        ToolType::WriteFile | ToolType::EditFile | ToolType::NotebookEdit => {
            if let Some(path) = sanitized.get("path").and_then(|value| value.as_str()) {
                let resolved = ensure_policy_path(path, &write_roots, &policy)?;
                sanitized["path"] = serde_json::Value::String(resolved.display().to_string());
            }
        }
        ToolType::CopyFile => {
            if let Some(from) = sanitized.get("from").and_then(|value| value.as_str()) {
                let resolved = ensure_policy_path(from, &read_roots, &policy)?;
                sanitized["from"] = serde_json::Value::String(resolved.display().to_string());
            }
            if let Some(to) = sanitized.get("to").and_then(|value| value.as_str()) {
                let resolved = ensure_policy_path(to, &write_roots, &policy)?;
                sanitized["to"] = serde_json::Value::String(resolved.display().to_string());
            }
        }
        ToolType::MoveFile if shell_should_use_runner(manifest) => {
            // `move_file` runs on the server's own disk, not in the jail, so
            // the runner is not what contains it: both ends go through the
            // write roots, like copy_file's destination and write_file's path.
            // It was refused outright while its neighbours were not, so a
            // coder job offering it could only ever fail (lote 166).
            for key in ["from", "to"] {
                let path = sanitized
                    .get(key)
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing '{key}' argument"))?;
                let resolved = ensure_policy_path(path, &write_roots, &policy)?;
                sanitized[key] = serde_json::Value::String(resolved.display().to_string());
            }
        }
        ToolType::MoveFile | ToolType::Bash | ToolType::Git => {
            // A runtime with a runner contains its own shell: `bash` and `git`
            // route into that jail below (`execute_via_runner`), which is what
            // makes them safe to offer — the coder's whole toolset is built on
            // it (lote 166). Without one, a web runtime still has no raw shell:
            // there is nowhere for the command to run but the server's host.
            if shell_should_use_runner(manifest) {
                return Ok(sanitized);
            }
            return Err(anyhow::anyhow!(
                "This web/server runtime does not expose raw filesystem mutation or bash/git directly. Use workspace_exec inside the session workspace."
            ));
        }
        ToolType::GenerateImage | ToolType::GenerateVideo => {
            // A paid generation must not land where the session's file tools
            // cannot read it back (lote 250): what falls outside the write
            // roots is moved under artifacts/ here — before the provider is
            // called — and the receipt reports the path actually written.
            if let Some(output) = sanitized
                .get("output_path")
                .and_then(|value| value.as_str())
                .map(str::to_string)
            {
                let resolved = generation_output_path(&output, &policy, &write_roots)?;
                sanitized["output_path"] =
                    serde_json::Value::String(resolved.display().to_string());
            }
        }
        _ => {}
    }

    Ok(sanitized)
}

/// First 200 characters of a remote response body. Enough to tell a proxy
/// error from a JSON contract change without dumping a whole HTML page into
/// the model's context.
fn remote_body_excerpt(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return "(empty body)".to_string();
    }
    trimmed.chars().take(200).collect()
}

/// The status the server answered plus an excerpt of what it said. 401/403 get
/// the one hint that actually fixes them from a TUI: the credential is wrong,
/// and `/server` is where it is checked.
fn remote_http_error(status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    let code = status.as_u16();
    let detail = if body.trim().is_empty() {
        " (empty body)".to_string()
    } else {
        format!(": {}", remote_body_excerpt(body))
    };
    let hint = if code == 401 || code == 403 {
        " The account credential was rejected; check it with /server."
    } else {
        ""
    };
    anyhow::anyhow!("Remote blazer-server answered HTTP {code}{detail}.{hint}")
}

fn available_tool_names_from_manifest(manifest: Option<&str>) -> Option<HashSet<String>> {
    let manifest = manifest?;
    let value = serde_json::from_str::<serde_json::Value>(manifest).ok()?;
    let available = value
        .get("tools")
        .and_then(|value| value.get("available"))
        .and_then(|value| value.as_array())?;

    Some(
        available
            .iter()
            .filter_map(|entry| entry.get("id").and_then(|value| value.as_str()))
            .map(str::to_string)
            .collect(),
    )
}

/// The canvas `type`, checked against what the panel can draw. An unknown
/// value is refused without being repeated back.
fn canvas_type_arg(args: &serde_json::Value) -> anyhow::Result<&'static str> {
    match args
        .get("type")
        .and_then(|value| value.as_str())
        .map(str::trim)
    {
        None | Some("") | Some("html") => Ok("html"),
        Some("markdown") => Ok("markdown"),
        Some("code") => Ok("code"),
        Some("slides") => Ok("slides"),
        Some(_) => Err(anyhow::anyhow!(
            "canvas `type` must be one of html, markdown, code or slides."
        )),
    }
}

impl ToolExecutor {
    /// Tell the executor whose spend paid tools should be filed under, and the
    /// conversation a sub-agent was launched from (so a reader that has none of
    /// this machine's session files can still answer «what did this task cost»).
    pub fn set_ledger_context(
        &self,
        session_id: String,
        subagent: bool,
        parent_session: Option<String>,
    ) {
        *self
            .ledger_context
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((session_id, subagent, parent_session));
    }

    /// The account whose money this session spends. `None` means the bare
    /// server, which the book counts as the administrator's.
    pub fn set_ledger_user(&self, user: Option<String>) {
        *self
            .ledger_user
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = user;
    }

    /// Tell the book which zone this run belongs to (`mcp`, `cli`, `deck`…).
    /// The host calls this with the surface that launched the agent; a caller
    /// that leaves it alone keeps today's answer.
    pub fn set_ledger_surface(&self, surface: Option<String>) {
        *self
            .ledger_surface
            .lock()
            .unwrap_or_else(|e| e.into_inner()) =
            surface.map(|surface| surface.trim().to_string()).filter(|surface| !surface.is_empty());
    }

    /// Whose money this session spends, as the builder was told.
    pub fn ledger_user(&self) -> Option<String> {
        self.ledger_user
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The session this executor works for. Shells it spawns are owned by it,
    /// and only that session's agent may be told to write to them.
    pub fn owner_session_id(&self) -> Option<String> {
        self.ledger_context
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(session_id, _, _)| session_id.clone())
    }

    /// The folder a connector (storage, GitHub) resolves its workspace paths
    /// against: the agent's own, from the same manifest snapshot as everything
    /// else. An agent built without one has none — the folder the process runs
    /// in belongs to no session.
    fn connector_workspace_root(&self, manifest: Option<&str>) -> Option<PathBuf> {
        self.agent_workspace_dir(manifest)
    }

    /// The background task `id`, if it is this session's. One process runs
    /// several sessions, so a task id from another one (or one that another
    /// session started) must not open its log or stop its process.
    fn own_task(
        &self,
        id: &str,
    ) -> anyhow::Result<crate::tools::task_registry::BackgroundTask> {
        let registry = crate::tools::task_registry::global_registry();
        if !registry.is_owned_by(id, self.injection_tx.as_ref()) {
            return Err(anyhow::anyhow!(
                "Task not found: {} (it belongs to another session)",
                id
            ));
        }
        registry
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("Task not found: {}", id))
    }

    /// File a finished generation in the spending ledger, if one is running.
    fn record_generation(&self, receipt: &generate::GenerationReceipt) {
        use blazer_common::generation::pricing::CostBasis;
        use blazer_common::ledger::{self, CostSource, LedgerEntry, Modality};
        if ledger::active().is_none() {
            return;
        }
        let (session_id, subagent, parent_session) = self
            .ledger_context
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| ("unknown".to_string(), false, None));
        let (cost_usd, cost_source) = match &receipt.cost {
            Some(cost) => (
                Some(cost.usd),
                match cost.basis {
                    CostBasis::Reported => CostSource::Provider,
                    CostBasis::Billed => CostSource::Computed,
                    CostBasis::Estimated => CostSource::Estimated,
                },
            ),
            None => (None, CostSource::Unknown),
        };
        ledger::record(&LedgerEntry {
            user: self.ledger_user(),
            // With the provider's job id as the entry's id, fal's billing
            // events (matched by `request_id`) line up with the ledger call by
            // call, and the same job can never be counted twice.
            id: match &receipt.job_id {
                Some(job) => format!("{}:{job}", receipt.provider),
                None => uuid::Uuid::new_v4().to_string(),
            },
            ts: chrono::Utc::now().to_rfc3339(),
            surface: self.surface_label(),
            session_id,
            subagent,
            parent_session,
            provider: receipt.provider.clone(),
            model: receipt.model.clone(),
            modality: match receipt.kind {
                blazer_common::generation::GenerationKind::Image => Modality::Image,
                blazer_common::generation::GenerationKind::Video => Modality::Video,
            },
            units: receipt.units,
            unit: receipt.unit.clone(),
            endpoint: None,
            input_tokens: 0,
            cached_input_tokens: None,
            cache_write_tokens: None,
            output_tokens: 0,
            latency_ms: Some(receipt.latency_ms),
            cost_usd,
            cost_source,
            cache: None,
            cache_diagnostics: None,
        });
    }

    /// Tell the executor which tools this agent can call (see `offered_tools`).
    pub fn set_offered_tools(&mut self, tools: &[ToolType]) {
        self.offered_tools = Some(tools.to_vec());
    }

    /// The folder this agent's tools run in (see the field's comment). Read on
    /// every call, from the same snapshot as the manifest, so a folder change
    /// is picked up by the next call instead of being frozen at build time.
    ///
    /// `&self`, not `&mut self`: the folder already lives behind a lock, and a
    /// host that shares one executor among the sessions of a window (the TUI in
    /// server mode) has only an `Arc` in hand when it learns which session a
    /// tool belongs to.
    pub fn set_workspace_dir(&self, dir: Option<PathBuf>) {
        *self.workspace_dir.lock().unwrap() = dir;
    }

    /// Whether this agent's commits carry the Blazer co-author line. Unset
    /// keeps the environment's answer (`BLAZER_COAUTHOR`), which is what the
    /// TUI relies on.
    pub fn set_coauthor(&mut self, sign: Option<bool>) {
        *self.coauthor.lock().unwrap() = sign;
    }

    /// This agent's two closed doors, as the prompt and the dispatch read them.
    pub fn session_tools(&self) -> SessionTools {
        *self.session_tools.lock().unwrap()
    }

    /// Both doors at once, which is what a surface hands an agent it builds
    /// and what a child inherits from its parent.
    pub fn set_session_tools(&self, switches: SessionTools) {
        *self.session_tools.lock().unwrap() = switches;
    }

    /// `&self`, like `set_workspace_dir`: the TUI holds this executor behind an
    /// `Arc` while the person flips the switch in the session they are in.
    pub fn set_browser_enabled(&self, on: bool) {
        self.session_tools.lock().unwrap().browser = on;
    }

    /// The browser window this executor drives. A surface that keeps one per
    /// conversation hands the same slot to every agent it builds for it, which
    /// is what makes the browser outlive the turn (decision of 11-12, question
    /// 24.4); the default is a slot of this agent's own.
    pub fn set_browser_session(&mut self, slot: BrowserSlot) {
        self.browser_session = slot;
    }

    pub fn browser_enabled(&self) -> bool {
        self.session_tools().browser
    }

    /// The remembered browser choice of the surface that owns this
    /// executor. Read fresh from disk by the caller (a config file, a
    /// settings store) and stamped per turn, the way the session switches
    /// are.
    pub fn set_browser_preference(&self, preferred: Option<String>) {
        *self.browser_preference.lock().unwrap() = preferred;
    }

    pub fn set_computer_use_enabled(&self, on: bool) {
        self.session_tools.lock().unwrap().computer_use = on;
    }

    pub fn computer_use_enabled(&self) -> bool {
        self.session_tools().computer_use
    }

    /// Code mode's door, the same way round as the other two.
    pub fn set_run_script_enabled(&self, on: bool) {
        self.session_tools.lock().unwrap().run_script = on;
    }

    pub fn run_script_enabled(&self) -> bool {
        self.session_tools().run_script
    }

    /// The co-author to hand the `git` tool: `None` is the built-in signature,
    /// `"off"` signs nothing. An agent that answered for itself wins; an agent
    /// that said nothing keeps whatever `BLAZER_COAUTHOR` says.
    fn coauthor_setting(&self) -> Option<String> {
        match *self.coauthor.lock().unwrap() {
            Some(false) => Some("off".to_string()),
            Some(true) => Some(
                std::env::var("BLAZER_COAUTHOR")
                    .ok()
                    .filter(|value| !bash::coauthor_is_off(value))
                    .unwrap_or_else(|| bash::DEFAULT_COAUTHOR.to_string()),
            ),
            None => std::env::var("BLAZER_COAUTHOR").ok(),
        }
    }

    /// The folder a tool call belongs to: the root the manifest names (a TUI's
    /// local manifest, a server workspace) or, when the runtime handed none,
    /// the folder this agent was built for.
    fn agent_workspace_dir(&self, effective: Option<&str>) -> Option<PathBuf> {
        HostPathPolicy::from_manifest(effective)
            .and_then(|policy| policy.workspace_root)
            .or_else(|| self.workspace_dir.lock().unwrap().clone())
    }

    /// The manifest `host_capabilities` and `tool_search` read: the server's
    /// when there is one, else one built from the offered tools, else none.
    ///
    /// A host manifest says what the HOST can run, not what THIS agent was
    /// given: the TUI's lists every tool the code knows, switches not applied,
    /// so with code mode closed the catalog still announced `run_script` and
    /// `select:` handed over a schema no call could ever use (lote 261). When
    /// the executor knows the offered tools, `tools.available` is cut to them.
    fn capabilities_manifest(&self) -> Option<std::borrow::Cow<'_, str>> {
        if let Some(manifest) = self.host_capabilities_manifest.as_deref() {
            return Some(std::borrow::Cow::Owned(match self.offered_tools.as_deref() {
                Some(offered) => intersect_manifest_tools(manifest, offered),
                None => manifest.to_string(),
            }));
        }
        self.offered_tools
            .as_deref()
            .map(|tools| std::borrow::Cow::Owned(local_capabilities::local_manifest(tools)))
    }

    pub fn new() -> Self {
        Self {
            host_capabilities_manifest: None,
            switched_manifest: std::sync::Mutex::new(None),
            workspace_dir: std::sync::Mutex::new(None),
            coauthor: std::sync::Mutex::new(None),
            offered_tools: None,
            ledger_context: std::sync::Mutex::new(None),
            ledger_user: std::sync::Mutex::new(None),
            ledger_surface: std::sync::Mutex::new(None),
            image_analysis_runtime: None,
            claude_code_skills: true,
            builtin_customize_skill: false,
            injection_tx: None,
            persistent_shell: Mutex::new(None),
            search_keys: std::sync::Mutex::new(web::SearchKeys::new()),
            notice_tx: std::sync::Mutex::new(None),
            server_tool_base_url: std::sync::Mutex::new(None),
            server_auth_token: std::sync::Mutex::new(None),
            web_fetch_mode: std::sync::Mutex::new(web::WebFetchMode::Context),
            web_fetch_dir: std::sync::Mutex::new(None),
            web_search_filter: std::sync::Mutex::new(None),
            knowledge_search: std::sync::Mutex::new(None),
            designer_desk: std::sync::Mutex::new(None),
            model_choices: std::sync::Mutex::new(Vec::new()),
            config_desk: std::sync::Mutex::new(None),
            config_keys_desk: std::sync::Mutex::new(None),
            project_slug: std::sync::Mutex::new(None),
            probe_mode: std::sync::atomic::AtomicBool::new(false),
            mcp_tools: Vec::new(),
            mcp_live: None,
            session_tools: std::sync::Mutex::new(SessionTools::CLOSED),
            browser_session: std::sync::Arc::new(tokio::sync::Mutex::new(Default::default())),
            browser_preference: std::sync::Mutex::new(None),
            permission_mode: std::sync::Mutex::new(crate::PermissionMode::Default),
            jail_home: std::sync::Mutex::new(None),
            jail_pass_env: std::sync::Mutex::new(Vec::new()),
            jail_writable_paths: std::sync::Mutex::new(Vec::new()),
            jail_exit: std::sync::Mutex::new(None),
        }
    }

    pub fn new_with_host_capabilities(
        host_capabilities_manifest: Option<String>,
        image_analysis_runtime: Option<image::ImageAnalysisRuntime>,
    ) -> Self {
        Self {
            host_capabilities_manifest,
            switched_manifest: std::sync::Mutex::new(None),
            workspace_dir: std::sync::Mutex::new(None),
            coauthor: std::sync::Mutex::new(None),
            offered_tools: None,
            ledger_context: std::sync::Mutex::new(None),
            ledger_user: std::sync::Mutex::new(None),
            ledger_surface: std::sync::Mutex::new(None),
            image_analysis_runtime,
            claude_code_skills: true,
            builtin_customize_skill: false,
            injection_tx: None,
            persistent_shell: Mutex::new(None),
            search_keys: std::sync::Mutex::new(web::SearchKeys::new()),
            notice_tx: std::sync::Mutex::new(None),
            server_tool_base_url: std::sync::Mutex::new(None),
            server_auth_token: std::sync::Mutex::new(None),
            web_fetch_mode: std::sync::Mutex::new(web::WebFetchMode::Context),
            web_fetch_dir: std::sync::Mutex::new(None),
            web_search_filter: std::sync::Mutex::new(None),
            knowledge_search: std::sync::Mutex::new(None),
            designer_desk: std::sync::Mutex::new(None),
            model_choices: std::sync::Mutex::new(Vec::new()),
            config_desk: std::sync::Mutex::new(None),
            config_keys_desk: std::sync::Mutex::new(None),
            project_slug: std::sync::Mutex::new(None),
            probe_mode: std::sync::atomic::AtomicBool::new(false),
            mcp_tools: Vec::new(),
            mcp_live: None,
            session_tools: std::sync::Mutex::new(SessionTools::CLOSED),
            browser_session: std::sync::Arc::new(tokio::sync::Mutex::new(Default::default())),
            browser_preference: std::sync::Mutex::new(None),
            permission_mode: std::sync::Mutex::new(crate::PermissionMode::Default),
            jail_home: std::sync::Mutex::new(None),
            jail_pass_env: std::sync::Mutex::new(Vec::new()),
            jail_writable_paths: std::sync::Mutex::new(Vec::new()),
            jail_exit: std::sync::Mutex::new(None),
        }
    }

    fn outbound_api_allowed(&self) -> bool {
        let Some(manifest) = self.host_capabilities_manifest.as_deref() else {
            return true;
        };

        serde_json::from_str::<serde_json::Value>(manifest)
            .ok()
            .and_then(|value| {
                value
                    .get("backend")
                    .and_then(|backend| backend.get("allowOutboundApi"))
                    .and_then(|value| value.as_bool())
            })
            .unwrap_or(true)
    }

    pub fn set_notice_tx(&self, tx: tokio::sync::mpsc::Sender<crate::protocol::AgentMessage>) {
        *self.notice_tx.lock().unwrap() = Some(tx);
    }

    pub fn set_search_keys(&self, keys: web::SearchKeys) {
        *self.search_keys.lock().unwrap() = keys;
    }

    /// Zone A: set the web_fetch spill mode (`[tools.web] fetch_mode`).
    /// Default `Context` keeps the legacy behavior.
    pub fn set_web_fetch_mode(&self, mode: web::WebFetchMode) {
        *self.web_fetch_mode.lock().unwrap() = mode;
    }

    /// Zone A: override where spilled pages land. Default (None) = direct-mode
    /// `~/.blazer/tmp/web_fetch/`; the server points this at session storage.
    pub fn set_web_fetch_dir(&self, dir: Option<std::path::PathBuf>) {
        *self.web_fetch_dir.lock().unwrap() = dir;
    }

    /// Zone A: attach the web_search filter pass (config + `web_filter`
    /// workload hook). A missing hook → deterministic truncation fallback.
    pub fn set_web_search_filter(
        &self,
        config: Option<web::WebSearchFilterConfig>,
        call: Option<Arc<dyn web::WebSearchFilterCall>>,
    ) {
        *self.web_search_filter.lock().unwrap() = config.map(|config| (config, call));
    }

    pub fn set_claude_code_skills(&mut self, enabled: bool) {
        self.claude_code_skills = enabled;
    }

    pub fn set_builtin_customize_skill(&mut self, enabled: bool) {
        self.builtin_customize_skill = enabled;
    }

    pub fn is_web_surface(&self) -> bool {
        HostPathPolicy::from_manifest(self.host_capabilities_manifest.as_deref())
            .map_or(false, |policy| policy.is_web_surface())
    }

    /// Whether this host's `workspace_exec` runs inside the server's own jail.
    ///
    /// It is the line the design draws for that tool (lote 104, §5.3): a
    /// command the runner's bubblewrap already contains does not need a risk
    /// level — the web chat approves it on purpose — and a command that runs
    /// with the process's own permissions does.
    pub fn runs_in_the_server_jail(&self) -> bool {
        HostPathPolicy::from_manifest(self.host_capabilities_manifest.as_deref())
            .map_or(false, |policy| policy.commands_run_in_the_jail())
    }

    /// Where this run lives, for the spending ledger: what the host said (the
    /// surface that launched the agent — `mcp`, `cli`, `deck`…), else the
    /// manifest's surface (`web`, `coder`, …), else `tui` for an embedded run
    /// with neither.
    pub fn surface_label(&self) -> String {
        if let Some(surface) = self
            .ledger_surface
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return surface;
        }
        HostPathPolicy::from_manifest(self.host_capabilities_manifest.as_deref())
            .and_then(|policy| policy.surface)
            .unwrap_or_else(|| "tui".to_string())
    }

    pub fn set_server_tool_base_url(&self, base_url: Option<String>) {
        *self.server_tool_base_url.lock().unwrap() = base_url
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty());
    }

    /// The account credential for calls to `/api/tools/execute`. When it is
    /// absent, `BLAZER_INTERNAL_TOKEN` is the fallback (a caller that is the
    /// server itself).
    pub fn set_server_auth_token(&self, token: Option<String>) {
        *self.server_auth_token.lock().unwrap() = token
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
    }

    #[cfg(test)]
    pub(crate) fn server_auth_token_for_test(&self) -> Option<String> {
        self.server_auth_token.lock().unwrap().clone()
    }

    pub fn set_knowledge_search(&self, ks: Option<Arc<dyn KnowledgeSearch>>) {
        if ks.is_some() {
            mark_knowledge_search_available();
        }
        *self.knowledge_search.lock().unwrap() = ks;
    }

    /// Hand the designer's tools somewhere to run. Without it they answer what
    /// they always did — DA1's text, which is what a TUI or a test gets.
    pub fn set_designer_desk(&self, desk: Option<Arc<dyn DesignerDesk>>) {
        *self.designer_desk.lock().unwrap() = desk;
    }

    /// Lote 75 — hand `list_models` the models this host can put a worker on.
    pub fn set_model_choices(
        &self,
        choices: Vec<blazer_common::model_search::ModelChoice>,
    ) {
        *self.model_choices.lock().unwrap() = choices;
    }

    fn model_choices(&self) -> Vec<blazer_common::model_search::ModelChoice> {
        self.model_choices.lock().unwrap().clone()
    }

    /// The configuration designer's workbench for this turn: the two files, the
    /// session's draft folder and the key from the panel's secret field.
    pub fn set_config_desk(
        &self,
        desk: Option<Arc<crate::agent::config_designer::Desk>>,
    ) {
        *self.config_desk.lock().unwrap() = desk;
    }

    fn config_desk(&self) -> Option<Arc<crate::agent::config_designer::Desk>> {
        self.config_desk.lock().unwrap().clone()
    }

    /// Where `read_config` reads the settings from. Set by the surface that owns
    /// the session — the TUI in `start_turn`, the server's chat in 135d — and
    /// left empty everywhere else, where the tool is simply not offered.
    pub fn set_config_keys_desk(&self, desk: Option<Arc<dyn config::ConfigDesk>>) {
        *self.config_keys_desk.lock().unwrap() = desk;
    }

    fn config_keys_desk(&self) -> Option<Arc<dyn config::ConfigDesk>> {
        self.config_keys_desk.lock().unwrap().clone()
    }

    /// What a call would change, for the card that asks: the diff of a setting
    /// (`set_config`) and the diff of a notebook cell (`notebook_edit`).
    ///
    /// The run loop asks *before* the question, so the person sees the lines
    /// that differ instead of the call's JSON. `None` for every other tool, and
    /// for a call the tool itself would refuse: there is nothing to paint and
    /// nothing to approve, and the refusal is delivered when the tool runs.
    pub(crate) async fn change_preview(
        &self,
        tool: &ToolType,
        args: &serde_json::Value,
    ) -> Option<blazer_common::config_change::Preview> {
        match tool {
            ToolType::SetConfig => config::preview(self.config_keys_desk(), args).await,
            ToolType::NotebookEdit => notebook::change_preview(args).await,
            _ => None,
        }
    }

    fn designer_desk(&self) -> Option<Arc<dyn DesignerDesk>> {
        self.designer_desk.lock().unwrap().clone()
    }

    /// Lote 75 — `list_models` outside the agent designer: the few best models
    /// for what a person said (`query`), one line each, never the catalogue.
    fn list_models_answer(&self, args: &serde_json::Value) -> String {
        let query = args
            .get("query")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let limit = args
            .get("limit")
            .and_then(|value| value.as_u64())
            .map(|value| value as usize)
            .unwrap_or(blazer_common::model_search::SEARCH_LIMIT);
        let choices = self.model_choices();
        let hits = blazer_common::model_search::find_models(&choices, &query, limit);
        blazer_common::model_search::render_models(&query, &hits, choices.len())
    }

    /// Mark this runtime as a trial run of a draft agent. Everything that only
    /// reads runs; [`blazer_common::tools::tool_writes_outside`] is answered
    /// instead of called.
    pub fn set_probe_mode(&self, on: bool) {
        self.probe_mode
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// The mode of the turn that is about to call a tool. The agent loop sets
    /// it before every call: the jail depends on it and the person can change
    /// modes without the agent being rebuilt.
    pub fn set_permission_mode(&self, mode: crate::PermissionMode) {
        *self.permission_mode.lock().unwrap_or_else(|e| e.into_inner()) = mode;
    }

    /// The home the YOLO jail mounts read-only. `None` is the person's own.
    /// A test points this at a fixture, so a command it runs can never reach
    /// the real home even if the jail were not doing its job.
    pub fn set_jail_home(&mut self, home: Option<PathBuf>) {
        *self.jail_home.lock().unwrap_or_else(|e| e.into_inner()) = home;
    }

    /// The list of variables the jail lets through, replacing whatever was
    /// there. The surface calls it at every turn with the person's own list
    /// plus what this session has already granted (decision of 13-12, tanda
    /// A5). Only names travel here: the values are read when the jail is
    /// built, and never sit in a card or a record.
    pub fn set_jail_pass_env(&self, names: impl IntoIterator<Item = String>) {
        let mut list: Vec<String> = Vec::new();
        for name in names {
            let name = name.trim().to_string();
            if !name.is_empty() && !list.contains(&name) {
                list.push(name);
            }
        }
        *self.jail_pass_env.lock().unwrap_or_else(|e| e.into_inner()) = list;
    }

    /// The places the person opened to the jail, read-write, beside the
    /// workspace and the toolchain caches (lote 226): a shared lock such as
    /// `cargo-safe`'s lives outside the project, and inside the cage it was
    /// read-only, so every build stopped at `flock`. The surface reads its own
    /// `[sandbox] writable_paths`, validates it and sets it here at every turn.
    pub fn set_jail_writable_paths(&self, paths: impl IntoIterator<Item = PathBuf>) {
        let mut list: Vec<PathBuf> = Vec::new();
        for path in paths {
            if !list.contains(&path) {
                list.push(path);
            }
        }
        *self
            .jail_writable_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = list;
    }

    /// The list as it stands, in the order it was given.
    pub fn jail_writable_paths(&self) -> Vec<PathBuf> {
        self.jail_writable_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// One more variable the jail lets through, added while the turn runs:
    /// the person said yes to the agent's request for it, and every command
    /// from here on in this session finds it.
    pub fn add_jail_pass_env(&self, name: &str) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let mut list = self.jail_pass_env.lock().unwrap_or_else(|e| e.into_inner());
        if !list.contains(&name) {
            list.push(name);
        }
    }

    /// The list as it stands, in the order it was given.
    pub fn jail_pass_env(&self) -> Vec<String> {
        self.jail_pass_env
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The jail this call runs in, if any (P5, lotes 105 and 105c).
    ///
    /// `None` in every mode but `auto`, off Linux, when there is no working
    /// `bwrap`, and when the call has no folder to work in. The decision is
    /// `jail::plan`'s, so what runs here and what the tests pin are the same
    /// function. A `supershell` has no command line yet — the person types into
    /// it — so it asks for the jail alone.
    fn jail_for(
        &self,
        cwd: Option<&std::path::Path>,
        workspace: Option<&std::path::Path>,
    ) -> Option<blazer_common::sandbox::AgentJail> {
        self.call_plan(cwd, workspace, None).jail
    }

    /// The whole answer for one `bash` call (105c, task `git-remoto`): the jail,
    /// and whether the line mixed a remote order with something else. The
    /// command is what `jail::plan_command` looks at, and it is the same rule the
    /// classifier used to give that order its level.
    fn call_plan(
        &self,
        cwd: Option<&std::path::Path>,
        workspace: Option<&std::path::Path>,
        command: Option<&str>,
    ) -> crate::tools::jail::CallPlan {
        let mode = self
            .permission_mode
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let home = self.jail_home_path();
        let linux = cfg!(target_os = "linux");
        let status = crate::tools::jail::status();
        // The environment the jail lets through travels with the jail: the
        // person's list plus this session's grants, whatever they are when
        // this call looks (decision of 13-12, tanda A5).
        let pass_env = self.jail_pass_env();
        let mut plan = match command {
            Some(command) => crate::tools::jail::plan_command(
                &mode,
                &status,
                linux,
                workspace,
                cwd,
                home.as_deref(),
                command,
            ),
            None => crate::tools::jail::CallPlan {
                jail: crate::tools::jail::plan(
                    &mode,
                    &status,
                    linux,
                    workspace,
                    cwd,
                    home.as_deref(),
                ),
                mixed_remote: false,
            },
        };
        if let Some(jail) = plan.jail.as_mut() {
            jail.pass_env = pass_env;
        }
        // The places the person opened, on top of the workspace and the
        // caches (lote 226): a lock outside the project is what a shared
        // build needs, and inside the cage it was read-only.
        if let Some(jail) = plan.jail.take() {
            let writable = self.jail_writable_paths();
            plan.jail = Some(crate::tools::jail::with_the_writable_paths(jail, &writable));
        }
        plan
    }

    /// The home the jail mounts: the person's own unless a test pointed it
    /// somewhere else.
    ///
    /// `env::home_dir` and not `HOME`: Windows has no `HOME` — the folder is
    /// `USERPROFILE` — and reading the variable by hand left the jail with no
    /// home to mount there, so `~` inside it was the sandbox's own.
    fn jail_home_path(&self) -> Option<PathBuf> {
        self.jail_home
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .or_else(blazer_common::env::home_dir)
    }

    fn is_probe(&self) -> bool {
        self.probe_mode.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_project_slug(&self, slug: Option<String>) {
        *self.project_slug.lock().unwrap() = slug;
    }

    /// Chunks returned when the caller does not ask for a count.
    ///
    /// Deliberately generous. This tool produces *leads* for the model to follow
    /// with `knowledge_read`, so what matters is whether the right chunk is in
    /// the batch at all, not whether it ranks first — recall, not precision.
    /// Measured on a 4,400-chunk corpus of a real project: narrow questions were
    /// answered within the first 5 hits, but broad ones ("what kinds of X are
    /// planned") put the answering chunk at rank 7-11, because overview tables
    /// and intro paragraphs are abstract and lose to concrete passages. A top_k
    /// of 5 systematically hid exactly the material that answers a broad
    /// question, which is the one case where search beats reading files.
    const DEFAULT_KNOWLEDGE_TOP_K: usize = 12;
    /// Bounds a model that asks for a thousand chunks.
    const MAX_KNOWLEDGE_TOP_K: usize = 50;

    async fn run_knowledge_search(&self, args: &serde_json::Value) -> String {
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let top_k = args
            .get("top_k")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .filter(|v| *v > 0)
            .unwrap_or(Self::DEFAULT_KNOWLEDGE_TOP_K)
            .min(Self::MAX_KNOWLEDGE_TOP_K);
        if query.is_empty() {
            return "knowledge_search: query parameter is required".to_string();
        }
        let ks = self.knowledge_search.lock().unwrap().clone();
        match ks {
            Some(ks) => {
                let project = self
                    .project_slug
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "default".to_string());
                match ks.search(&project, query, top_k).await {
                    Ok(out) => out,
                    Err(e) => format!("knowledge_search error: {e}"),
                }
            }
            None => "knowledge_search is not available in this runtime (no server-side RAG)."
                .to_string(),
        }
    }

    async fn run_knowledge_read(&self, args: &serde_json::Value) -> String {
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if name.is_empty() {
            return "knowledge_read: name parameter is required (the document name from the knowledge manifest)".to_string();
        }
        let ks = self.knowledge_search.lock().unwrap().clone();
        match ks {
            Some(ks) => {
                let project = self
                    .project_slug
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "default".to_string());
                match ks.read_document(&project, name).await {
                    Ok(Some(content)) => content,
                    Ok(None) => format!(
                        "knowledge_read: no knowledge document named '{name}' in this project. Check the exact name in the knowledge manifest, or use knowledge_search to search across documents."
                    ),
                    Err(e) => format!("knowledge_read error: {e}"),
                }
            }
            None => {
                "knowledge_read is not available in this runtime (no server-side RAG).".to_string()
            }
        }
    }

    #[cfg(test)]
    async fn execute_knowledge_search_for_test(&self, args: &serde_json::Value) -> String {
        self.run_knowledge_search(args).await
    }

    #[cfg(test)]
    async fn execute_knowledge_read_for_test(&self, args: &serde_json::Value) -> String {
        self.run_knowledge_read(args).await
    }

    pub fn set_mcp_tools(&mut self, tools: Vec<McpToolEntry>) {
        self.mcp_tools = tools;
    }

    pub fn set_mcp_live(&mut self, executor: Option<Arc<dyn crate::agent::McpToolExecutor>>) {
        self.mcp_live = executor;
    }

    fn current_mcp_tools(&self) -> Vec<McpToolEntry> {
        self.mcp_live
            .as_ref()
            .and_then(|executor| executor.live_mcp_tools())
            .unwrap_or_else(|| self.mcp_tools.clone())
    }

    async fn execute_server_side_via_remote(
        &self,
        tool: &ToolType,
        args: &serde_json::Value,
    ) -> anyhow::Result<String> {
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct RemoteToolExecuteRequest<'a> {
            tool_name: &'a str,
            args: &'a serde_json::Value,
            /// Project context so server-hosted tools (e.g. knowledge_search RAG)
            /// route to the right project instead of falling back to "default".
            #[serde(skip_serializing_if = "Option::is_none")]
            project: Option<String>,
            /// Session context from the host manifest — lets server-side tools
            /// resolve session-scoped storage (web_cache, research run dirs).
            #[serde(skip_serializing_if = "Option::is_none")]
            session_id: Option<String>,
            /// Deep Research run id (manifest `workspace.researchRun`) — forces
            /// the Zone A research behaviors for this call.
            #[serde(skip_serializing_if = "Option::is_none")]
            research_run: Option<String>,
            /// This machine cannot open the server's files: send them along.
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            send_files: bool,
        }

        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RemoteToolExecuteResponse {
            success: bool,
            output: String,
            #[serde(default)]
            error: Option<String>,
            #[serde(default)]
            files: Vec<carried_files::CarriedFile>,
        }

        let base_url = self
            .server_tool_base_url
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "No remote blazer-server URL configured for server-side tool execution"
                )
            })?;
        let url = format!("{}/api/tools/execute", base_url);
        let policy = HostPathPolicy::from_manifest(self.host_capabilities_manifest.as_deref());
        // A session of the host lives on the server, files included. Without
        // one, the tools that will read the answer run here.
        let session_id = policy.as_ref().and_then(|p| p.session_id.clone());
        let mut request = reqwest::Client::new()
            .post(url)
            .json(&RemoteToolExecuteRequest {
                send_files: session_id.is_none(),
                tool_name: tool.name(),
                args,
                project: self.project_slug.lock().unwrap().clone(),
                session_id,
                research_run: policy.as_ref().and_then(|p| p.research_run.clone()),
            });
        if let Some(token) = self
            .server_auth_token
            .lock()
            .unwrap()
            .clone()
            .or_else(internal_server_token)
        {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.map_err(|e| {
            anyhow::anyhow!("Failed to reach remote blazer-server tool runtime: {}", e)
        })?;

        // Read the status BEFORE the body: a 401 comes back with no body at
        // all, and parsing that as JSON produced "invalid tool response: error
        // decoding response body", which hid the real cause (no credential).
        let status = response.status();
        let body = response.text().await.map_err(|e| {
            anyhow::anyhow!(
                "Remote blazer-server answered HTTP {} but its body could not be read: {}",
                status.as_u16(),
                e
            )
        })?;
        if !status.is_success() {
            return Err(remote_http_error(status, &body));
        }
        let payload = serde_json::from_str::<RemoteToolExecuteResponse>(&body).map_err(|e| {
            anyhow::anyhow!(
                "Remote blazer-server returned an invalid tool response (HTTP {}): {}. Body: {}",
                status.as_u16(),
                e,
                remote_body_excerpt(&body)
            )
        })?;

        if !payload.success {
            return Err(anyhow::anyhow!(
                "{}",
                payload.error.unwrap_or_else(|| format!(
                    "Remote tool execution failed with HTTP {}",
                    status.as_u16()
                ))
            ));
        }

        if payload.files.is_empty() {
            return Ok(payload.output);
        }
        Ok(carried_files::land(
            payload.output,
            &payload.files,
            &bash::blazer_tmp_dir().join("web_fetch"),
        ))
    }

    /// The manifest tool calls run against: the one retargeted by a workspace
    /// switch earlier in this turn, else the one the agent was built with.
    fn effective_manifest(&self) -> Option<std::borrow::Cow<'_, str>> {
        if let Some(switched) = self.switched_manifest.lock().unwrap().clone() {
            return Some(std::borrow::Cow::Owned(switched));
        }
        self.host_capabilities_manifest
            .as_deref()
            .map(std::borrow::Cow::Borrowed)
    }

    /// `workspace_manage`: forward to the server and, when it switched the
    /// session to another workspace, apply that switch to the rest of this turn
    /// and hand over the new workspace's guide with the result.
    async fn run_workspace_manage(
        &self,
        args: &serde_json::Value,
        manifest: Option<&str>,
    ) -> anyhow::Result<String> {
        let (mut output, new_id) = workspace::manage(args, manifest).await?;
        let Some(new_id) = new_id else {
            return Ok(output);
        };
        let Some(retargeted) = manifest.and_then(|m| workspace::retarget_manifest(m, &new_id))
        else {
            return Ok(output);
        };
        // Retarget first: the guide is read from the NEW workspace's root.
        let guide = workspace_guide::take_guide_block(Some(&retargeted)).await;
        *self.switched_manifest.lock().unwrap() = Some(retargeted);
        if let Some(guide) = guide {
            output.push_str("\n\n");
            output.push_str(&guide);
        }
        Ok(output)
    }

    pub async fn execute(
        &self,
        tool: ToolType,
        args: serde_json::Value,
    ) -> anyhow::Result<ToolExecutionResult> {
        self.execute_with_cancel(tool, args, None).await
    }

    /// Same as [`ToolExecutor::execute`], with the turn's cancellation token:
    /// a command that is still running when the person stops the turn is
    /// stopped with everything it started.
    ///
    /// Every tool call goes through here, which is why the panics are caught
    /// here. A tool that panics unwinds the task that awaited it — the agent
    /// loop's and, with a remote surface, the task that owes the server a
    /// `ToolResult` — and nothing ever answers the call: the transcript keeps
    /// «glob (running)» and the turn stays in «Generando…» for ever (the maintainer,
    /// 03-12). A tool's failure is the model's business, not the process's, so
    /// the panic comes back as an ordinary failed result and the agent reads it
    /// and goes on. The detail — the message, where it blew up, and a backtrace
    /// — is written to the log, which is `~/.blazer/tui.log` in the TUI.
    /// Boxed on purpose. The guard leaves the tool's own state machine — the
    /// size of the whole `ToolType` match, in a debug build — off the caller's
    /// frame; inlined, it pushed a 2 MB tokio worker over the edge and
    /// `host::tests::only_the_agent_that_was_asked_signs_as_co_author`
    /// overflowed its stack. On the heap the frame stays small and the guard
    /// costs one allocation per call.
    pub fn execute_with_cancel<'a>(
        &'a self,
        tool: ToolType,
        args: serde_json::Value,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = anyhow::Result<ToolExecutionResult>> + Send + 'a>,
    > {
        Box::pin(async move {
            let name = tool.name().to_string();
            // What this tool may be left halfway through (see `tool_stop`).
            let stop = tool_stop(&tool);
            let turn_token = cancel.clone();
            let work = async move {
                let run =
                    std::panic::AssertUnwindSafe(self.execute_unprotected(tool, args, cancel));
                match futures::FutureExt::catch_unwind(run).await {
                    Ok(result) => result,
                    Err(payload) => {
                        let error = failed_after_panic(&payload);
                        tracing::error!(
                            tool = %name,
                            error = %error,
                            "the tool panicked; it goes back to the model as a failed result"
                        );
                        Err(error)
                    }
                }
            };
            let Some(turn_token) = turn_token.filter(|_| stop == ToolStop::AtOnce) else {
                return work.await;
            };
            tokio::select! {
                // The stop wins over a poll already in flight: a token that has
                // fired never starts the work at all.
                biased;
                _ = turn_token.cancelled() => Err(anyhow::anyhow!(STOPPED_WITH_THE_TURN)),
                result = work => result,
            }
        })
    }

    /// The tool call itself, with nothing between it and a panic. Only
    /// [`ToolExecutor::execute_with_cancel`] calls this.
    async fn execute_unprotected(
        &self,
        tool: ToolType,
        args: serde_json::Value,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> anyhow::Result<ToolExecutionResult> {
        // The tool a test asked to blow up, if any.
        #[cfg(test)]
        panic_on_purpose(&tool);
        let start = std::time::Instant::now();
        // One snapshot for the whole call: a workspace switch lands between
        // calls, never halfway through one.
        let effective = self.effective_manifest();
        // The folder this call belongs to, taken from the same snapshot.
        let workspace_dir = self.agent_workspace_dir(effective.as_deref());
        if let Some(available_tools) = available_tool_names_from_manifest(effective.as_deref()) {
            if !available_tools.contains(tool.name()) {
                return Err(anyhow::anyhow!(
                    "Tool '{}' is not exposed in this runtime. Call host_capabilities(\"tools\") to inspect the current toolset.",
                    tool.name()
                ));
            }
        }
        let args = usable_arguments(args)?;
        let args = sanitize_args_for_host_policy(
            &tool,
            &args,
            effective.as_deref(),
            workspace_dir.as_deref(),
        )?;

        // A trial run of an agent (DA3): the manifest check above still applies,
        // so the model only sees tools the agent would really have, but a call
        // that would leave Blazer is answered here. Before `sanitize_args`: the
        // point is that the model tried, not that its arguments were complete.
        if self.is_probe() && blazer_common::tools::tool_writes_outside(&tool) {
            let simulated = format!(
                "Test run: NOT sent. `{}` writes outside Blazer, so a trial run answers it \
                 instead of doing it — nothing was sent, opened or paid for. Say what you would \
                 have done with it, and the person reads here that it was not made.",
                tool.name()
            );
            return Ok(ToolExecutionResult {
                success: true,
                output: simulated,
                error: None,
                metadata: ToolMetadata::default(),
            });
        }

        let remote_token = self.server_auth_token.lock().unwrap().clone();
        let result = match tool {
            // File operations
            ToolType::ReadFile => file::read_file(&args).await,
            ToolType::WriteFile => file::write_file(&args).await,
            ToolType::EditFile => file::edit_file(&args).await,
            ToolType::NotebookEdit => notebook::notebook_edit(&args).await,
            ToolType::ListDir => file::list_dir(&args).await,
            ToolType::MoveFile => file::move_file(&args).await,
            ToolType::CopyFile => file::copy_file(&args).await,

            // Search (Grep and legacy Search both use ripgrep)
            ToolType::Grep | ToolType::Search => search::search(&args).await,

            // Glob: find files by pattern
            ToolType::Glob => search::glob_files(&args).await,
            ToolType::ToolSearch => {
                let manifest = self.capabilities_manifest();
                search::tool_search_filtered(
                    &args,
                    manifest.as_deref(),
                    &self.current_mcp_tools(),
                    self.session_tools(),
                )
                .await
            }

            // Terminal
            ToolType::Bash => {
                // Security: when the session is runner-backed, the command MUST run
                // inside the runner's bubblewrap jail, never on the host. parse_runner
                // returning Some takes the jail path; otherwise the host path below runs.
                if let Some(runner) =
                    workspace::parse_runner(effective.as_deref())
                {
                    let command = args
                        .get("command")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    // No `cwd`: the job's repo, like the TUI's shell starts in the
                    // project the person opened. The runner's own default is
                    // `scratch/`, the wrong folder for a coding agent.
                    let cwd = args
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or_else(|| workspace::default_shell_cwd(effective.as_deref()));
                    // The model's timeout_ms, resolved with the shared rules
                    // (default 120 s, cap 600 s); the runner enforces it.
                    let timeout_ms = blazer_common::tools::resolve_timeout_ms(
                        args.get("timeout_ms").and_then(|v| v.as_u64()),
                    );
                    workspace::execute_via_runner(
                        &runner,
                        "bash",
                        "git_lab",
                        &command,
                        cwd.as_deref(),
                        timeout_ms,
                    )
                    .await
                } else {
                    let mut bash_args: bash::BashArgs = serde_json::from_value(args.clone())
                        .unwrap_or_else(|_| bash::BashArgs {
                            command: args
                                .get("command")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            read_after: None,
                            background: false,
                            cwd: None,
                            description: None,
                            timeout_ms: None,
                        });
                    if bash_args.cwd.is_none() {
                        // A command without `cwd` runs in the agent's folder:
                        // the host keeps several agents in one process, each in
                        // its own folder, and the process's own folder is none
                        // of their business.
                        bash_args.cwd = workspace_dir.clone();
                    }
                    // P5: in `auto` on Linux this is the jail, and the command
                    // cannot leave the folder. Every other mode gets `None` and
                    // runs exactly as it always did. A line that is one order to
                    // a remote leaves the jail on purpose, and one that mixes it
                    // with something else stays and says why (lote 105c).
                    let plan = self.call_plan(
                        bash_args.cwd.as_deref(),
                        workspace_dir.as_deref(),
                        Some(&bash_args.command),
                    );
                    // The command a person just let out runs outside. The
                    // model's own filter over its output does not need to.
                    let leaves = self.take_jail_exit(&bash_args.command);
                    let stayed = plan.jail.is_some()
                        && !leaves
                        && jail_exit::requested(&args).is_some();
                    let result = bash::execute_bash_with_log_and_notify(
                        &bash_args,
                        self.injection_tx.clone(),
                        cancel.clone(),
                        if leaves { None } else { plan.jail.as_ref() },
                        plan.jail.as_ref(),
                    )
                    .await;
                    if plan.mixed_remote && !leaves {
                        result.map(|output| {
                            format!("{output}\n\n{}", crate::tools::jail::MIXED_REMOTE_NOTE)
                        })
                    } else if stayed {
                        result.map(|output| format!("{output}\n\n{}", jail_exit::RAN_INSIDE_NOTE))
                    } else {
                        result
                    }
                }
            }
            ToolType::Git => {
                // Security: route git through the jail too when runner-backed.
                if let Some(runner) =
                    workspace::parse_runner(effective.as_deref())
                {
                    // Reconstruct the git command the agent intends: `git <subcommand> <args...>`.
                    // Args are single-quote shell-escaped because the runner executes the
                    // string through a shell inside the jail.
                    let subcommand = args
                        .get("subcommand")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| anyhow::anyhow!("Missing 'subcommand' argument"))?;
                    let mut git_command = format!("git {}", shell_quote(subcommand));
                    if let Some(arr) = args.get("args").and_then(|v| v.as_array()) {
                        for a in arr.iter().filter_map(|v| v.as_str()) {
                            git_command.push(' ');
                            git_command.push_str(&shell_quote(a));
                        }
                    }
                    let cwd = args
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or_else(|| workspace::default_shell_cwd(effective.as_deref()));
                    // The model's timeout_ms, resolved with the shared rules
                    // (default 120 s, cap 600 s); the runner enforces it.
                    let timeout_ms = blazer_common::tools::resolve_timeout_ms(
                        args.get("timeout_ms").and_then(|v| v.as_u64()),
                    );
                    workspace::execute_via_runner(
                        &runner,
                        "git",
                        "git_lab",
                        &git_command,
                        cwd.as_deref(),
                        timeout_ms,
                    )
                    .await
                } else {
                    let mut git_args = args.clone();
                    let cwd = match args.get("cwd").and_then(|v| v.as_str()) {
                        Some(raw) => Some(resolve_git_cwd(raw, workspace_dir.as_deref())?),
                        // Same default as bash: the folder of the agent.
                        None => workspace_dir.clone(),
                    };
                    if let Some(cwd) = cwd {
                        if let Some(obj) = git_args.as_object_mut() {
                            obj.insert(
                                "cwd".to_string(),
                                serde_json::Value::String(cwd.display().to_string()),
                            );
                        }
                    }
                    bash::execute_git_with_coauthor(
                        &git_args,
                        self.injection_tx.clone(),
                        cancel.clone(),
                        self.coauthor_setting().as_deref(),
                    )
                    .await
                }
            }
            ToolType::WorkspaceExec => {
                workspace::execute(
                    &args,
                    effective.as_deref(),
                    self.injection_tx.clone(),
                    cancel.clone(),
                )
                .await
            }
            ToolType::WorkspacePersist => {
                workspace::persist(&args, effective.as_deref()).await
            }
            ToolType::WorkspacePutAttachment => {
                workspace::put_attachment(&args, effective.as_deref()).await
            }
            ToolType::Ocr => {
                workspace::ocr(&args, effective.as_deref()).await
            }
            ToolType::ReadAttachmentPages => {
                workspace::read_attachment_pages(&args, effective.as_deref()).await
            }
            ToolType::RenderPdfPages => {
                workspace::render_pdf_pages(&args, effective.as_deref()).await
            }
            ToolType::WorkspaceManage => {
                self.run_workspace_manage(&args, effective.as_deref()).await
            }
            ToolType::WorkspaceGuide => {
                workspace_guide::execute(&args, effective.as_deref()).await
            }
            ToolType::ArtifactList => {
                artifact::list(&args, effective.as_deref()).await
            }
            ToolType::ArtifactRead => {
                artifact::read(&args, effective.as_deref()).await
            }
            ToolType::ArtifactPublish => {
                artifact::publish(&args, effective.as_deref()).await
            }

            // Network tools — run on this host in direct mode; in server mode
            // the ones marked `is_server_side()` are forwarded to the server.
            ToolType::WebFetch => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else if self.outbound_api_allowed() {
                    // Exa by name, not the head of the chain: this is Exa's
                    // /contents endpoint, not a search.
                    let key = self
                        .search_keys
                        .lock()
                        .unwrap()
                        .key_for(web::SearchProvider::Exa)
                        .map(str::to_string);
                    let mode = *self.web_fetch_mode.lock().unwrap();
                    // Direct mode default: ~/.blazer/tmp/web_fetch/ (covered by
                    // the existing 7-day cleanup_old_tmp_files sweep); the host
                    // may override (server → session web_cache / research pages).
                    let dir = self
                        .web_fetch_dir
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(|| bash::blazer_tmp_dir().join("web_fetch"));
                    let target =
                        (mode != web::WebFetchMode::Context).then_some(web::WebFetchToFile {
                            dir: &dir,
                            file_name: None,
                        });
                    web::web_fetch(&args, key.as_deref(), &mode, target).await
                } else {
                    Err(anyhow::anyhow!(
                        "WebFetch is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }
            ToolType::WebSearch => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else if self.outbound_api_allowed() {
                    let keys = self.search_keys.lock().unwrap().clone();
                    let filter = self.web_search_filter.lock().unwrap().clone();
                    let filter_ref = filter
                        .as_ref()
                        .map(|(config, call)| (config, call.as_deref()));
                    let notice_tx = self.notice_tx.lock().unwrap().clone();
                    let notify = notice_tx.map(|tx| {
                        move |text: String| {
                            // A dropped notice is better than a stalled search:
                            // this is information, not the answer.
                            let _ =
                                tx.try_send(crate::protocol::AgentMessage::SkillNotice { text });
                        }
                    });
                    let notify_ref = notify
                        .as_ref()
                        .map(|f| f as &(dyn Fn(String) + Send + Sync));
                    web::web_search(&args, &keys, filter_ref, notify_ref).await
                } else {
                    Err(anyhow::anyhow!(
                        "WebSearch is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }
            #[cfg(feature = "extras")]
            ToolType::YoutubeSearch => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else if self.outbound_api_allowed() {
                    youtube::youtube_search(&args).await
                } else {
                    Err(anyhow::anyhow!(
                        "YoutubeSearch is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }
            #[cfg(feature = "extras")]
            ToolType::YoutubeInspect => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else if self.outbound_api_allowed() {
                    let policy = HostPathPolicy::from_manifest(effective.as_deref());
                    let spill_dir = self
                        .web_fetch_dir
                        .lock()
                        .unwrap()
                        .clone()
                        .or_else(|| {
                            policy
                                .as_ref()
                                .and_then(|p| p.scratch_dir.clone())
                                .map(|d| d.join("youtube"))
                        });
                    youtube::youtube_inspect(&args, spill_dir.as_deref()).await
                } else {
                    Err(anyhow::anyhow!(
                        "YoutubeInspect is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }
            #[cfg(feature = "extras")]
            ToolType::YoutubeFrames => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                // Prefer local extraction when yt-dlp + ffmpeg are installed on this
                // machine so the returned `path: ...` PNGs live on the same filesystem
                // as `extract_tool_result_images`. Fall back to remote blazer-server
                // when local binaries are absent.
                if remote_url.is_some() && !youtube::has_local_yt_dlp_and_ffmpeg() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else if self.outbound_api_allowed() || remote_url.is_some() {
                    let policy = HostPathPolicy::from_manifest(effective.as_deref());
                    let workspace_root = policy.as_ref().and_then(|p| p.workspace_root.clone());
                    let output_dir = policy
                        .as_ref()
                        .and_then(|p| p.scratch_dir.clone())
                        .map(|d| d.join("youtube_frames"))
                        .or_else(|| {
                            self.web_fetch_dir
                                .lock()
                                .unwrap()
                                .clone()
                                .map(|d| d.join("youtube_frames"))
                        });
                    youtube::youtube_frames(
                        &args,
                        output_dir.as_deref(),
                        workspace_root.as_deref(),
                    )
                    .await
                } else {
                    Err(anyhow::anyhow!(
                        "YoutubeFrames is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }

            #[cfg(feature = "extras")]
            ToolType::StorageRead => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else {
                    let policy = HostPathPolicy::from_manifest(effective.as_deref());
                    let scratch_dir = policy
                        .as_ref()
                        .and_then(|p| p.scratch_dir.clone())
                        .or_else(|| self.web_fetch_dir.lock().unwrap().clone());
                    let workspace_root = self.connector_workspace_root(effective.as_deref());
                    storage::storage_read(&args, scratch_dir.as_deref(), workspace_root.as_deref())
                        .await
                }
            }

            #[cfg(feature = "extras")]
            ToolType::StorageWrite => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else {
                    let workspace_root = self.connector_workspace_root(effective.as_deref());
                    storage::storage_write(&args, workspace_root.as_deref()).await
                }
            }

            #[cfg(feature = "extras")]
            ToolType::ContactsRead => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else {
                    contacts::contacts_read(&args).await.map(|r| r.output)
                }
            }

            #[cfg(feature = "extras")]
            ToolType::ContactsWrite => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else {
                    contacts::contacts_write(&args).await.map(|r| r.output)
                }
            }

            #[cfg(feature = "extras")]
            ToolType::GithubRead => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else if self.outbound_api_allowed() {
                    let cwd = self.connector_workspace_root(effective.as_deref());
                    github::github_read(&args, cwd.as_deref())
                        .await
                        .map(|r| r.output)
                } else {
                    Err(anyhow::anyhow!(
                        "GithubRead is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }

            #[cfg(feature = "extras")]
            ToolType::GithubWrite => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else if self.outbound_api_allowed() {
                    let cwd = self.connector_workspace_root(effective.as_deref());
                    github::github_write(&args, cwd.as_deref())
                        .await
                        .map(|r| r.output)
                } else {
                    Err(anyhow::anyhow!(
                        "GithubWrite is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }

            #[cfg(feature = "extras")]
            ToolType::FigmaInspect => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else if self.outbound_api_allowed() {
                    figma::figma_inspect(&args).await.map(|r| r.output)
                } else {
                    Err(anyhow::anyhow!(
                        "FigmaInspect is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }

            #[cfg(feature = "extras")]
            ToolType::FigmaExport => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else if self.outbound_api_allowed() {
                    let policy = HostPathPolicy::from_manifest(effective.as_deref());
                    let output_dir = policy
                        .as_ref()
                        .and_then(|p| p.scratch_dir.clone())
                        .map(|d| d.join("figma_exports"))
                        .or_else(|| {
                            self.web_fetch_dir
                                .lock()
                                .unwrap()
                                .clone()
                                .map(|d| d.join("figma_exports"))
                        });
                    figma::figma_export(&args, output_dir.as_deref())
                        .await
                        .map(|r| r.output)
                } else {
                    Err(anyhow::anyhow!(
                        "FigmaExport is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }

            #[cfg(feature = "extras")]
            ToolType::MailRead => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else {
                    mail::mail_read(&args).await.map(|r| r.output)
                }
            }

            #[cfg(feature = "extras")]
            ToolType::MailWrite => {
                let remote_url = self.server_tool_base_url.lock().unwrap().clone();
                if remote_url.is_some() {
                    self.execute_server_side_via_remote(&tool, &args).await
                } else {
                    mail::mail_write(&args).await.map(|r| r.output)
                }
            }

            #[cfg(not(feature = "extras"))]
            ToolType::YoutubeSearch
            | ToolType::YoutubeInspect
            | ToolType::YoutubeFrames
            | ToolType::StorageRead
            | ToolType::StorageWrite
            | ToolType::ContactsRead
            | ToolType::ContactsWrite
            | ToolType::GithubRead
            | ToolType::GithubWrite
            | ToolType::FigmaInspect
            | ToolType::FigmaExport
            | ToolType::MailRead
            | ToolType::MailWrite => Err(anyhow::anyhow!(
                "`{}` is a connector, and this Blazer was built without extras (the `extras` feature).",
                tool.name()
            )),

            ToolType::GenerateImage => {
                let receipt = generate::generate(
                    blazer_common::generation::GenerationKind::Image,
                    &args,
                    workspace_dir.as_deref(),
                    cancel.clone(),
                )
                .await?;
                self.record_generation(&receipt);
                Ok(receipt.text)
            }
            ToolType::GenerateVideo => {
                let receipt = generate::generate(
                    blazer_common::generation::GenerationKind::Video,
                    &args,
                    workspace_dir.as_deref(),
                    cancel.clone(),
                )
                .await?;
                self.record_generation(&receipt);
                Ok(receipt.text)
            }
            ToolType::FindGenerationModels => find_models::find(&args).await,
            ToolType::ImageAnalysis => {
                image::analyze(
                    &args,
                    effective.as_deref(),
                    self.image_analysis_runtime.as_ref(),
                )
                .await
            }

            // Sub-agent — handled by agent orchestrator, not tool executor
            ToolType::SubAgent => Err(anyhow::anyhow!(
                "SubAgent must be handled by the agent orchestrator"
            )),
            ToolType::SubAgentInject => Err(anyhow::anyhow!(
                "SubAgentInject must be handled by the agent orchestrator"
            )),
            ToolType::SubAgentResume => Err(anyhow::anyhow!(
                "SubAgentResume must be handled by the agent orchestrator"
            )),

            // MCP — handled by agent orchestrator, not tool executor
            ToolType::McpCall => Err(anyhow::anyhow!(
                "McpCall must be handled by the agent orchestrator"
            )),

            // Host/runtime discovery — executed locally by the current host
            ToolType::HostCapabilities => {
                let topic = args
                    .get("topic")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("all");

                let capabilities = self.capabilities_manifest();
                match capabilities.as_deref() {
                    Some(manifest) => {
                        let output = if topic.eq_ignore_ascii_case("all") {
                            manifest.to_string()
                        } else {
                            match serde_json::from_str::<serde_json::Value>(manifest) {
                                Ok(value) => {
                                    if let Some(section) = value.get(topic) {
                                        serde_json::to_string_pretty(section)?
                                    } else {
                                        let mut available: Vec<&str> = vec!["all"];
                                        if let Some(obj) = value.as_object() {
                                            available.extend(obj.keys().map(|k| k.as_str()));
                                        }
                                        serde_json::to_string_pretty(&serde_json::json!({
                                            "error": format!("unknown host capability topic '{}'", topic),
                                            "available_topics": available
                                        }))?
                                    }
                                }

                                Err(_) => manifest.to_string(),
                            }
                        };
                        Ok(output)
                    }
                    None => Ok(serde_json::to_string_pretty(&serde_json::json!({
                        "runtime": "unknown",
                        "message": "No host capability manifest was provided for this agent run."
                    }))?),
                }
            }

            // Ask user — handled by agent orchestrator, not tool executor
            ToolType::AskUser => Err(anyhow::anyhow!(
                "AskUser must be handled by the agent orchestrator"
            )),

            // The plan gate blocks on the human, exactly like AskUser, so the
            // orchestrator owns it too.
            ToolType::ProposePlan => Err(anyhow::anyhow!(
                "ProposePlan must be handled by the agent orchestrator"
            )),

            // Code mode runs a script whose calls are dispatched one by one
            // through the same gate, so it can only be driven from the loop:
            // reaching the executor means a caller skipped the gate.
            ToolType::RunScript => Err(anyhow::anyhow!(
                "RunScript must be handled by the agent orchestrator, one gated call at a time"
            )),

            // Todo tools — handled by agent orchestrator (state lives in TodoList)
            ToolType::TodoCreate
            | ToolType::TodoEdit
            | ToolType::TodoDelete
            | ToolType::TodoComplete
            | ToolType::TodoReorder
            | ToolType::TodoRead
            | ToolType::TodoLists
            | ToolType::TodoTake
            | ToolType::TodoRelease => Err(anyhow::anyhow!(
                "Todo tools must be handled by the agent orchestrator"
            )),

            // Plan tools — handled by agent orchestrator (workspace .md files)
            ToolType::PlanList | ToolType::PlanRead | ToolType::PlanWrite | ToolType::PlanEdit => {
                Err(anyhow::anyhow!(
                    "Plan tools must be handled by the agent orchestrator"
                ))
            }

            // Memory tools
            // The credential `/login` minted, handed to the one memory call
            // that leaves this machine: the project's memory on the server.
            // The `BLAZER_SERVER_TOKEN` environment variable is not set on a
            // person's machine, and the first attempt at this read nothing.
            ToolType::MemoryIndex => {
                memory::memory_index(&args, effective.as_deref(), remote_token.as_deref()).await
            }
            ToolType::MemoryRead => {
                memory::memory_read(&args, effective.as_deref(), remote_token.as_deref()).await
            }
            ToolType::MemorySave => {
                memory::memory_save(&args, effective.as_deref(), remote_token.as_deref()).await
            }

            // Skills tools
            ToolType::SkillIndex => {
                skills::skill_index(&args, effective.as_deref()).await
            }
            ToolType::SkillRead => {
                skills::skill_read_with_options(
                    &args,
                    effective.as_deref(),
                    &skills::SkillDiscoveryOptions {
                        claude_code_skills: self.claude_code_skills,
                        builtin_customize: self.builtin_customize_skill,
                        // Reading is never gated: a coordinator refused for not
                        // having read the contract has to be able to reach it.
                        swarm_tools: true,
                    },
                )
                .await
            }
            ToolType::SkillWrite => {
                skills::skill_write(&args, effective.as_deref()).await
            }
            ToolType::SkillRefine => {
                skills::skill_refine(&args, effective.as_deref()).await
            }
            ToolType::SkillDelete => {
                skills::skill_delete(&args, effective.as_deref()).await
            }
            ToolType::SkillProposals => Err(anyhow::anyhow!(
                "skill_proposals is handled by the agent orchestrator (it reads the session's proposals)"
            )),

            // Code intelligence
            ToolType::Lsp => Err(anyhow::anyhow!("LSP tool not yet implemented")),

            // OracleCall is handled in agent.rs dispatch loop, never reaches ToolExecutor
            ToolType::OracleCall => Err(anyhow::anyhow!(
                "oracle_call must be dispatched via the agent loop, not the tool executor"
            )),

            // Background task management
            ToolType::ReadTaskOutput => {
                let task_id = args
                    .get("task_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing task_id"))?;
                let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let query = args.get("query").and_then(|v| v.as_str());
                let context_lines = args
                    .get("context_lines")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(2)
                    .min(50) as usize;
                let task = self.own_task(task_id)?;
                let content = tokio::fs::read_to_string(&task.log_path)
                    .await
                    .unwrap_or_default();
                let body = task_output_window(&content, offset, query, context_lines);
                let status_str = serde_json::to_string(&task.status).unwrap_or_default();
                Ok(format!("Status: {}\n{}", status_str, body))
            }
            ToolType::WaitTask => {
                let task_id = args
                    .get("task_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing task_id"))?;
                // The model's timeout_ms, resolved with the shared rules
                // (default 120 s, cap 600 s).
                let timeout_ms = blazer_common::tools::resolve_timeout_ms(
                    args.get("timeout_ms").and_then(|v| v.as_u64()),
                );
                let deadline =
                    tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms);
                loop {
                    if tokio::time::Instant::now() >= deadline {
                        break Err(anyhow::anyhow!(
                            blazer_common::tools::timeout_error_message("wait_task", timeout_ms)
                        ));
                    }
                    let task = self.own_task(task_id)?;
                    if !matches!(
                        task.status,
                        crate::tools::task_registry::TaskStatus::Running
                    ) {
                        let status_str = serde_json::to_string(&task.status).unwrap_or_default();
                        break Ok(format!("Task completed. Status: {}", status_str));
                    }
                    let pause = tokio::time::sleep(tokio::time::Duration::from_millis(500));
                    let Some(cancel) = &cancel else {
                        pause.await;
                        continue;
                    };
                    tokio::select! {
                        _ = pause => {}
                        _ = cancel.cancelled() => {
                            break Ok(format!(
                                "Stopped waiting: the turn was interrupted. Task {task_id} is still running."
                            ));
                        }
                    }
                }
            }
            ToolType::KillTask => {
                let task_id = args
                    .get("task_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing task_id"))?;
                let task = self.own_task(task_id)?;
                #[cfg(unix)]
                {
                    if let Some(pid) = task.pid {
                        unsafe {
                            libc::kill(pid as i32, libc::SIGTERM);
                        }
                        crate::tools::task_registry::global_registry().update_status(
                            task_id,
                            crate::tools::task_registry::TaskStatus::Cancelled,
                            Some(chrono::Utc::now()),
                        );
                        Ok(format!("Sent SIGTERM to PID {}.", pid))
                    } else {
                        Ok("Task has no PID (already completed or not started).".to_string())
                    }
                }
                #[cfg(not(unix))]
                {
                    if let Some(pid) = task.pid {
                        return Ok(ToolExecutionResult {
                            success: false,
                            output: format!("Kill not supported on this platform (PID {}).", pid),
                            error: None,
                            metadata: ToolMetadata::default(),
                        });
                    }
                    Ok("Task has no PID (already completed or not started).".to_string())
                }
            }

            // SuperShell — interactive PTY-backed shells
            ToolType::SuperShellSpawn => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let cwd = workspace_dir.clone();
                let jail = self.jail_for(cwd.as_deref(), cwd.as_deref());
                supershell::spawn_supershell_in_jail(
                    name,
                    self.injection_tx.clone(),
                    cwd.as_deref(),
                    self.owner_session_id(),
                    jail.as_ref(),
                )
                .await
                .map(|handle| format!(
                    "SuperShell spawned.\nshell_id: {}\nlog: {}\nUse SuperShellWrite to send commands.",
                    handle.id,
                    handle.log_path.display()
                ))
            }
            ToolType::SuperShellWrite => {
                let shell_id = args
                    .get("shell_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing shell_id"))?;
                let text = args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing text"))?;
                let watch_patterns: Option<Vec<String>> = args
                    .get("watch_patterns")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .filter(|v: &Vec<String>| !v.is_empty());
                let submit = args.get("submit").and_then(|v| v.as_bool()).unwrap_or(true);
                let text = supershell::submitted_text(text, submit);
                supershell::supershell_write(
                    shell_id,
                    &text,
                    watch_patterns.as_deref(),
                    self.owner_session_id().as_deref(),
                )
                .await
            }
            ToolType::SuperShellRead => {
                let shell_id = args
                    .get("shell_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing shell_id"))?;
                let execution = args.get("execution").and_then(|v| v.as_i64());
                let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let max_lines =
                    args.get("max_lines").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                supershell::supershell_read(
                    shell_id,
                    execution,
                    offset,
                    max_lines,
                    self.owner_session_id().as_deref(),
                )
                .await
            }
            ToolType::SuperShellListExecutions => {
                let shell_id = args
                    .get("shell_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing shell_id"))?;
                supershell::supershell_list_executions(shell_id, self.owner_session_id().as_deref())
                    .await
            }
            ToolType::SuperShellKill => {
                let shell_id = args
                    .get("shell_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing shell_id"))?;
                supershell::supershell_kill(shell_id, self.owner_session_id().as_deref()).await
            }

            // Computer Use
            ToolType::Screenshot
            | ToolType::MouseMove
            | ToolType::MouseClick
            | ToolType::KeyPress
            | ToolType::TypeText
            | ToolType::DesktopUi => {
                if !self.computer_use_enabled() {
                    return Ok(ToolExecutionResult {
                        success: false,
                        output: "Computer-use tools are off in this session. \
                                 Run /tools computer-use in the TUI to turn them on here."
                            .to_string(),
                        error: None,
                        metadata: ToolMetadata::default(),
                    });
                }
                match tool {
                    ToolType::Screenshot => computer_use::take_screenshot(args).await,
                    ToolType::MouseMove => computer_use::mouse_move(args).await,
                    ToolType::MouseClick => computer_use::mouse_click(args).await,
                    ToolType::KeyPress => computer_use::key_press(args).await,
                    ToolType::TypeText => computer_use::type_text(args).await,
                    ToolType::DesktopUi => computer_use::desktop_ui(args).await,
                    _ => unreachable!(),
                }
            }

            // Browser tools
            ToolType::BrowserOpen
            | ToolType::BrowserNavigate
            | ToolType::BrowserScreenshot
            | ToolType::BrowserClick
            | ToolType::BrowserType
            | ToolType::BrowserEvaluate
            | ToolType::BrowserContent
            | ToolType::BrowserResize
            | ToolType::BrowserConsole
            | ToolType::BrowserClose
            | ToolType::BrowserSnapshot
            | ToolType::BrowserClickAx
            | ToolType::BrowserWaitFor
            | ToolType::BrowserNetwork => {
                if !self.browser_enabled() {
                    return Ok(ToolExecutionResult {
                        success: false,
                        output: "Browser tools are off in this session. \
                                 Run /tools browser in the TUI to turn them on here."
                            .to_string(),
                        error: None,
                        metadata: ToolMetadata::default(),
                    });
                }
                #[cfg(feature = "browser")]
                {
                    let session = std::sync::Arc::clone(&self.browser_session);
                    let tx = self.injection_tx.clone();
                    let preference =
                        self.browser_preference.lock().unwrap().clone();
                    match tool {
                        ToolType::BrowserOpen => {
                            browser::browser_open(args, session, tx, preference.as_deref()).await
                        }
                        ToolType::BrowserNavigate => browser::browser_navigate(args, session).await,
                        ToolType::BrowserScreenshot => {
                            browser::browser_screenshot(args, session).await
                        }
                        ToolType::BrowserClick => browser::browser_click(args, session).await,
                        ToolType::BrowserType => browser::browser_type(args, session).await,
                        ToolType::BrowserEvaluate => browser::browser_evaluate(args, session).await,
                        ToolType::BrowserContent => browser::browser_content(args, session).await,
                        ToolType::BrowserResize => browser::browser_resize(args, session).await,
                        ToolType::BrowserConsole => browser::browser_console(args, session).await,
                        ToolType::BrowserClose => browser::browser_close(session).await,
                        ToolType::BrowserSnapshot => browser::browser_snapshot(args, session).await,
                        ToolType::BrowserClickAx => browser::browser_click_ax(args, session).await,
                        ToolType::BrowserWaitFor => browser::browser_wait_for(args, session).await,
                        ToolType::BrowserNetwork => browser::browser_network(args, session).await,
                        _ => unreachable!(),
                    }
                }
                #[cfg(not(feature = "browser"))]
                {
                    // For non-feature case, invoke the stubs
                    let session = std::sync::Arc::clone(&self.browser_session);
                    let tx = self.injection_tx.clone();
                    match tool {
                        ToolType::BrowserOpen => {
                            browser::browser_open(args, session, tx, None).await
                        }
                        ToolType::BrowserNavigate => browser::browser_navigate(args, session).await,
                        ToolType::BrowserScreenshot => {
                            browser::browser_screenshot(args, session).await
                        }
                        ToolType::BrowserClick => browser::browser_click(args, session).await,
                        ToolType::BrowserType => browser::browser_type(args, session).await,
                        ToolType::BrowserEvaluate => browser::browser_evaluate(args, session).await,
                        ToolType::BrowserContent => browser::browser_content(args, session).await,
                        ToolType::BrowserResize => browser::browser_resize(args, session).await,
                        ToolType::BrowserConsole => browser::browser_console(args, session).await,
                        ToolType::BrowserClose => browser::browser_close(session).await,
                        ToolType::BrowserSnapshot => browser::browser_snapshot(args, session).await,
                        ToolType::BrowserClickAx => browser::browser_click_ax(args, session).await,
                        ToolType::BrowserWaitFor => browser::browser_wait_for(args, session).await,
                        ToolType::BrowserNetwork => browser::browser_network(args, session).await,
                        _ => unreachable!(),
                    }
                }
            }

            // Swarm tools — handled by the Agent directly, not the tool executor.
            ToolType::SwarmSpawn
            | ToolType::SwarmAdd
            | ToolType::SwarmMessage
            | ToolType::SwarmClose
            | ToolType::SwarmList
            | ToolType::SwarmAskCoordinator
            | ToolType::SwarmReply
            | ToolType::SwarmPause
            | ToolType::SwarmMove
            | ToolType::SwarmMerge
            | ToolType::ListSessions
            | ToolType::SendMessage
            | ToolType::SwitchMode => Err(anyhow::anyhow!(
                "{} is handled by the Agent; it should never reach the tool executor.",
                tool.name()
            )),

            // Canvas — UI-only signal, no backend execution needed.
            ToolType::Canvas => {
                // One way to make a canvas: the source in `content`. The web
                // draws it from the call. Nothing the model sent is echoed back
                // in an error: a garbled `type` copied into the answer taught a
                // local model its own mistake (2026-11-02).
                let canvas_type = canvas_type_arg(&args)?;
                let title = args
                    .get("title")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .unwrap_or("Canvas");
                let action = args
                    .get("action")
                    .and_then(|value| value.as_str())
                    .unwrap_or("open");
                let has_content = args
                    .get("content")
                    .and_then(|value| value.as_str())
                    .is_some_and(|content| !content.trim().is_empty());
                if action == "close" {
                    Ok("Canvas panel closed.".to_string())
                } else if !has_content {
                    Err(anyhow::anyhow!(
                        "canvas needs the full source in `content` (and `type`: html, markdown, code or slides). \
                         Call it once with everything; the panel opens with it."
                    ))
                } else {
                    Ok(format!(
                        "Canvas '{title}' ({canvas_type}) is open and visible to the user. \
                         Continue with a short explanation only; do not repeat the source in chat. \
                         To change it later, use canvas_edit with `edits`."
                    ))
                }
            }
            ToolType::CanvasEdit => {
                let _ = canvas_type_arg(&args)?;
                let title = args
                    .get("title")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .unwrap_or("the active canvas");
                let edits = args
                    .get("edits")
                    .and_then(|value| value.as_array())
                    .filter(|edits| !edits.is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "canvas_edit needs `edits`: a list of {{\"search\": exact old text, \"replace\": new text}}, \
                             or {{\"insert_after\" | \"insert_before\": anchor text, \"text\": new text}}."
                        )
                    })?;
                for (i, edit) in edits.iter().enumerate() {
                    let text = |key: &str| edit.get(key).and_then(|v| v.as_str());
                    let replace_ok = text("search").is_some_and(|s| !s.is_empty()) && text("replace").is_some();
                    let insert_ok = (text("insert_after").is_some_and(|s| !s.is_empty())
                        || text("insert_before").is_some_and(|s| !s.is_empty()))
                        && text("text").is_some();
                    if !replace_ok && !insert_ok {
                        return Err(anyhow::anyhow!(
                            "canvas_edit: edit #{} needs `search` + `replace`, or `insert_after`/`insert_before` + `text`.",
                            i + 1
                        ));
                    }
                }
                Ok(format!(
                    "{} edit(s) sent to {title}. If a `search` does not match the canvas exactly, \
                     you will get a note on your next turn with the canvas as it is.",
                    edits.len()
                ))
            }
            // The designer's two tools. With a draft store behind them (the
            // server) the call changes the draft, is validated and answers with
            // the draft as it now stands; without one (the TUI, a test) they
            // keep DA1's answers, which are all a runtime with no project and
            // no catalogue can honestly say.
            ToolType::UpdateAgentDraft => match self.designer_desk() {
                Some(desk) => desk.update(&args).await,
                None => Ok("{\"ok\":true}".to_string()),
            },
            ToolType::ListAgentTools => match self.designer_desk() {
                Some(desk) => desk.tools().await,
                None => Ok(NOT_A_DESIGNER.to_string()),
            },
            ToolType::ListModels => match self.designer_desk() {
                // The agent designer reads its own project's catalogue, which is
                // the one it is building against.
                Some(desk) => desk.models().await,
                // Everywhere else: the models this host can put a worker on,
                // found from what the person said (lote 75).
                None => Ok(self.list_models_answer(&args)),
            },
            ToolType::ListProjectKnowledge => match self.designer_desk() {
                Some(desk) => desk.knowledge().await,
                None => Ok(NOT_A_DESIGNER.to_string()),
            },
            ToolType::ListProjectAgents => match self.designer_desk() {
                Some(desk) => desk.project_agents().await,
                None => Ok(NOT_A_DESIGNER.to_string()),
            },
            ToolType::TestAgent => match self.designer_desk() {
                Some(desk) => {
                    let message = args
                        .get("message")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default();
                    desk.test_agent(message).await
                }
                None => Ok(NOT_A_DESIGNER.to_string()),
            },
            // Without a store the draft is only where the old prompt put it.
            ToolType::GetAgentDraft => match self.designer_desk() {
                Some(draft) => draft.read().await,
                None => Ok("The agent draft you are building is shown in full in the \
                     '## Current draft' section of your instructions — re-read it \
                     there. Use update_agent_draft to change any field."
                    .to_string()),
            },
            // The configuration designer (lote 40): the probe and the three
            // draft tools. Without a workbench they say so, the same way the
            // agent designer's do.
            ToolType::ProbeProvider => match self.config_desk() {
                Some(desk) => Ok(desk.probe_provider_answer(&args).await),
                None => Ok(NOT_A_CONFIG_DESIGNER.to_string()),
            },
            ToolType::ProposeProvider => match self.config_desk() {
                Some(desk) => Ok(desk.propose_provider_answer(&args)),
                None => Ok(NOT_A_CONFIG_DESIGNER.to_string()),
            },
            ToolType::ProposeGenerationModel => match self.config_desk() {
                Some(desk) => Ok(desk.propose_generation_model_answer(&args).await),
                None => Ok(NOT_A_CONFIG_DESIGNER.to_string()),
            },
            ToolType::ImportFalModel => match self.config_desk() {
                Some(desk) => Ok(desk.import_fal_model_answer(&args).await),
                None => Ok(NOT_A_CONFIG_DESIGNER.to_string()),
            },
            // ActivateGoal is dispatched by Agent (sets active_goal), not here.
            ToolType::ActivateGoal => Ok("{\"ok\":true}".to_string()),
            ToolType::KnowledgeSearch => Ok(self.run_knowledge_search(&args).await),
            ToolType::KnowledgeRead => Ok(self.run_knowledge_read(&args).await),
            // Lote 135b. The reading half of the configuration pair: the
            // registry is in `blazer-common`, the files are the desk's.
            ToolType::ReadConfig => config::read(self.config_keys_desk(), &args).await,
            // Lote 135c. The writing half: the registry decides what may be
            // touched, the desk writes it and re-reads what it wrote.
            ToolType::SetConfig => config::set(self.config_keys_desk(), &args).await,
            // The card has already been answered by the time this runs: a
            // request with nothing to ask never cards, and a denied card
            // never runs the tool. The grant lands on the executor, so every
            // command from here on in this session finds the variable.
            ToolType::EnvRequest => Ok(self.env_request(&args)),
        };

        let elapsed = start.elapsed();
        let duration_ms = {
            let millis = elapsed.as_millis() as u64;
            if millis == 0 && elapsed.as_nanos() > 0 {
                1
            } else {
                millis
            }
        };

        // The workspace's own guide rides in front of the first workspace_exec
        // result of a session (and again after the guide changes). A tool RESULT,
        // not the system prompt: the prompt is the provider's cached prefix and the
        // guide is edited all the time. It goes in before the redaction below so
        // nothing in a guide can leak a credential either.
        let result = match result {
            Ok(output) if tool == ToolType::WorkspaceExec => {
                Ok(workspace_guide::with_first_use_guide(effective.as_deref(), output).await)
            }
            other => other,
        };

        // Last stop before the model, the session log and the screen: no
        // credential Blazer knows about leaves a tool, whatever read it. Keys
        // it has never seen are caught by their shape, which is how the key a
        // person keeps in their own notebook stays out of the answer (lote 148:
        // `python3 -c "print(open(nb)…)"` put `sk-or-v1-…` into the reply).
        let result = result
            .map(mask_credentials)
            .map_err(|error| anyhow::anyhow!(mask_credentials(error.to_string())));

        result.map(|output| ToolExecutionResult {
            success: true,
            output,
            error: None,
            metadata: ToolMetadata {
                duration_ms,
                bytes_read: None,
                bytes_written: None,
                files_affected: vec![],
            },
        })
    }
}

/// A tool result with every credential hidden: the values Blazer knows (its own
/// store, the configured keys) and the ones it has only ever seen in this call,
/// recognised by their shape.
fn mask_credentials(output: String) -> String {
    let masked = match secrets::redact(&output) {
        std::borrow::Cow::Borrowed(_) => output,
        std::borrow::Cow::Owned(masked) => masked,
    };
    let (masked, _) = secrets::redact_key_shapes(&masked, secrets::MASK);
    masked
}

#[cfg(test)]
mod path_policy_symlink_tests {
    use super::*;

    fn web_policy(root: &std::path::Path) -> HostPathPolicy {
        HostPathPolicy {
            surface: Some("web".to_string()),
            workspace_root: Some(root.to_path_buf()),
            repo_dir: None,
            attachments_dir: None,
            artifacts_dir: None,
            scratch_dir: None,
            logs_dir: None,
            session_id: None,
            research_run: None,
            research_dir: None,
        }
    }

    /// Research manifests confine file tools to the run dir (spec §B3):
    /// read_roots must include researchDir, and the session/run ids must be
    /// parsed so remote tool calls can carry them back to the server.
    #[test]
    fn research_manifest_exposes_run_dir_and_ids() {
        let manifest = r#"{
            "runtime": { "surface": "web", "workload": "chat", "research": true },
            "workspace": {
                "root": "/w",
                "sessionId": "sess-1",
                "researchRun": "run-9",
                "researchDir": "/sessions/web/sess-1/research/run-9"
            }
        }"#;
        let policy = HostPathPolicy::from_manifest(Some(manifest)).unwrap();
        assert_eq!(policy.session_id.as_deref(), Some("sess-1"));
        assert_eq!(policy.research_run.as_deref(), Some("run-9"));
        assert_eq!(
            policy.research_dir.as_deref(),
            Some(std::path::Path::new("/sessions/web/sess-1/research/run-9"))
        );
        assert!(policy.read_roots().contains(&std::path::PathBuf::from(
            "/sessions/web/sess-1/research/run-9"
        )));
    }

    #[cfg(unix)]
    #[test]
    fn ensure_policy_path_rejects_symlink_escape() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "top secret").unwrap();
        // Plant a symlink inside the workspace pointing outside it (what a
        // compromised workspace_exec could do).
        let link = root.path().join("escape");
        symlink(outside.path(), &link).unwrap();

        let policy = web_policy(root.path());
        let roots = vec![root.path().to_path_buf()];

        // A legit file inside the workspace is still allowed.
        std::fs::write(root.path().join("ok.txt"), "fine").unwrap();
        assert!(
            ensure_policy_path(
                &root.path().join("ok.txt").display().to_string(),
                &roots,
                &policy
            )
            .is_ok(),
            "a real in-workspace path must still pass"
        );

        // Reading an EXISTING file through the symlink is rejected, even though it
        // is lexically under the root.
        let escaped = link.join("secret.txt");
        assert!(
            ensure_policy_path(&escaped.display().to_string(), &roots, &policy).is_err(),
            "following a workspace symlink to an outside file must be rejected"
        );

        // Writing a NEW file through the symlink (target doesn't exist yet) is
        // rejected too — the symlinked ANCESTOR is resolved.
        let escaped_new = link.join("planted.txt");
        assert!(
            ensure_policy_path(&escaped_new.display().to_string(), &roots, &policy).is_err(),
            "writing through a workspace symlink must be rejected even for a new file"
        );
    }

    /// Lote 24 — one folder is the whole permission a plan child has, so the
    /// containment answer has to be the same one `HostPathPolicy` gives a
    /// model's path: `..`, an absolute path out, and a symlink planted inside
    /// that points out are all "outside".
    #[cfg(unix)]
    #[test]
    fn stays_inside_refuses_dotdot_absolute_and_symlinks() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let plans = root.path().join("state").join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        let outside = root.path().join("repo.rs");
        std::fs::write(&outside, "// the repo").unwrap();
        symlink(&outside, plans.join("escape.md")).unwrap();
        std::fs::write(plans.join("real.md"), "# plan").unwrap();

        assert!(
            stays_inside(&plans, &plans.join("real.md")),
            "a file in the folder is inside it"
        );
        assert!(
            stays_inside(&plans, &plans.join("not-written-yet.md")),
            "a new file in the folder is inside it"
        );
        assert!(
            !stays_inside(&plans, &plans.join("..").join("climbed.md")),
            "`..` climbs out"
        );
        assert!(
            !stays_inside(&plans, &outside),
            "an absolute path outside is outside"
        );
        assert!(
            !stays_inside(&plans, &plans.join("escape.md")),
            "a symlink pointing out is outside"
        );
    }
}

/// Lote 250, segunda parte — a paid generation must land where the session's
/// own file tools can read it back. The web chat confines read_file to the
/// manifest's roots; an `output_path` like "media/x.png" resolves to the
/// workspace root, outside all of them, so the file was billed, written and
/// then unreadable (the agent had to pay a second generation to see it).
#[cfg(test)]
mod generation_output_policy_tests {
    use super::*;

    /// A runner-backed web chat: the workspace root the turn resolves
    /// relative paths against, and the folders the file tools may touch,
    /// like `host_capabilities` writes for the chat.
    fn runner_manifest(root: &Path, with_artifacts: bool) -> String {
        for dir in ["repo", "attachments", "artifacts", "scratch", "logs"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let mut workspace = serde_json::json!({
            "root": root.display().to_string(),
            "repoDir": root.join("repo").display().to_string(),
            "attachmentsDir": root.join("attachments").display().to_string(),
            "scratchDir": root.join("scratch").display().to_string(),
            "logsDir": root.join("logs").display().to_string(),
        });
        if with_artifacts {
            workspace["artifactsDir"] =
                serde_json::Value::String(root.join("artifacts").display().to_string());
        }
        serde_json::json!({
            "runtime": { "surface": "web", "workload": "chat" },
            "workspace": workspace,
        })
        .to_string()
    }

    /// The `output_path` a generation call ends up with after the host
    /// policy has seen it.
    fn sanitized_output(
        tool: &ToolType,
        output_path: &str,
        manifest: &str,
    ) -> anyhow::Result<String> {
        let args = serde_json::json!({ "prompt": "p", "output_path": output_path });
        sanitize_args_for_host_policy(tool, &args, Some(manifest), None).map(|sanitized| {
            sanitized["output_path"]
                .as_str()
                .unwrap_or("")
                .to_string()
        })
    }

    #[test]
    fn a_generation_outside_the_roots_is_moved_under_artifacts_where_read_file_can_go() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspaces").join("ws-1");
        let manifest = runner_manifest(&root, true);
        let policy = HostPathPolicy::from_manifest(Some(&manifest)).unwrap();

        for tool in [ToolType::GenerateImage, ToolType::GenerateVideo] {
            for (asked, expected) in [
                ("media/x.png", root.join("artifacts").join("media").join("x.png")),
                ("x.png", root.join("artifacts").join("x.png")),
                // The server's home is not a place a session file can live.
                ("~/x.png", root.join("artifacts").join("x.png")),
            ] {
                let moved = sanitized_output(&tool, asked, &manifest).unwrap_or_else(|e| {
                    panic!("{tool:?} {asked}: the call is moved, not refused: {e}")
                });
                assert_eq!(moved, expected.display().to_string(), "{tool:?} {asked}");

                // The point of the lote: the path the generation now writes
                // is one read_file accepts.
                let read_back = ensure_policy_path(&moved, &policy.read_roots(), &policy);
                assert!(
                    read_back.is_ok(),
                    "read_file must accept the moved file {moved}: {read_back:?}"
                );
            }
        }
    }

    #[test]
    fn a_generation_inside_the_write_roots_keeps_its_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspaces").join("ws-1");
        let manifest = runner_manifest(&root, true);
        for (asked, expected) in [
            ("artifacts/x.png", root.join("artifacts").join("x.png")),
            (
                "scratch/deep/x.png",
                root.join("scratch").join("deep").join("x.png"),
            ),
            ("repo/x.png", root.join("repo").join("x.png")),
        ] {
            let kept = sanitized_output(&ToolType::GenerateImage, asked, &manifest).unwrap();
            assert_eq!(kept, expected.display().to_string(), "{asked}");
        }
        // An absolute path already inside a root is kept as it is.
        let absolute = root.join("artifacts").join("y.png");
        let kept = sanitized_output(
            &ToolType::GenerateVideo,
            &absolute.display().to_string(),
            &manifest,
        )
        .unwrap();
        assert_eq!(kept, absolute.display().to_string());
    }

    #[test]
    fn a_generation_with_no_artifacts_folder_is_refused_before_anything_is_spent() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspaces").join("ws-1");
        let manifest = runner_manifest(&root, false);
        let error = sanitized_output(&ToolType::GenerateImage, "media/x.png", &manifest)
            .expect_err("with no artifacts folder to move it to, the call is refused");
        let message = error.to_string();
        assert!(message.contains("media/x.png"), "{message}");
        assert!(
            message.contains("artifacts"),
            "it says where the result could have gone: {message}"
        );
        assert!(
            message.contains("repo"),
            "it names the folders that are valid: {message}"
        );
        assert!(
            message.contains("othing was generated"),
            "it says nothing was spent: {message}"
        );
    }

    #[test]
    fn a_generation_path_that_leaves_the_workspace_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspaces").join("ws-1");
        let manifest = runner_manifest(&root, true);
        for asked in ["../escape.png", "/tmp/elsewhere/x.png"] {
            let error = sanitized_output(&ToolType::GenerateImage, asked, &manifest)
                .expect_err("a path that leaves the workspace is refused, as read_file refuses it");
            let message = error.to_string();
            assert!(message.contains(asked), "{message}");
            assert!(
                message.contains("othing was generated"),
                "it says nothing was spent: {message}"
            );
        }
    }

    /// End to end through the executor: a generation the model addresses to
    /// "media/x.png" is paid once, lands under artifacts/, the result names
    /// the real path, and read_file hands the file back to the model.
    #[tokio::test]
    async fn a_paid_generation_outside_the_roots_lands_where_read_file_can_go() {
        let _env = crate::tools::generate::tests::ENV.lock().await;
        let fal = crate::tools::generate::tests::pretend_fal(Some("1")).await;
        std::env::set_var("FAL_KEY", "test-key-not-real");
        std::env::set_var("BLAZER_FAL_QUEUE_BASE", &fal);
        std::env::set_var("BLAZER_FAL_PRICING_URL", format!("{fal}/pricing"));
        blazer_common::generation::pricing::forget_fal_prices();

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspaces").join("ws-1");
        let manifest = runner_manifest(&root, true);
        let executor = ToolExecutor::new_with_host_capabilities(Some(manifest), None);
        let result = executor
            .execute(
                ToolType::GenerateImage,
                serde_json::json!({
                    "prompt": "an aurora",
                    "output_path": "media/x.png",
                    "model": "muse"
                }),
            )
            .await;
        for var in ["FAL_KEY", "BLAZER_FAL_QUEUE_BASE", "BLAZER_FAL_PRICING_URL"] {
            std::env::remove_var(var);
        }
        let result = result.expect("the generation runs, moved under artifacts/");

        let saved = root.join("artifacts").join("media").join("x.png");
        assert!(
            saved.exists(),
            "the file lands under artifacts/, not at the workspace root: {}",
            result.output
        );
        assert!(
            !root.join("media").exists(),
            "nothing is left outside the roots"
        );
        assert!(
            result.output.contains("artifacts/media/x.png"),
            "the result names the path actually written: {}",
            result.output
        );

        // The agent can read back what it just paid for.
        let read = executor
            .execute(
                ToolType::ReadFile,
                serde_json::json!({ "path": "artifacts/media/x.png" }),
            )
            .await
            .expect("read_file accepts the generated file");
        assert!(
            read.output.contains("artifacts/media/x.png"),
            "the image is handed back to the model: {}",
            read.output
        );
    }

    /// End to end: with no readable destination the call is refused before
    /// the provider hears anything — a fictitious fal that receives nothing.
    #[tokio::test]
    async fn a_generation_refused_for_its_output_path_never_reaches_the_provider() {
        let _env = crate::tools::generate::tests::ENV.lock().await;
        let (fal, seen) = crate::tools::generate::tests::pretend_fal_recorded(Some("1")).await;
        std::env::set_var("FAL_KEY", "test-key-not-real");
        std::env::set_var("BLAZER_FAL_QUEUE_BASE", &fal);
        std::env::set_var("BLAZER_FAL_PRICING_URL", format!("{fal}/pricing"));
        blazer_common::generation::pricing::forget_fal_prices();

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspaces").join("ws-1");
        let manifest = runner_manifest(&root, false);
        let executor = ToolExecutor::new_with_host_capabilities(Some(manifest), None);
        let result = executor
            .execute(
                ToolType::GenerateImage,
                serde_json::json!({
                    "prompt": "an aurora",
                    "output_path": "media/x.png",
                    "model": "muse"
                }),
            )
            .await;
        for var in ["FAL_KEY", "BLAZER_FAL_QUEUE_BASE", "BLAZER_FAL_PRICING_URL"] {
            std::env::remove_var(var);
        }
        let error = result
            .expect_err("refused before anything is spent")
            .to_string();
        assert!(error.contains("media/x.png"), "{error}");
        assert!(
            seen.lock().unwrap().is_empty(),
            "the provider was never called: {:?}",
            seen.lock().unwrap()
        );
        assert!(!root.join("media").exists(), "no file was written");
    }
}

#[cfg(test)]
mod bash_classifier_integration_tests {
    use super::*;

    #[test]
    fn critical_bash_command_is_classified_correctly() {
        assert_eq!(
            bash_classifier::classify_bash_command("rm -rf /"),
            bash_classifier::RiskLevel::Forbidden
        );
        assert_ne!(
            bash_classifier::decision_for(
                bash_classifier::classify_bash_command("rm -rf /"),
                &crate::PermissionMode::BypassPermissions
            ),
            bash_classifier::Decision::Pass
        );
        assert!(bash_classifier::risk_warning(bash_classifier::RiskLevel::Critical).is_some());
    }
}

#[cfg(test)]
mod browser_dispatch_tests {
    use super::*;
    use blazer_common::ToolType;

    /// The text of a refused call, whichever way the executor refuses it.
    fn refusal(result: anyhow::Result<ToolExecutionResult>) -> String {
        match result {
            Err(e) => e.to_string(),
            Ok(r) => {
                assert!(!r.success, "expected a refusal, got: {}", r.output);
                r.output
            }
        }
    }

    /// Lote 75, tarea 2 — `list_models` is what a coordinator uses to find the
    /// model a person named. Before this it answered "not a designer" in every
    /// surface but the agent designer, so the only way to name a model was to
    /// guess an id.
    #[tokio::test]
    async fn list_models_finds_a_model_from_what_a_person_said() {
        use blazer_common::model_search::{ModelChoice, ModelOrigin};

        let exec = ToolExecutor::new();
        exec.set_model_choices(vec![
            ModelChoice::new("opencode-go", "deepseek-v4.1-flash", ModelOrigin::Server)
                .with_label(Some("DeepSeek V4.1 Flash".into()))
                .with_context(Some(1_000_000)),
            ModelChoice::new("mistral", "mistral-large", ModelOrigin::Server)
                .with_label(Some("Mistral Large".into()))
                .with_context(Some(128_000)),
        ]);
        let result = exec
            .execute(
                ToolType::ListModels,
                serde_json::json!({"query": "deepseek v4.1 flash opencode go"}),
            )
            .await
            .expect("list_models answers");
        assert!(result.success, "{}", result.output);
        assert!(result.output.contains("deepseek-v4.1-flash"), "{}", result.output);
        assert!(result.output.contains("provider=opencode-go"), "{}", result.output);
        assert!(result.output.contains("origin=server"), "{}", result.output);
        assert!(result.output.contains("ctx=1000000"), "{}", result.output);
        assert!(
            !result.output.contains("mistral-large"),
            "the rest of the catalogue stays out: {}",
            result.output
        );
    }

    /// Lote 75, tarea 2 — with nothing to offer, it says so. Inventing a model
    /// (or quietly naming the active one) is the failure this answer exists to
    /// prevent.
    #[tokio::test]
    async fn list_models_says_plainly_that_it_has_nothing() {
        let exec = ToolExecutor::new();
        let result = exec
            .execute(ToolType::ListModels, serde_json::json!({"query": "deepseek"}))
            .await
            .expect("list_models answers");
        assert!(result.success, "{}", result.output);
        assert!(result.output.contains("no models"), "{}", result.output);
    }

    // 2026-11-02: one way to make a canvas, the content in the call. An empty
    // `canvas {}` used to answer "open, now stream markers", and a local model
    // called it 7 times; a garbled `type` was echoed back into the instruction.
    #[tokio::test]
    async fn a_canvas_without_content_is_refused_and_says_where_the_content_goes() {
        let exec = ToolExecutor::new();
        let text = refusal(
            exec.execute(ToolType::Canvas, serde_json::json!({"title": "Prueba"}))
                .await,
        );
        assert!(text.contains("`content`"), "{text}");
        assert!(!text.contains(":::"), "no markers any more: {text}");
    }

    #[tokio::test]
    async fn a_canvas_with_an_unknown_type_is_refused_without_echoing_it() {
        let exec = ToolExecutor::new();
        let garbled = "html\n<parameter name=\"title\">Prueba";
        let text = refusal(
            exec.execute(
                ToolType::Canvas,
                serde_json::json!({"type": garbled, "content": "<p>x</p>"}),
            )
            .await,
        );
        assert!(text.contains("html, markdown, code"), "{text}");
        assert!(!text.contains("<parameter"), "echoed the garbage: {text}");
    }

    #[tokio::test]
    async fn a_canvas_with_content_opens_and_close_needs_none() {
        let exec = ToolExecutor::new();
        let r = exec
            .execute(
                ToolType::Canvas,
                serde_json::json!({"type": "html", "title": "Prueba", "content": "<p>hola</p>"}),
            )
            .await
            .unwrap();
        assert!(r.success, "{}", r.output);
        let closed = exec
            .execute(ToolType::Canvas, serde_json::json!({"action": "close"}))
            .await
            .unwrap();
        assert!(closed.success, "{}", closed.output);
    }

    #[tokio::test]
    async fn a_canvas_edit_takes_its_changes_in_edits() {
        let exec = ToolExecutor::new();
        let none = refusal(
            exec.execute(ToolType::CanvasEdit, serde_json::json!({"title": "Prueba"}))
                .await,
        );
        assert!(none.contains("`edits`"), "{none}");

        let bad = refusal(
            exec.execute(
                ToolType::CanvasEdit,
                serde_json::json!({"title": "Prueba", "edits": [{"search": "a"}]}),
            )
            .await,
        );
        assert!(bad.contains("edit #1"), "an edit without replace: {bad}");

        let ok = exec
            .execute(
                ToolType::CanvasEdit,
                serde_json::json!({"title": "Prueba", "edits": [
                    {"search": "<p>hola</p>", "replace": "<p>adiós</p>"},
                    {"insert_after": "</p>", "text": "<p>más</p>"}
                ]}),
            )
            .await
            .unwrap();
        assert!(ok.success, "{}", ok.output);
        assert!(ok.output.contains("2"), "{}", ok.output);
    }

    /// A TUI-shaped manifest that offers everything: the filter below has to
    /// be what removes the browser and computer-use tools, not the host.
    fn every_tool_manifest() -> String {
        let available: Vec<_> = ToolType::all()
            .iter()
            .filter(|t| !matches!(t, ToolType::Canvas | ToolType::CanvasEdit))
            .map(|t| serde_json::json!({ "id": t.name() }))
            .collect();
        serde_json::json!({
            "runtime": { "surface": "tui", "workload": "coding" },
            "tools": { "available": available },
        })
        .to_string()
    }

    /// Lote 110 — the switch is the session's, not the program's.
    ///
    /// Two agents in one process: the first one's person turned the browser
    /// on, the second one never did. The second is born blind to it — in its
    /// list, in the prompt the model reads, and at the dispatch that would
    /// open a window on this machine.
    #[tokio::test]
    async fn two_sessions_in_one_process_do_not_share_the_browser_switch() {
        let first = ToolExecutor::new();
        let second = ToolExecutor::new();
        first.set_browser_enabled(true);

        assert!(first.browser_enabled());
        assert!(
            !second.browser_enabled(),
            "a session must not be handed another one's switch"
        );

        let connectors = blazer_common::connectors::ConnectorsConfig::default();
        let manifest = every_tool_manifest();
        let first_tools = crate::tools::system_prompt::prompt_tools_from_host_manifest_for(
            Some(&manifest),
            &connectors,
            first.session_tools(),
        );
        let second_tools = crate::tools::system_prompt::prompt_tools_from_host_manifest_for(
            Some(&manifest),
            &connectors,
            second.session_tools(),
        );
        assert!(first_tools.contains(&ToolType::BrowserOpen), "{first_tools:?}");
        assert!(
            !second_tools.contains(&ToolType::BrowserOpen),
            "the other session never asked for the browser: {second_tools:?}"
        );

        let prompt = |tools: &[ToolType]| {
            crate::tools::system_prompt::build_tool_definitions_for_mode_on(
                None,
                tools,
                blazer_common::llm::ToolMode::Text,
                "2026-01-01",
            )
        };
        // Behind `tool_search` the tool's own line is not in the prompt, but the
        // rules for acting in the person's name are — and only where the door
        // is open. That is what a switch that changed nothing was losing
        // (P1/P2, lote 115).
        assert!(
            prompt(&first_tools).contains("Acting on the person's behalf"),
            "the session that turned it on must read the rules in its prompt"
        );
        assert!(
            !prompt(&second_tools).contains("Acting on the person's behalf"),
            "and the other must not"
        );

        let refused = refusal(
            second
                .execute(ToolType::BrowserOpen, serde_json::json!({}))
                .await,
        );
        assert!(
            refused.contains("off in this session"),
            "the dispatch is the door that is shut: {refused}"
        );
    }

    /// The same for computer use: one session driving the mouse must not hand
    /// the keyboard to the next one.
    #[tokio::test]
    async fn two_sessions_in_one_process_do_not_share_computer_use() {
        let first = ToolExecutor::new();
        let second = ToolExecutor::new();
        first.set_computer_use_enabled(true);

        assert!(first.computer_use_enabled());
        assert!(!second.computer_use_enabled());

        let connectors = blazer_common::connectors::ConnectorsConfig::default();
        let manifest = every_tool_manifest();
        let first_tools = crate::tools::system_prompt::prompt_tools_from_host_manifest_for(
            Some(&manifest),
            &connectors,
            first.session_tools(),
        );
        let second_tools = crate::tools::system_prompt::prompt_tools_from_host_manifest_for(
            Some(&manifest),
            &connectors,
            second.session_tools(),
        );
        assert!(first_tools.contains(&ToolType::Screenshot), "{first_tools:?}");
        assert!(
            !second_tools.contains(&ToolType::Screenshot),
            "the other session never asked for the desktop: {second_tools:?}"
        );

        let refused = refusal(
            second
                .execute(ToolType::Screenshot, serde_json::json!({}))
                .await,
        );
        assert!(
            refused.contains("off in this session"),
            "the dispatch is the door that is shut: {refused}"
        );
    }

    /// Nothing is written down: a brand-new agent starts with both doors shut,
    /// whatever any other agent in this process did before it.
    #[test]
    fn a_new_agent_is_born_with_both_doors_shut() {
        let old = ToolExecutor::new();
        old.set_session_tools(crate::tools::SessionTools {
            browser: true,
            computer_use: true,
            run_script: true,
        });
        let fresh = ToolExecutor::new();
        assert_eq!(fresh.session_tools(), crate::tools::SessionTools::CLOSED);
    }

    #[tokio::test]
    async fn browser_open_returns_error_when_disabled() {
        let executor = ToolExecutor::new();
        // A session that never asked for the browser: the call is answered,
        // refused, and the answer says how to open the door here.
        let r = executor
            .execute(ToolType::BrowserOpen, serde_json::json!({}))
            .await
            .expect("the refusal is an answer, not an error");
        assert!(!r.success);
        assert!(r.output.contains("off in this session"), "{}", r.output);
        assert!(
            r.output.contains("/tools browser"),
            "it must say how to turn it on: {}",
            r.output
        );
    }
}

#[cfg(test)]
mod knowledge_search_tests {
    use super::*;
    use std::sync::Arc;

    struct MockKs;
    #[async_trait::async_trait]
    impl KnowledgeSearch for MockKs {
        async fn search(
            &self,
            project: &str,
            query: &str,
            _top_k: usize,
        ) -> anyhow::Result<String> {
            Ok(format!("hit project={project} query={query}"))
        }
        async fn read_document(&self, project: &str, name: &str) -> anyhow::Result<Option<String>> {
            if name == "ecosystem" {
                Ok(Some(format!("FULL DOC project={project} name={name}")))
            } else {
                Ok(None)
            }
        }
    }

    /// Records the `top_k` it was asked for, so the defaulting and clamping
    /// rules can be asserted rather than assumed.
    struct EchoTopK(std::sync::Mutex<Vec<usize>>);
    #[async_trait::async_trait]
    impl KnowledgeSearch for EchoTopK {
        async fn search(&self, _p: &str, _q: &str, top_k: usize) -> anyhow::Result<String> {
            self.0.lock().unwrap().push(top_k);
            Ok(String::new())
        }
        // `read_document` is unused here; the trait's default is enough.
    }

    /// The batch size is the product decision here: this tool returns leads for
    /// the model to follow, so the answering chunk merely has to be *in* the
    /// batch. A default of 5 hid broad-question material that measured at rank
    /// 7-11 on a real corpus.
    #[tokio::test]
    async fn top_k_defaults_generously_and_is_bounded() {
        let exec = ToolExecutor::new();
        let echo = Arc::new(EchoTopK(std::sync::Mutex::new(Vec::new())));
        exec.set_knowledge_search(Some(echo.clone()));

        for args in [
            serde_json::json!({"query": "q"}),                // absent
            serde_json::json!({"query": "q", "top_k": 0}),    // nonsense
            serde_json::json!({"query": "q", "top_k": 20}),   // honoured
            serde_json::json!({"query": "q", "top_k": 5000}), // clamped
        ] {
            exec.execute_knowledge_search_for_test(&args).await;
        }

        let seen = echo.0.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                ToolExecutor::DEFAULT_KNOWLEDGE_TOP_K,
                ToolExecutor::DEFAULT_KNOWLEDGE_TOP_K,
                20,
                ToolExecutor::MAX_KNOWLEDGE_TOP_K,
            ]
        );
        assert!(
            ToolExecutor::DEFAULT_KNOWLEDGE_TOP_K >= 10,
            "a small default is the failure this constant exists to prevent"
        );
    }

    #[tokio::test]
    async fn executor_holds_and_uses_knowledge_search() {
        let exec = ToolExecutor::new();
        exec.set_knowledge_search(Some(Arc::new(MockKs)));
        exec.set_project_slug(Some("proj-a".to_string()));
        let ks = exec.knowledge_search.lock().unwrap().clone();
        let slug = exec.project_slug.lock().unwrap().clone();
        let out = ks
            .unwrap()
            .search(slug.as_deref().unwrap_or("default"), "q", 5)
            .await
            .unwrap();
        assert_eq!(out, "hit project=proj-a query=q");
    }

    #[tokio::test]
    async fn dispatch_uses_executor_when_set() {
        let exec = ToolExecutor::new();
        exec.set_knowledge_search(Some(Arc::new(MockKs)));
        exec.set_project_slug(Some("proj-b".to_string()));
        let args = serde_json::json!({"query": "needle", "top_k": 3});
        let out = exec.execute_knowledge_search_for_test(&args).await;
        assert_eq!(out, "hit project=proj-b query=needle");
    }

    #[tokio::test]
    async fn knowledge_read_returns_full_doc_or_helpful_miss() {
        let exec = ToolExecutor::new();
        exec.set_knowledge_search(Some(Arc::new(MockKs)));
        exec.set_project_slug(Some("proj-c".to_string()));

        // Known doc → full content.
        let out = exec
            .execute_knowledge_read_for_test(&serde_json::json!({"name": "ecosystem"}))
            .await;
        assert_eq!(out, "FULL DOC project=proj-c name=ecosystem");

        // Unknown doc → a helpful message, not an error/panic.
        let miss = exec
            .execute_knowledge_read_for_test(&serde_json::json!({"name": "ghost"}))
            .await;
        assert!(
            miss.contains("no knowledge document named 'ghost'"),
            "got: {miss}"
        );

        // Missing name arg → clear guidance.
        let noarg = exec
            .execute_knowledge_read_for_test(&serde_json::json!({}))
            .await;
        assert!(noarg.contains("name parameter is required"), "got: {noarg}");
    }

    #[tokio::test]
    async fn knowledge_read_graceful_when_unset() {
        let exec = ToolExecutor::new();
        let out = exec
            .execute_knowledge_read_for_test(&serde_json::json!({"name": "x"}))
            .await;
        assert!(out.contains("not available"), "got: {out}");
    }

    #[tokio::test]
    async fn dispatch_graceful_when_unset() {
        let exec = ToolExecutor::new();
        let args = serde_json::json!({"query": "needle"});
        let out = exec.execute_knowledge_search_for_test(&args).await;
        assert!(out.contains("not available"));
    }
}

#[cfg(test)]
mod shell_runner_routing_tests {
    #[test]
    fn shell_routes_to_runner_only_when_runner_present() {
        let m = r#"{"workspace":{"runner":{"baseUrl":"http://r:5100/","workspaceId":"w"}}}"#;
        assert!(super::shell_should_use_runner(Some(m)));
        assert!(!super::shell_should_use_runner(Some(
            r#"{"workspace":{"root":"/x"}}"#
        )));
        assert!(!super::shell_should_use_runner(None));
    }
}

/// Lote 166: a coder job's model gets the tools the TUI gives it — `bash`,
/// `read_file`, `git`, under those names — and `bash` runs in the job's runner,
/// like the web chat's `workspace_exec` does. The dispatch was already there
/// (`ToolExecutor::execute_unprotected`); what refused it before was the
/// sanitizer, which said a web runtime has no raw shell without asking whether
/// this one has a jail to put it in.
#[cfg(test)]
mod coder_shell_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The runtime `run_coder_job_pipeline` builds: the web surface, the
    /// autonomous workload, the job's runner workspace and the repo cloned
    /// inside it.
    fn coder_manifest(base: &str, root: &std::path::Path) -> String {
        serde_json::json!({
            "runtime": { "surface": "web", "workload": "autonomous" },
            "tools": { "available": [{"id": "bash"}, {"id": "git"}, {"id": "read_file"}, {"id": "move_file"}] },
            "workspace": {
                "root": root,
                "repoDir": root.join("repo").join("blazer"),
                "sessionId": "coder-shell",
                "runner": { "baseUrl": base, "workspaceId": "ws-coder" }
            }
        })
        .to_string()
    }

    /// An in-process stand-in for the runner's `/exec`: answers one record and
    /// keeps the body of every request, which is what the jail was asked to run.
    async fn mock_runner(payload: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let head_end = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            while buf.len() < pos + 4 + len {
                                let n = sock.read(&mut chunk).await.unwrap_or(0);
                                if n == 0 {
                                    break;
                                }
                                buf.extend_from_slice(&chunk[..n]);
                            }
                            break pos + 4;
                        }
                    };
                    log.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf[head_end..]).to_string());
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    #[tokio::test]
    async fn the_coders_bash_runs_in_the_jobs_jail() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws-coder");
        std::fs::create_dir_all(root.join("repo").join("blazer")).unwrap();
        let (base, seen) =
            mock_runner(r#"{"stdout":"ok. 3 passed; 0 failed\n","stderr":"","exit_code":0}"#)
                .await;
        let executor =
            ToolExecutor::new_with_host_capabilities(Some(coder_manifest(&base, &root)), None);

        let result = executor
            .execute(
                ToolType::Bash,
                serde_json::json!({ "command": "cargo test -p blazer-core" }),
            )
            .await
            .expect("the coder's bash runs: its shell is the runner's jail");

        assert!(result.success, "{}", result.output);
        assert!(
            result.output.contains("ok. 3 passed; 0 failed"),
            "the jail's answer reaches the model: {}",
            result.output
        );
        let bodies = seen.lock().unwrap();
        assert_eq!(bodies.len(), 1, "one command, one jail run: {bodies:?}");
        let body: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!(body["command"], "cargo test -p blazer-core");
        assert_eq!(body["workspace_id"], "ws-coder");
        // A command with no `cwd` starts in the job's repo, the way the TUI's
        // bash starts in the project the person opened.
        assert_eq!(
            body["cwd"],
            root.join("repo").join("blazer").display().to_string(),
            "the shell starts in the repo the job cloned"
        );
        // And the answer does not send the model to a tool this runtime does
        // not have: `workspace_exec` is the web chat's, not the coder's.
        assert!(
            !result.output.contains("workspace_exec"),
            "the coder reads about a tool it was never offered: {}",
            result.output
        );
    }

    /// The door stays shut where there is no jail to put the shell in: a web
    /// runtime with no runner still has no raw `bash`, and no file move either.
    #[tokio::test]
    async fn a_web_runtime_with_no_runner_still_has_no_raw_shell() {
        let manifest = serde_json::json!({
            "runtime": { "surface": "web", "workload": "chat" },
            "tools": { "available": [{"id": "bash"}, {"id": "move_file"}] },
            "workspace": { "root": "/tmp/ws-no-runner", "sessionId": "s" }
        })
        .to_string();
        let executor = ToolExecutor::new_with_host_capabilities(Some(manifest), None);

        let error = executor
            .execute(ToolType::Bash, serde_json::json!({ "command": "ls" }))
            .await
            .expect_err("with no runner there is no shell");
        assert!(
            error.to_string().contains("workspace_exec"),
            "the refusal still names the way to run a command there: {error}"
        );
        let moved = executor
            .execute(
                ToolType::MoveFile,
                serde_json::json!({ "from": "/tmp/ws-no-runner/a", "to": "/tmp/ws-no-runner/b" }),
            )
            .await
            .expect_err("and no raw move");
        assert!(moved.to_string().contains("workspace_exec"), "{moved}");
    }

    /// The file tools move and copy the way the TUI's do on the job's repo:
    /// `move_file` was the one of the pair the sanitizer refused, so a coder
    /// job was offered a tool that could only ever answer with a refusal.
    #[tokio::test]
    async fn the_coders_move_file_works_on_the_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws-move");
        let repo = root.join("repo").join("blazer");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("antes.txt"), "hola\n").unwrap();
        let (base, _seen) = mock_runner(r#"{"stdout":"","stderr":"","exit_code":0}"#).await;
        let executor =
            ToolExecutor::new_with_host_capabilities(Some(coder_manifest(&base, &root)), None);

        executor
            .execute(
                ToolType::MoveFile,
                serde_json::json!({
                    "from": repo.join("antes.txt").display().to_string(),
                    "to": repo.join("despues.txt").display().to_string(),
                }),
            )
            .await
            .expect("a coder job renames a file like the TUI does");
        assert!(repo.join("despues.txt").exists());
        assert!(!repo.join("antes.txt").exists());
    }

    /// `move_file` runs on the server's own disk, not in the jail: a runner
    /// does not make it safe, the workspace's write roots do. A path outside
    /// the job's workspace is refused and the file stays where it was.
    #[tokio::test]
    async fn the_coders_move_file_stays_inside_the_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws-move-out");
        let repo = root.join("repo").join("blazer");
        std::fs::create_dir_all(&repo).unwrap();
        let outside = tmp.path().join("server-file.txt");
        std::fs::write(&outside, "del servidor\n").unwrap();
        let (base, _seen) = mock_runner(r#"{"stdout":"","stderr":"","exit_code":0}"#).await;
        let executor =
            ToolExecutor::new_with_host_capabilities(Some(coder_manifest(&base, &root)), None);

        executor
            .execute(
                ToolType::MoveFile,
                serde_json::json!({
                    "from": outside.display().to_string(),
                    "to": repo.join("robado.txt").display().to_string(),
                }),
            )
            .await
            .expect_err("a file outside the workspace is not the job's to move");
        assert!(outside.exists(), "the server's file is still where it was");
        assert!(!repo.join("robado.txt").exists());

        executor
            .execute(
                ToolType::MoveFile,
                serde_json::json!({
                    "from": repo.join("x.txt").display().to_string(),
                    "to": tmp.path().join("fuera.txt").display().to_string(),
                }),
            )
            .await
            .expect_err("nor is a destination outside it");
    }
}

#[cfg(test)]
mod tool_timeout_tests {
    use super::*;
    use blazer_common::tools::ToolType;

    // wait_task's timeout_ms is the budget that applies: a wait on a task that
    // sleeps 2 s is cut at 1000 ms and completes at 5000 ms.
    #[tokio::test]
    async fn wait_task_honors_the_models_timeout_ms() {
        let result = bash::execute_bash_with_log(&bash::BashArgs {
            command: "sleep 2".to_string(),
            read_after: None,
            background: true,
            cwd: None,
            description: None,
            timeout_ms: None,
        })
        .await
        .unwrap();
        let task_id = result
            .lines()
            .find_map(|line| line.strip_prefix("task_id: "))
            .expect("the background result carries a task_id")
            .to_string();

        let executor = ToolExecutor::new();
        let err = executor
            .execute(
                ToolType::WaitTask,
                serde_json::json!({"task_id": task_id, "timeout_ms": 1000}),
            )
            .await
            .expect_err("1000ms must cut the wait");
        let msg = err.to_string();
        assert!(
            msg.contains("1000"),
            "the error states the applied limit, got: {msg}"
        );
        assert!(
            msg.contains("timeout_ms"),
            "the error reminds about timeout_ms, got: {msg}"
        );

        let result = executor
            .execute(
                ToolType::WaitTask,
                serde_json::json!({"task_id": task_id, "timeout_ms": 5000}),
            )
            .await
            .expect("the task finishes inside 5000ms");
        assert!(
            result.output.contains("Task completed"),
            "the wait reports completion: {}",
            result.output
        );
    }

    /// A stop ends the wait, not the task. The wait used to run to its limit —
    /// up to ten minutes — in a turn the person had already left, next to the
    /// one they had started since.
    #[tokio::test]
    async fn wait_task_stops_when_the_turn_does() {
        let result = bash::execute_bash_with_log(&bash::BashArgs {
            command: "sleep 20".to_string(),
            read_after: None,
            background: true,
            cwd: None,
            description: None,
            timeout_ms: None,
        })
        .await
        .unwrap();
        let task_id = result
            .lines()
            .find_map(|line| line.strip_prefix("task_id: "))
            .expect("the background result carries a task_id")
            .to_string();
        let executor = ToolExecutor::new();
        let cancel = tokio_util::sync::CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            stop.cancel();
        });
        let waited = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            executor.execute_with_cancel(
                ToolType::WaitTask,
                serde_json::json!({"task_id": task_id, "timeout_ms": 15000}),
                Some(cancel),
            ),
        )
        .await
        .expect("the stop must end the wait")
        .expect("an interrupted wait is not a failure");
        assert!(
            waited.output.contains("still running"),
            "the model is told the task goes on: {}",
            waited.output
        );
        executor
            .execute(ToolType::KillTask, serde_json::json!({"task_id": task_id}))
            .await
            .expect("the task was still there to kill");
    }
}

/// The guide + switch flow end to end through `ToolExecutor::execute`, against a
/// tiny in-process stand-in for the runner (`/exec`) and for the server's
/// `/api/tools/execute` (`workspace_manage`). The point is what the MODEL
/// receives and which workspace each call is sent to.
#[cfg(test)]
mod workspace_guide_flow_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Serves canned JSON by path and records `(path, body)` of every request.
    async fn mock_http(
        responses: Vec<(&'static str, String)>,
    ) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let responses = responses.clone();
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head_end, content_len) = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            break (pos + 4, len);
                        }
                    };
                    while buf.len() < head_end + content_len {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
                    log.lock().unwrap().push((path.clone(), body));
                    let payload = responses
                        .iter()
                        .find(|(p, _)| *p == path)
                        .map(|(_, b)| b.clone())
                        .unwrap_or_else(|| "{}".to_string());
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    fn runner_manifest(base: &str, root: &std::path::Path, id: &str) -> String {
        serde_json::json!({
            "runtime": { "surface": "web", "workload": "chat" },
            "workspace": {
                "root": root,
                "sessionId": "flow-session",
                "runner": { "baseUrl": base, "workspaceId": id }
            }
        })
        .to_string()
    }

    #[tokio::test]
    async fn first_exec_carries_the_guide_and_a_switch_applies_to_the_same_turn() {
        let tmp = tempfile::tempdir().unwrap();
        // The id is part of the root path, as in production (`/workspaces/<id>`).
        let (id_a, id_b) = ("ws-flow-a", "ws-flow-b");
        let (root_a, root_b) = (tmp.path().join(id_a), tmp.path().join(id_b));
        for (root, text) in [(&root_a, "GUIDE OF A\n"), (&root_b, "GUIDE OF B\n")] {
            std::fs::create_dir_all(root).unwrap();
            std::fs::write(root.join("WORKSPACE.md"), text).unwrap();
        }

        let exec_ok = r#"{"stdout":"hi\n","stderr":"","exit_code":0}"#.to_string();
        let manage_ok = serde_json::json!({
            "success": true,
            "output": blazer_common::tools::with_active_workspace_marker(
                "Attached the session to workspace ws-flow-b. It is active now.",
                id_b
            )
        })
        .to_string();
        let (base, seen) =
            mock_http(vec![("/exec", exec_ok), ("/api/tools/execute", manage_ok)]).await;
        // Restored on drop: other tests read this variable and run in parallel.
        struct RestoreServerUrl(Option<String>);
        impl Drop for RestoreServerUrl {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(previous) => std::env::set_var("BLAZER_SERVER_URL", previous),
                    None => std::env::remove_var("BLAZER_SERVER_URL"),
                }
            }
        }
        let _restore = RestoreServerUrl(std::env::var("BLAZER_SERVER_URL").ok());
        std::env::set_var("BLAZER_SERVER_URL", &base);

        let executor = ToolExecutor::new_with_host_capabilities(
            Some(runner_manifest(&base, &root_a, id_a)),
            None,
        );
        let run = |cmd: &'static str| {
            executor.execute(
                ToolType::WorkspaceExec,
                serde_json::json!({"command": cmd, "profile": "general"}),
            )
        };

        // 1. First exec of the session: the guide first, then the normal result.
        let first = run("echo one").await.unwrap().output;
        assert!(
            first.starts_with(workspace_guide::GUIDE_HEADER) && first.contains("GUIDE OF A"),
            "{first}"
        );
        assert!(
            first.contains("\"stdoutPreview\""),
            "the normal result follows: {first}"
        );
        // 2. Second exec: just the result.
        let second = run("echo two").await.unwrap().output;
        assert!(!second.contains(workspace_guide::GUIDE_HEADER), "{second}");

        // 3. Switch in the middle of the turn: the result hands over B's guide and
        //    the marker never reaches the model.
        let switched = executor
            .execute(
                ToolType::WorkspaceManage,
                serde_json::json!({"action": "attach", "workspace_id": id_b}),
            )
            .await
            .unwrap()
            .output;
        assert!(switched.contains("GUIDE OF B"), "{switched}");
        assert!(switched.contains(workspace_guide::GUIDE_HEADER));
        assert!(
            !switched.contains(blazer_common::tools::ACTIVE_WORKSPACE_MARKER),
            "{switched}"
        );

        // 4. The very next call goes to B, without the guide again.
        let third = run("echo three").await.unwrap().output;
        assert!(!third.contains(workspace_guide::GUIDE_HEADER), "{third}");
        let exec_bodies: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == "/exec")
            .map(|(_, b)| b.clone())
            .collect();
        assert_eq!(exec_bodies.len(), 3);
        assert!(exec_bodies[0].contains(id_a) && exec_bodies[1].contains(id_a));
        assert!(
            exec_bodies[2].contains(id_b) && !exec_bodies[2].contains(id_a),
            "after the switch exec must target B: {}",
            exec_bodies[2]
        );

        // 5. workspace_guide now acts on B (the active one), and only B.
        executor
            .execute(
                ToolType::WorkspaceGuide,
                serde_json::json!({"action": "edit", "old_string": "GUIDE OF B", "new_string": "GUIDE OF B, edited"}),
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root_b.join("WORKSPACE.md")).unwrap(),
            "GUIDE OF B, edited\n"
        );
        assert_eq!(
            std::fs::read_to_string(root_a.join("WORKSPACE.md")).unwrap(),
            "GUIDE OF A\n"
        );
        // The agent's own edit is not echoed back at it.
        let fourth = run("echo four").await.unwrap().output;
        assert!(!fourth.contains(workspace_guide::GUIDE_HEADER), "{fourth}");

        // 6. A NEW agent (next turn) starts from the manifest the server rebuilt:
        //    same session, workspace B, and B's guide was already shown.
        let next_turn = ToolExecutor::new_with_host_capabilities(
            Some(runner_manifest(&base, &root_b, id_b)),
            None,
        );
        let out = next_turn
            .execute(
                ToolType::WorkspaceExec,
                serde_json::json!({"command": "echo five", "profile": "general"}),
            )
            .await
            .unwrap()
            .output;
        assert!(
            !out.contains(workspace_guide::GUIDE_HEADER),
            "the per-turn rebuild must not re-show a guide the session already has: {out}"
        );
    }

    /// The web chat's real path. The command runs in the runner's jail, so this
    /// side never sees that disk: the record has to say where the command ran,
    /// and it has to repeat the nested `scratch/scratch/` the runner noticed.
    /// Without either, the model reads a bare `"cwd": "scratch"` and repeats
    /// the prefix it is already in (Inkling, 29-11).
    #[tokio::test]
    async fn the_runner_record_says_where_it_ran_and_repeats_the_nested_scratch_warning() {
        let (base, seen) = mock_http(vec![(
            "/exec",
            r#"{"stdout":"","stderr":"","exit_code":0,"nested_scratch":true}"#.to_string(),
        )])
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let manifest = runner_manifest(&base, tmp.path(), "ws-slash");
        let runner = workspace::parse_runner(Some(&manifest)).expect("a runner block");

        let out = workspace::execute_via_runner(
            &runner,
            "workspace_exec",
            "general",
            "mkdir -p scratch && echo a,b > scratch/frutas.csv",
            None,
            5_000,
        )
        .await
        .expect("the runner answers");

        let record: serde_json::Value = serde_json::from_str(&out).unwrap();
        let notes = record["notes"]
            .as_array()
            .expect("the record carries notes")
            .iter()
            .filter_map(|note| note.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(record["relativeCwd"], "scratch");
        assert!(
            notes.contains("`scratch/`"),
            "the notes name the folder the command ran in, got: {notes}"
        );
        assert!(
            notes.contains("scratch/scratch/"),
            "the runner's report reaches the model as a warning, got: {notes}"
        );
        // No cwd was asked for, so the record describes the runner's own
        // default folder rather than a path the core made up.
        let sent = seen.lock().unwrap()[0].1.clone();
        assert!(
            !sent.contains("\"cwd\""),
            "the request carried no cwd, got: {sent}"
        );
    }

    /// 06-12 19:00: the model ran the same script five times because every
    /// answer cut its output at ~3 500 characters and said nothing about the
    /// rest. The cut has to name the file the whole text is in and how to read
    /// it in chunks; and the first record of a session has to say where the
    /// attachments are, because the command starts in `scratch/` (lote 148).
    #[tokio::test]
    async fn a_long_output_says_where_the_rest_is_and_where_the_attachments_are() {
        let long_stdout = "línea de la salida\n".repeat(1_000); // 18 000 characters
        let body = serde_json::json!({
            "stdout": long_stdout,
            "stderr": "",
            "exit_code": 0,
            "stdout_file": "logs/exec-20261206-190000-stdout.log",
            "stderr_file": null,
            "attachments_dir": "/workspaces/s1/attachments",
        })
        .to_string();
        let (base, _seen) = mock_http(vec![("/exec", body)]).await;
        let tmp = tempfile::tempdir().unwrap();
        let manifest = runner_manifest(&base, tmp.path(), "ws-long");
        let runner = workspace::parse_runner(Some(&manifest)).expect("a runner block");

        let out = workspace::execute_via_runner(
            &runner,
            "workspace_exec",
            "general",
            "python3 dump.py",
            None,
            5_000,
        )
        .await
        .expect("the runner answers");
        let record: serde_json::Value = serde_json::from_str(&out).unwrap();

        let preview = record["stdoutPreview"].as_str().unwrap();
        assert!(
            preview.chars().count() < 5_000,
            "the preview is still a preview: {} characters",
            preview.chars().count()
        );
        assert!(
            preview.contains("logs/exec-20261206-190000-stdout.log"),
            "the cut names the file with the whole output: {preview}"
        );
        assert!(
            preview.contains("read_file") && preview.contains("offset"),
            "and how to read it in chunks: {preview}"
        );
        assert!(
            preview.contains("19000 characters"),
            "and how much there was, so the model knows what is missing: {preview}"
        );
        assert_eq!(
            record["stdoutFile"], "logs/exec-20261206-190000-stdout.log",
            "the path stays in the record for a later call"
        );

        let notes = record["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .filter_map(|note| note.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            notes.contains("/workspaces/s1/attachments"),
            "the first record says where the attachments are: {notes}"
        );
        assert!(
            notes.contains("read_file"),
            "and that read_file can read the workspace: {notes}"
        );
    }

    /// The runner's OOM watchdog kills the biggest command when the machine is
    /// short of memory. A bare SIGKILL would read as "the command failed on its
    /// own" and the model would retry the same allocation, so the answer turns
    /// into the words that say who killed it and what survived.
    #[tokio::test]
    async fn a_command_killed_by_the_oom_watchdog_says_so_and_what_to_do() {
        let (base, _seen) = mock_http(vec![(
            "/exec",
            r#"{"stdout":"","stderr":"","exit_code":null,"killed_by_watchdog":true}"#.to_string(),
        )])
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let manifest = runner_manifest(&base, tmp.path(), "ws-watchdog");
        let runner = workspace::parse_runner(Some(&manifest)).expect("a runner block");

        let err = workspace::execute_via_runner(
            &runner,
            "workspace_exec",
            "general",
            "cargo build",
            None,
            5_000,
        )
        .await
        .expect_err("a watchdog kill is an error the model has to read");
        let msg = err.to_string();
        assert!(msg.contains("watchdog"), "{msg}");
        assert!(msg.contains("kept running"), "says what survived: {msg}");
        assert!(msg.contains("smaller pieces"), "says how to fit: {msg}");
    }
}

#[cfg(test)]
mod task_output_tests {
    use super::{task_output_window, ToolExecutor, ToolType};

    /// One process runs several sessions. A task id taken from another session's
    /// report (or guessed) must not open that session's log.
    #[tokio::test]
    async fn a_session_only_reads_its_own_background_tasks() {
        use crate::tools::task_registry::{BackgroundTask, TaskStatus};
        let (mine, _mine_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let (theirs, _theirs_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("otra-sesion.log");
        std::fs::write(&log, "salida de la otra sesion\n").unwrap();
        let id = format!("tarea-{}", uuid::Uuid::new_v4());
        crate::tools::task_registry::global_registry().insert_watched(
            BackgroundTask {
                id: id.clone(),
                command: "make".to_string(),
                status: TaskStatus::Completed(0),
                log_path: log.clone(),
                pid: None,
                started_at: chrono::Utc::now(),
                completed_at: Some(chrono::Utc::now()),
            },
            Some(&theirs),
        );

        let mut other_session = ToolExecutor::new();
        other_session.injection_tx = Some(mine);
        let error = other_session
            .execute(
                ToolType::ReadTaskOutput,
                serde_json::json!({ "task_id": id }),
            )
            .await
            .expect_err("another session's task")
            .to_string();
        assert!(
            error.contains("another session"),
            "the read was refused for the wrong reason: {error}"
        );

        // Its own session still reads it.
        let mut owner = ToolExecutor::new();
        owner.injection_tx = Some(theirs);
        let read = owner
            .execute(
                ToolType::ReadTaskOutput,
                serde_json::json!({ "task_id": id }),
            )
            .await
            .expect("the owning session reads its own task");
        assert!(read.output.contains("salida de la otra sesion"), "{}", read.output);
    }

    /// Background logs keep the colour codes the child wrote. The model (and
    /// the panel) must not pay for `\x1b[7m` tokens.
    #[test]
    fn task_output_strips_ansi_before_returning() {
        let raw = "build ok\n\x1b[7mtest result\x1b[0m\n\x1b[7m-->\x1b[0m src/main.rs:10";
        let out = task_output_window(raw, 0, None, 0);
        assert!(!out.contains('\x1b'), "ANSI escape left in: {out:?}");
        assert!(out.contains("test result"), "{out:?}");
        assert!(out.contains("--> src/main.rs:10"), "{out:?}");
    }

    /// Matching `-->` used to leave only the location. A small context window
    /// keeps the warning line under it, without repeats where ranges overlap.
    #[test]
    fn task_output_context_keeps_the_lines_around_each_match() {
        let raw = "l1\nl2\nl3\n--> src/main.rs:10 warning: x\nl5\nl6\n--> src/lib.rs:20 warning: y\nl8";
        let out = task_output_window(raw, 0, Some("-->"), 1);
        assert!(out.contains("l3"), "{out:?}");
        assert!(out.contains("warning: x"), "{out:?}");
        assert!(out.contains("l6"), "{out:?}");
        assert!(out.contains("warning: y"), "{out:?}");
        assert!(!out.contains("l1"), "context does not reach that far: {out:?}");
        assert_eq!(
            out.matches("warning: x").count(),
            1,
            "overlapping windows must not repeat a line: {out:?}"
        );
    }

    #[test]
    fn task_output_offset_still_pages_when_there_is_no_query() {
        let raw = "l1\nl2\nl3\nl4";
        assert_eq!(task_output_window(raw, 2, None, 0), "l3\nl4");
    }
}

/// The transport between a TUI in `server` mode and `/api/tools/execute`:
/// which credential goes on the wire, and what the error says when the server
/// refuses or the body is not what we expect.
#[cfg(test)]
mod remote_tool_transport_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// `BLAZER_INTERNAL_TOKEN` is process-global; tests that change it must not
    /// overlap each other.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct RestoreEnv {
        key: &'static str,
        previous: Option<String>,
    }

    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    fn set_env(key: &'static str, value: Option<&str>) -> RestoreEnv {
        let previous = std::env::var(key).ok();
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
        RestoreEnv { key, previous }
    }

    /// Serves one canned reply for every request and records the raw request
    /// head (request line + headers) so a test can inspect `Authorization`.
    async fn mock_reply(
        status: &'static str,
        content_type: &'static str,
        body: String,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let log = Arc::clone(&log);
                let body = body.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head_end, content_len) = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            break (pos + 4, len);
                        }
                    };
                    while buf.len() < head_end + content_len {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    log.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf[..head_end]).to_string());
                    let reply = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    fn executor(base: &str) -> ToolExecutor {
        let executor = ToolExecutor::new_with_host_capabilities(None, None);
        executor.set_server_tool_base_url(Some(base.to_string()));
        executor
    }

    fn last_head(seen: &Arc<Mutex<Vec<String>>>) -> String {
        seen.lock()
            .unwrap()
            .last()
            .cloned()
            .expect("the mock server saw no request")
    }

    #[tokio::test]
    async fn the_remote_tool_call_uses_the_account_credential() {
        let _guard = ENV_LOCK.lock().unwrap();
        // No internal token and no account credential: the old bug — a request
        // with no Authorization at all.
        let _env = set_env("BLAZER_INTERNAL_TOKEN", None);
        let (base, seen) = mock_reply(
            "200 OK",
            "application/json",
            r#"{"success":true,"output":"search ok"}"#.to_string(),
        )
        .await;

        let executor = executor(&base);
        let out = executor
            .execute(ToolType::WebSearch, serde_json::json!({"query": "rust"}))
            .await
            .unwrap();
        assert_eq!(out.output, "search ok");
        let head = last_head(&seen).to_lowercase();
        assert!(
            !head.contains("authorization:"),
            "without a credential the request must not carry one: {head}"
        );

        // With the account credential (the one the TUI uses for the relay and
        // sync) the request authenticates as that account.
        executor.set_server_auth_token(Some("account-credential".to_string()));
        executor
            .execute(ToolType::WebSearch, serde_json::json!({"query": "rust"}))
            .await
            .unwrap();
        let head = last_head(&seen).to_lowercase();
        assert!(
            head.contains("authorization: bearer account-credential"),
            "the account credential must travel as a bearer token: {head}"
        );
    }

    /// A page saved by the server is a path nobody here can open, unless the
    /// page comes with it.
    #[tokio::test]
    async fn a_page_the_server_saved_can_be_read_from_this_machine() {
        let (base, _seen) = mock_reply(
            "200 OK",
            "application/json",
            r#"{"success":true,"output":"full page saved to /root/.blazer/tmp/x/a-page.md; read it with read_file","files":[{"path":"/root/.blazer/tmp/x/a-page.md","content":"cGxhem86IDMxIGRlIG1hcnpv"}]}"#
                .to_string(),
        )
        .await;
        let out = executor(&base)
            .execute(ToolType::WebFetch, serde_json::json!({"url": "https://example.com"}))
            .await
            .unwrap();
        assert!(!out.output.contains("/root/"), "{}", out.output);
        let path = out
            .output
            .split("saved to ")
            .nth(1)
            .and_then(|rest| rest.split("; read").next())
            .expect("the answer names the page");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "plazo: 31 de marzo");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn the_internal_token_remains_a_fallback_when_there_is_no_account_credential() {
        let _guard = ENV_LOCK.lock().unwrap();
        let _env = set_env("BLAZER_INTERNAL_TOKEN", Some("internal-fallback-token"));
        let (base, seen) = mock_reply(
            "200 OK",
            "application/json",
            r#"{"success":true,"output":"search ok"}"#.to_string(),
        )
        .await;

        let executor = executor(&base);
        executor
            .execute(ToolType::WebSearch, serde_json::json!({"query": "rust"}))
            .await
            .unwrap();
        let head = last_head(&seen).to_lowercase();
        assert!(
            head.contains("authorization: bearer internal-fallback-token"),
            "the server-hosted caller still authenticates with its internal token: {head}"
        );
    }

    #[tokio::test]
    async fn a_401_with_an_empty_body_says_the_credential_was_rejected() {
        let (base, _seen) = mock_reply("401 Unauthorized", "text/plain", String::new()).await;
        let executor = executor(&base);
        let error = executor
            .execute(ToolType::WebSearch, serde_json::json!({"query": "rust"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("401"), "the status is missing: {error}");
        assert!(
            error.to_lowercase().contains("empty body"),
            "an empty body must be named as such: {error}"
        );
        assert!(
            error.contains("credential") && error.contains("/server"),
            "401 must point at the credential and /server: {error}"
        );
    }

    #[tokio::test]
    async fn a_502_reports_its_status_and_the_first_200_characters() {
        let long = format!("Bad Gateway: upstream said no. {}", "detail ".repeat(40));
        let (base, _seen) = mock_reply("502 Bad Gateway", "text/plain", long.clone()).await;
        let executor = executor(&base);
        let error = executor
            .execute(ToolType::WebSearch, serde_json::json!({"query": "rust"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("502"), "the status is missing: {error}");
        assert!(
            error.contains("Bad Gateway: upstream said no."),
            "the body excerpt is missing: {error}"
        );
        let excerpt: String = long.chars().take(200).collect();
        assert!(
            error.contains(&excerpt),
            "the excerpt must be the first 200 characters of the body, got: {error}"
        );
    }

    #[tokio::test]
    async fn a_remote_failure_never_echoes_the_credential() {
        let (base, _seen) = mock_reply("500 Internal Server Error", "text/plain", "boom".into()).await;
        let executor = executor(&base);
        executor.set_server_auth_token(Some("super-secret-account-credential".to_string()));
        let error = executor
            .execute(ToolType::WebSearch, serde_json::json!({"query": "rust"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("500"), "the status is missing: {error}");
        assert!(error.contains("boom"), "the body is missing: {error}");
        assert!(
            !error.contains("super-secret-account-credential"),
            "the credential leaked into the error: {error}"
        );
    }
}

/// `git` had a `cwd` in its JSON schema but not in the compact signature the
/// model actually reads, so a workspace whose root is a folder of repos got
/// `fatal: not a git repository` and had to guess `-C` as a subcommand.
#[cfg(test)]
mod git_cwd_tests {
    use super::*;

    fn git_init(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .expect("git is available");
        assert!(status.success(), "git init failed in {}", dir.display());
    }

    fn executor_for_root(root: &std::path::Path) -> ToolExecutor {
        let manifest = serde_json::json!({ "workspace": { "root": root } }).to_string();
        ToolExecutor::new_with_host_capabilities(Some(manifest), None)
    }

    #[test]
    fn the_git_tool_advertises_its_cwd_argument() {
        assert!(
            ToolType::Git.args_hint().contains("cwd"),
            "the model sees the args hint: {}",
            ToolType::Git.args_hint()
        );
        assert!(
            ToolType::Git.prompt_description().contains("cwd"),
            "the model sees the prompt description: {}",
            ToolType::Git.prompt_description()
        );
        assert!(
            ToolType::Git.description().contains("cwd"),
            "the one-line description must mention cwd: {}",
            ToolType::Git.description()
        );
    }

    #[tokio::test]
    async fn git_status_runs_in_a_repository_below_a_non_repo_workspace_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Deck");
        let repo = root.join("plugins");
        git_init(&repo);

        let executor = executor_for_root(&root);
        let output = executor
            .execute(
                ToolType::Git,
                serde_json::json!({"subcommand": "status", "cwd": repo.display().to_string()}),
            )
            .await
            .expect("git status runs inside the nested repository");
        assert!(
            !output.output.contains("not a git repository"),
            "git did not use the cwd: {}",
            output.output
        );
    }

    #[tokio::test]
    async fn a_relative_git_cwd_resolves_against_the_workspace_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Deck");
        git_init(&root.join("plugins"));

        let executor = executor_for_root(&root);
        let output = executor
            .execute(
                ToolType::Git,
                serde_json::json!({"subcommand": "status", "cwd": "plugins"}),
            )
            .await
            .expect("a relative cwd is relative to the workspace root");
        assert!(
            !output.output.contains("not a git repository"),
            "git did not use the cwd: {}",
            output.output
        );
    }

    #[tokio::test]
    async fn a_git_cwd_that_is_not_a_directory_is_refused_before_running_git() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Deck");
        std::fs::create_dir_all(&root).unwrap();

        let executor = executor_for_root(&root);
        let error = executor
            .execute(
                ToolType::Git,
                serde_json::json!({"subcommand": "status", "cwd": "missing-repo"}),
            )
            .await
            .expect_err("a missing directory must be refused")
            .to_string();
        assert!(
            error.contains("missing-repo") && error.to_lowercase().contains("directory"),
            "the error names the path and what is wrong: {error}"
        );
    }
}

/// `blazer run` and `blazer mcp` keep several agents in ONE process, each in
/// its own folder. Until encargo 44 every relative path and every command
/// without `cwd` resolved against the folder the process was started in, so
/// one agent edited and compiled inside another agent's worktree.
#[cfg(test)]
mod agent_folder_tests {
    use super::*;

    fn git_init(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .expect("git is available");
        assert!(status.success(), "git init failed in {}", dir.display());
    }

    /// The switch the person flips in `/tools`: off means the commit the `git`
    /// tool makes carries no Blazer co-author line, on means it does. The
    /// identity is set in the repo itself so no HOME is needed.
    #[tokio::test]
    async fn the_coauthor_switch_decides_whether_a_commit_signs_as_blazer() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        git_init(&repo);
        for (key, value) in [("user.name", "Prueba"), ("user.email", "prueba@example.com")] {
            let status = std::process::Command::new("git")
                .args(["-C", &repo.display().to_string(), "config", key, value])
                .status()
                .unwrap();
            assert!(status.success(), "git config {key} failed");
        }
        std::fs::write(repo.join("nota.txt"), "x").unwrap();

        let commit_message = || {
            let out = std::process::Command::new("git")
                .args(["-C", &repo.display().to_string(), "log", "-1", "--format=%B"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).to_string()
        };

        let manifest = serde_json::json!({ "workspace": { "root": repo.display().to_string() } })
            .to_string();
        let mut executor = ToolExecutor::new_with_host_capabilities(Some(manifest), None);
        executor
            .execute(
                ToolType::Git,
                serde_json::json!({"subcommand": "add", "args": ["nota.txt"]}),
            )
            .await
            .unwrap();
        executor.set_coauthor(Some(false));
        executor
            .execute(
                ToolType::Git,
                serde_json::json!({"subcommand": "commit", "args": ["-m", "sin firma"]}),
            )
            .await
            .unwrap();
        let message = commit_message();
        assert!(message.contains("sin firma"), "{message}");
        assert!(
            !message.contains("Blazer <"),
            "with the switch off nothing signs as Blazer: {message}"
        );

        std::fs::write(repo.join("nota.txt"), "y").unwrap();
        executor
            .execute(
                ToolType::Git,
                serde_json::json!({"subcommand": "add", "args": ["nota.txt"]}),
            )
            .await
            .unwrap();
        executor.set_coauthor(Some(true));
        executor
            .execute(
                ToolType::Git,
                serde_json::json!({"subcommand": "commit", "args": ["-m", "con firma"]}),
            )
            .await
            .unwrap();
        let message = commit_message();
        assert!(
            message.contains("Co-Authored-By: "),
            "with the switch on the commit carries the trailer: {message}"
        );
    }

    /// The connectors that take a workspace path (storage copies a file to or
    /// from the project, GitHub reads the repo it sits in) resolve it against
    /// the agent's folder. An agent built without one gets no folder at all,
    /// not the folder the process happens to run in.
    #[test]
    fn a_connector_resolves_workspace_paths_in_the_agent_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        assert_ne!(dir.as_path(), std::env::current_dir().unwrap().as_path());

        let with_a_folder = host_agent(&dir);
        assert_eq!(
            with_a_folder.connector_workspace_root(None).as_deref(),
            Some(dir.as_path())
        );

        let without_a_folder = ToolExecutor::new();
        assert_eq!(
            without_a_folder.connector_workspace_root(None),
            None,
            "a session without a folder must not read the process's"
        );
    }

    /// What the host builds for `blazer run`: no host manifest, just the
    /// folder the agent was given.
    fn host_agent(dir: &std::path::Path) -> ToolExecutor {
        let executor = ToolExecutor::new_with_host_capabilities(None, None);
        executor.set_workspace_dir(Some(dir.to_path_buf()));
        executor
    }

    /// A paid generation resolves its paths in the agent's folder. One process
    /// carries several agents, so the folder it was started from belongs to
    /// none of them.
    #[tokio::test]
    async fn a_generation_call_resolves_its_paths_in_the_agent_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        let process_cwd = std::env::current_dir().unwrap();
        assert_ne!(dir.as_path(), process_cwd.as_path());
        let agent = host_agent(&dir);

        // The input is not there, so the call stops while it is still free —
        // and the error says which folder it looked in.
        let error = agent
            .execute(
                ToolType::GenerateImage,
                serde_json::json!({
                    "prompt": "a lighthouse",
                    "output_path": "out/lighthouse.png",
                    "image": "photo.png"
                }),
            )
            .await
            .expect_err("the input file does not exist")
            .to_string();
        assert!(
            error.contains(&dir.display().to_string()),
            "the generation looked in the process's folder instead of the agent's: {error}"
        );
    }

    /// Whether a tool's answer names `dir`, whichever way the program spelled
    /// it: `pwd` prints `C:\…`, `git rev-parse` prints `C:/…`, and Windows puts
    /// a `\\?\` in front of a canonicalized folder. One spelling of both, or
    /// the assertion fails over a separator (lote 130).
    fn same_folder(output: &str, dir: &std::path::Path) -> bool {
        let spelled = |text: &str| {
            text.trim_start_matches(r"\\?\")
                .replace('\\', "/")
                .replace("//?/", "")
        };
        let dir = spelled(&dir.display().to_string());
        spelled(output).contains(&dir)
    }

    #[tokio::test]
    async fn two_agents_in_one_process_each_work_in_their_own_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp_root = std::fs::canonicalize(tmp.path()).unwrap();
        let process_cwd = std::env::current_dir().unwrap();
        let alpha = tmp_root.join("alpha");
        let beta = tmp_root.join("beta");
        for dir in [&alpha, &beta] {
            git_init(dir);
            assert_ne!(dir.as_path(), process_cwd.as_path());
        }
        let alpha_agent = host_agent(&alpha);
        let beta_agent = host_agent(&beta);

        for (agent, dir) in [(&alpha_agent, &alpha), (&beta_agent, &beta)] {
            agent
                .execute(
                    ToolType::WriteFile,
                    serde_json::json!({"path": "a.txt", "content": "uno\n"}),
                )
                .await
                .expect("write_file with a relative path");
            assert_eq!(
                std::fs::read_to_string(dir.join("a.txt")).unwrap(),
                "uno\n",
                "the relative path must land in the agent's folder {}, not in {}",
                dir.display(),
                process_cwd.display()
            );

            let read = agent
                .execute(ToolType::ReadFile, serde_json::json!({"path": "a.txt"}))
                .await
                .expect("read_file with a relative path");
            assert!(read.output.contains("uno"), "read: {}", read.output);

            agent
                .execute(
                    ToolType::EditFile,
                    serde_json::json!({
                        "path": "a.txt",
                        "old_string": "uno",
                        "new_string": "dos"
                    }),
                )
                .await
                .expect("edit_file with a relative path");
            assert_eq!(
                std::fs::read_to_string(dir.join("a.txt")).unwrap(),
                "dos\n",
                "the edit must land in the agent's folder"
            );

            let pwd = agent
                .execute(ToolType::Bash, serde_json::json!({"command": "pwd"}))
                .await
                .expect("bash pwd without cwd");
            assert!(
                same_folder(&pwd.output, dir),
                "pwd ran outside the agent's folder: {}",
                pwd.output
            );

            let toplevel = agent
                .execute(
                    ToolType::Git,
                    serde_json::json!({"subcommand": "rev-parse", "args": ["--show-toplevel"]}),
                )
                .await
                .expect("git without cwd");
            assert!(
                same_folder(&toplevel.output, dir),
                "git ran outside the agent's folder: {toplevel:?}"
            );
        }
    }

    /// A repo with one commit, and a worktree of it beside: what the owner was
    /// working in on 13-12. A
    /// worktree's `.git` is a file, not a folder, and its files are not in the
    /// main checkout.
    fn a_repo_and_its_worktree(root: &std::path::Path) -> std::path::PathBuf {
        let run = |dir: &std::path::Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .expect("git is available");
            assert!(
                output.status.success(),
                "git {args:?} failed in {}: {}",
                dir.display(),
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let repo = root.join("main");
        git_init(&repo);
        run(&repo, &["config", "user.name", "Prueba"]);
        run(&repo, &["config", "user.email", "prueba@example.com"]);
        std::fs::write(repo.join("README.md"), "# repo\n").unwrap();
        run(&repo, &["add", "README.md"]);
        run(&repo, &["commit", "-q", "-m", "base"]);
        let worktree = root.join("e-confirmacion");
        run(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "rama",
                &worktree.display().to_string(),
            ],
        );
        worktree
    }

    /// 13-12 (lote 229, point 2). In a git worktree the owner ran `glob
    /// src/**/*` and got «No files matching» over a `src/` with a dozen `.rs`,
    /// while `list_dir .` and `read_file` saw the very same folder.
    ///
    /// A local runtime hands the tool the agent's folder as an absolute path
    /// (`resolve_local_args`), and `glob` matched the pattern against that
    /// absolute path — `/…/e-confirmacion/src/main.rs` — so a pattern written
    /// from the folder could never match. `**` and the worktree have nothing to
    /// do with it.
    #[tokio::test]
    async fn glob_matches_its_pattern_inside_the_agents_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let worktree = a_repo_and_its_worktree(tmp.path());
        assert!(
            std::fs::metadata(worktree.join(".git"))
                .unwrap()
                .is_file(),
            "a worktree's `.git` is a file: that is the folder of the report"
        );
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        std::fs::create_dir_all(worktree.join("tests")).unwrap();
        std::fs::write(worktree.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(worktree.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(worktree.join("tests/it.rs"), "fn it() {}\n").unwrap();
        let agent = host_agent(&worktree);

        let glob = agent
            .execute(
                ToolType::Glob,
                serde_json::json!({"pattern": "src/**/*"}),
            )
            .await
            .expect("glob");
        assert!(
            glob.output.contains("main.rs") && glob.output.contains("lib.rs"),
            "`glob src/**/*` must find the files of the agent's `src/`: {}",
            glob.output
        );

        let tests = agent
            .execute(
                ToolType::Glob,
                serde_json::json!({"pattern": "tests/**/*"}),
            )
            .await
            .expect("glob");
        assert!(
            tests.output.contains("it.rs"),
            "`glob tests/**/*` must find the files of the agent's `tests/`: {}",
            tests.output
        );

        // The patterns the tool's own description offers keep working, both
        // the one that walks every depth and the one that is only a name.
        for pattern in ["**/*.rs", "*.rs"] {
            let found = agent
                .execute(ToolType::Glob, serde_json::json!({"pattern": pattern}))
                .await
                .expect("glob");
            assert!(
                found.output.contains("main.rs") && found.output.contains("it.rs"),
                "`glob {pattern}` must still find every `.rs`: {}",
                found.output
            );
        }

        // `grep` takes its glob to ripgrep, which already matches it against
        // the searched folder: the same pattern there does find the file. If
        // this ever fails, both tools are broken together.
        let grep = agent
            .execute(
                ToolType::Grep,
                serde_json::json!({"pattern": "fn main", "glob": "src/**/*"}),
            )
            .await
            .expect("grep");
        assert!(
            grep.output.contains("main.rs"),
            "`grep` with a glob relative to the folder must find it: {}",
            grep.output
        );
    }

    /// A name a red run would leave in the crate it ran from.
    struct Litter(&'static str);

    impl Drop for Litter {
        fn drop(&mut self) {
            if let Ok(cwd) = std::env::current_dir() {
                let _ = std::fs::remove_file(cwd.join(self.0));
            }
        }
    }

    /// A local runtime that knows no folder has nothing to resolve a relative
    /// path against except the process's folder, and that one belongs to no
    /// agent: one process carries several sessions in several projects. The
    /// call is refused with the path in the message instead of landing in the
    /// wrong project.
    #[tokio::test]
    async fn a_relative_path_without_a_folder_is_refused_not_put_in_the_process_folder() {
        const WRITTEN: &str = "sin-carpeta-del-lote-107.txt";
        let process_cwd = std::env::current_dir().unwrap();
        let _litter = Litter(WRITTEN);
        let exec = host_agent_without_a_folder();

        let error = exec
            .execute(
                ToolType::WriteFile,
                serde_json::json!({"path": WRITTEN, "content": "hola\n"}),
            )
            .await
            .expect_err("a relative path with no folder cannot be resolved")
            .to_string();
        assert!(error.contains(WRITTEN), "the refusal names the path: {error}");
        assert!(
            error.contains("carpeta") && error.contains("folder"),
            "and says the folder is missing, in both languages: {error}"
        );
        assert!(
            !process_cwd.join(WRITTEN).exists(),
            "nothing may be written in the folder the process runs in"
        );

        // The three that default to the working folder are the same defect
        // with no path at all: they are refused too, not answered with the
        // process's folder.
        for tool in [ToolType::ListDir, ToolType::Glob, ToolType::Grep] {
            let name = tool.name().to_string();
            let error = exec
                .execute(tool, serde_json::json!({"pattern": "*"}))
                .await
                .expect_err("no folder means nothing to list or search")
                .to_string();
            assert!(
                error.contains("carpeta") && error.contains("folder"),
                "`{name}` must say the folder is missing: {error}"
            );
        }
    }

    /// The other half: an absolute path needs no folder, so it still runs. A
    /// refusal everywhere would break the sessions that work with full paths.
    #[tokio::test]
    async fn an_absolute_path_runs_without_a_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("absoluta.txt");
        let exec = host_agent_without_a_folder();

        exec.execute(
            ToolType::WriteFile,
            serde_json::json!({"path": target.display().to_string(), "content": "hola\n"}),
        )
        .await
        .expect("an absolute path is resolved on its own");

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "hola\n");
    }

    /// What a host builds when it knows no folder: no manifest, nothing.
    fn host_agent_without_a_folder() -> ToolExecutor {
        ToolExecutor::new_with_host_capabilities(None, None)
    }
}

#[cfg(test)]
mod probe_mode_tests {
    use super::*;
    use blazer_common::ToolType;

    /// DA3, task 1. A trial run of an agent really runs it — including the
    /// tools that read the world (web search, the project's knowledge) — but a
    /// call that would leave Blazer is answered instead of made. Here the
    /// control is the same connector next door: `mail_read` reads and goes
    /// through, `mail_write` writes and is simulated.
    #[tokio::test]
    async fn a_trial_run_answers_a_mail_with_not_sent_and_lets_a_read_through() {
        let exec = ToolExecutor::new();
        exec.set_probe_mode(true);

        let sent = exec
            .execute(
                ToolType::MailWrite,
                serde_json::json!({
                    "to": "ana@example.com",
                    "subject": "Presupuesto",
                    "body": "Adjunto el presupuesto.",
                }),
            )
            .await
            .expect("a trial answers, it does not fail");
        assert!(
            sent.output.to_lowercase().contains("not sent"),
            "a trial must say nothing was sent: {}",
            sent.output
        );
        assert!(
            sent.output.contains("mail_write"),
            "the answer names the call it did not make: {}",
            sent.output
        );

        // The same write outside a trial does try the connector, and this
        // runtime has none configured: it fails instead of answering "not
        // sent". That difference is what makes the assertion above mean
        // something.
        let plain = ToolExecutor::new();
        let real = plain
            .execute(
                ToolType::MailWrite,
                serde_json::json!({
                    "to": "ana@example.com",
                    "subject": "Presupuesto",
                    "body": "Adjunto el presupuesto.",
                }),
            )
            .await;
        let real_text = match real {
            Ok(r) => r.output,
            Err(e) => e.to_string(),
        };
        assert!(
            !real_text.contains("not sent"),
            "without probe mode the call is made, whatever the connector says: {real_text}"
        );
    }

    /// The other half of the rule: reads are not simulated. A trial that
    /// answered every connector with "not sent" would test nothing.
    #[tokio::test]
    async fn a_trial_run_does_not_simulate_a_read() {
        let exec = ToolExecutor::new();
        exec.set_probe_mode(true);
        let read = exec
            .execute(
                ToolType::MailRead,
                serde_json::json!({ "query": "presupuesto" }),
            )
            .await;
        let text = match read {
            Ok(r) => r.output,
            Err(e) => e.to_string(),
        };
        assert!(
            !text.contains("not sent"),
            "`mail_read` only reads, so a trial runs it: {text}"
        );
    }
}

#[cfg(test)]
mod args_not_an_object_tests {
    use super::*;

    // 03-12: a subagent on a ChatGPT model sent a glob's arguments as a JSON
    // string, and filling in the folder (`sanitized["path"] = …`) panicked
    // with "cannot access key \"path\" in JSON string", printed over the TUI.
    #[test]
    fn arguments_sent_as_a_json_string_are_read_as_the_object_inside() {
        let root = std::env::temp_dir();
        let args = serde_json::Value::String(r#"{"pattern":"*.rs"}"#.to_string());
        let resolved = resolve_local_args(&ToolType::Glob, &args, Some(&root));
        assert_eq!(resolved["pattern"], "*.rs");
        assert_eq!(resolved["path"], root.display().to_string());
    }

    // 03-12, the other half of the same report: the arguments of a native
    // tool call cut mid-string (`EOF while parsing a string at line 1 column
    // 45`). They used to be turned into `{}` and the tool ran anyway, answering
    // "Missing 'path' argument" — which reads like the model forgot instead of
    // like the answer was cut, and the model goes on with a wrong idea.
    //
    // Refused here, the reason travels back as the tool's own result and the
    // model can call it again with the whole object.
    #[tokio::test]
    async fn arguments_that_arrived_cut_go_back_to_the_model_as_a_tool_error() {
        let exec = ToolExecutor::new();
        let cut = serde_json::Value::String(r#"{"path":"/home/user/proy"#.to_string());
        let error = exec
            .execute(ToolType::ListDir, cut)
            .await
            .expect_err("cut arguments must not run anything")
            .to_string();
        assert!(error.contains("arrived cut"), "{error}");
        assert!(
            error.contains("/home/user/proy"),
            "the model has to see where it stopped: {error}"
        );
    }

    #[test]
    fn arguments_that_are_not_an_object_never_panic() {
        let root = std::env::temp_dir();
        for args in [
            serde_json::Value::String("*.rs".to_string()),
            serde_json::json!(["a", "b"]),
            serde_json::json!(42),
        ] {
            for tool in [ToolType::Glob, ToolType::Grep, ToolType::ListDir, ToolType::ReadFile] {
                let _ = resolve_local_args(&tool, &args, Some(&root));
            }
        }
    }
}

/// A stop has to end the call, not only the turn.
///
/// `wait_task` learned it first (10-12): it waited its ten minutes in a turn the
/// person had left, and its late answer landed in the next one. The same hole
/// was under every other long call — a `web_fetch` against a server that does
/// not answer, a connector forwarded to the server, an MCP request — because the
/// token reached only the tools that remembered to look at it.
#[cfg(test)]
mod stop_tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    /// A server that takes the connection and never answers: what a stop has to
    /// be able to walk away from.
    async fn a_server_that_never_answers() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            // Nothing else: the request is in and the answer never comes.
            std::future::pending::<()>().await;
        });
        format!("http://{addr}")
    }

    /// The turn's stop, sent 200 ms in, and the sentence the model gets back.
    /// The call outliving the stop is the failure, so the wait is bounded.
    async fn stopped_after_200ms(
        executor: &ToolExecutor,
        tool: ToolType,
        args: serde_json::Value,
    ) -> String {
        let cancel = tokio_util::sync::CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            stop.cancel();
        });
        let called = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            executor.execute_with_cancel(tool, args, Some(cancel)),
        )
        .await
        .expect("the stop must end the call");
        match called {
            Ok(result) => result.output,
            Err(error) => error.to_string(),
        }
    }

    /// `web_fetch` in server mode: the request is out and the server never
    /// answers. Nothing in that path looked at the turn's token, so the call sat
    /// there while the person had already started another turn.
    #[tokio::test]
    async fn web_fetch_stops_when_the_turn_does() {
        let base = a_server_that_never_answers().await;
        let executor = ToolExecutor::new();
        executor.set_server_tool_base_url(Some(base));
        let said = stopped_after_200ms(
            &executor,
            ToolType::WebFetch,
            serde_json::json!({ "url": "https://example.com/lento" }),
        )
        .await;
        assert!(
            said.to_lowercase().contains("stop"),
            "the call has to say it was stopped, and instead said: {said}"
        );
    }

    /// A connector is the same door (`/api/tools/execute`), so it stops with the
    /// turn as well: `web_fetch`, `github_read`, `mail_read` and the rest share
    /// `execute_server_side_via_remote`.
    #[cfg(feature = "extras")]
    #[tokio::test]
    async fn a_connector_call_stops_the_same_way_as_a_fetch() {
        let base = a_server_that_never_answers().await;
        let executor = ToolExecutor::new();
        executor.set_server_tool_base_url(Some(base));
        let said = stopped_after_200ms(
            &executor,
            ToolType::StorageRead,
            serde_json::json!({ "key": "notas.txt" }),
        )
        .await;
        assert!(
            said.to_lowercase().contains("stop"),
            "the connector has to say it was stopped, and instead said: {said}"
        );
    }
}
