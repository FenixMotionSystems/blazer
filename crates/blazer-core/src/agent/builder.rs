use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use blazer_common::llm::{ChatMessage, ImageAttachment, LlmProvider};

use crate::agent_profile::PermissionMode;
use crate::compaction::CompactionConfig;
use crate::context_metrics::estimate_context_window_tokens;
use crate::hooks::AgentHook;
use crate::protocol::{AgentMessage, HostMessage};
use crate::session::{SessionEntry, SessionStore};
use crate::swarm_event::AgentSessionId;
use crate::swarm_runtime::MailboxHub;
use crate::todo::TodoStore;
use crate::tools::search::McpToolEntry;
use crate::tools::system_prompt::build_tool_definitions_for_mode_on;
use crate::tools::ToolExecutor;
use crate::tools::ToolType;
use crate::{AgentDefinition, GenerationConfig, UserAgentGenerationConfig};

use super::helpers::{
    build_profile_listing, build_spawn_provider_listing, trim_unfinished_tail,
};
use super::todo_reminder::TodoReminder;
use super::types::*;
use super::{Agent, BackgroundAgentEvent};

/// Where an agent's plans and todo list live.
///
/// This is deliberately separate from `workspace_root`: the file tools and the
/// runner still need the shared workspace root, while plans and todos must not
/// be shared by every chat that happens to run in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PlansScope {
    /// Plans and todos live in the workspace root (the local TUI: one repo, one
    /// pile). Falls back to the session when there is no workspace root.
    #[default]
    Workspace,
    /// Plans and todos belong to this session alone (a web chat outside any
    /// project).
    Session,
    /// Plans and todos live under this directory (`plans/`, `todos.json`),
    /// shared by everything that belongs to it (a web project).
    Dir(PathBuf),
}

pub struct AgentBuilder {
    plans_scope: PlansScope,
    config: AgentConfig,
    main_provider: Option<Arc<dyn LlmProvider>>,
    compaction_provider: Option<Arc<dyn LlmProvider>>,
    oracle_provider: Option<Arc<dyn LlmProvider>>,
    system_prompt: String,
    memory_prompt: Option<String>,
    tool_runtime_hint: Option<String>,
    workspace_dir: Option<PathBuf>,
    /// The variables the `auto` jail lets through beside its own: the
    /// person's list plus this session's grants (decision of 13-12, tanda
    /// A5). Names only; the values are read where the jail is built.
    jail_pass_env: Vec<String>,
    /// The places the person opened to the `auto` jail read-write, beyond the
    /// workspace and the toolchain caches (lote 226). Already validated by the
    /// surface; the jail mounts what still exists.
    jail_writable_paths: Vec<PathBuf>,
    host_capabilities_manifest: Option<String>,
    image_analysis_runtime: Option<crate::tools::image::ImageAnalysisRuntime>,
    session_id: Option<String>,
    session_store_dir: Option<PathBuf>,
    durable_event_root: Option<PathBuf>,
    workspace_root: Option<PathBuf>,
    /// Whether this agent's `git` commits carry the co-author line. Unset (the
    /// TUI) keeps `BLAZER_COAUTHOR`'s answer.
    coauthor: Option<bool>,
    /// The browser and computer-use doors of THIS agent (lote 110). Closed
    /// unless the session that builds it says otherwise; a child is handed
    /// what its parent had at the moment it was born.
    session_tools: crate::tools::SessionTools,
    /// The browser window the conversation this agent is built for drives.
    /// `None` gives the agent a slot of its own, which is what a surface that
    /// builds one agent per turn used to get: the browser died with the turn
    /// (decision of 11-12, question 24.4). The TUI keeps one per conversation
    /// and passes it here, so a browsing task survives from one message to the
    /// next and ends when the agent closes it or the conversation does.
    browser_session: Option<crate::tools::BrowserSlot>,
    /// Which browser the agent drives, as the surface's selector remembered it
    /// (decision of 11-12, 27.1). `None` means nobody chose: the executor then
    /// falls back to `BLAZER_BROWSER` and to the only browser installed.
    browser_preference: Option<String>,
    compaction_config: CompactionConfig,
    hooks: Vec<Arc<dyn AgentHook>>,
    mcp_executor: Option<Arc<dyn super::McpToolExecutor>>,
    mcp_tools: Vec<McpToolEntry>,
    mcp_summary_hint: Option<String>,
    is_subagent: bool,
    /// Somebody is in front and can answer a question (lote 168). Set by the
    /// surface — never by a profile — and `false` unless it says so: the
    /// `auto` reviewer's block only becomes a question where a person can
    /// answer one.
    person_present: bool,
    /// Whether this child's one answer is the whole deliverable: a `sub_agent`
    /// hands one result back and ends, where a swarm member is addressed again
    /// and again. Only the first kind gets the reads-before-concluding note.
    concludes_once: bool,
    /// The mode the parent runs in, when this build is a child. A `plan`
    /// parent hands its children `plan` (lote 24).
    parent_permission_mode: Option<PermissionMode>,

    /// The brief a child was given, when this is a child (lote 87, tarea 4):
    /// the reviewer measures what it tries against exactly this.
    task_brief: Option<String>,
    /// The parent's plans folder, when this build is a child: the plan a child
    /// writes belongs to the run, so it is written where the run keeps its own.
    inherited_plans_dir: Option<PathBuf>,
    /// The `auto`-mode reviewer (P4), injected by the surface.
    action_reviewer: Option<Arc<dyn crate::reviewer::ActionReviewer>>,
    coordinator_session_id: Option<String>,
    peer_registry: Option<std::sync::Arc<crate::swarm_registry::SwarmRegistry>>,
    /// The other sessions of this instance and the channel they write this
    /// turn on. Set by the surface that owns the registry (TUI, host).
    session_peers: Option<std::sync::Arc<crate::peer_sessions::PeerSessions>>,
    peer_rx: Option<mpsc::UnboundedReceiver<crate::peer_sessions::PeerMessage>>,
    agent_definition: Option<AgentDefinition>,
    host_rx: Option<mpsc::UnboundedReceiver<HostMessage>>,
    injection_rx: Option<mpsc::UnboundedReceiver<String>>,
    injection_box: Option<std::sync::Arc<crate::injection_box::InjectionBox>>,
    injection_tx: Option<mpsc::UnboundedSender<String>>,
    cancel_token: Option<CancellationToken>,
    model_name: Option<String>,
    provider_id: Option<String>,
    /// True when the provider is a `blazer-server` relay: it books the call, so
    /// this agent must not.
    billed_by_relay: bool,
    /// The account this agent works for. It rides on every ledger line the
    /// agent files, so the book can answer who paid; `None` means the bare
    /// server, whose spend counts as the administrator's.
    account: Option<String>,
    /// Which zone of the book this run's spend belongs to (`mcp`, `cli`,
    /// `deck`…). The host knows the surface that launched the agent; the TUI
    /// leaves it unset and the executor answers from its manifest, else `tui`.
    ledger_surface: Option<String>,
    /// Where this agent's calls are billed. `None` is the process-wide book;
    /// a test brings its own so what it reads back is only its own calls.
    ledger: Option<blazer_common::ledger::Ledger>,
    spend_meter: Option<Arc<blazer_common::spend::SpendMeter>>,
    native_vision_supported: Option<bool>,
    user_generation: Option<UserAgentGenerationConfig>,
    search_keys: crate::tools::web::SearchKeys,
    server_tool_base_url: Option<String>,
    /// Account credential for `/api/tools/execute` (server mode). Never
    /// logged: the executor only sends it as a bearer.
    server_auth_token: Option<String>,
    knowledge_search: Option<Arc<dyn crate::KnowledgeSearch>>,
    /// The agent draft the designer writes, when this build is the server's.
    /// `None` everywhere else: the TUI and the tests have no project.
    designer_desk: Option<Arc<dyn crate::tools::DesignerDesk>>,
    /// The configuration designer's workbench (lote 40): `probe_provider` and
    /// the three draft tools run against these two files and this session.
    config_desk: Option<Arc<crate::agent::config_designer::Desk>>,
    /// Where `read_config` reads Blazer's own settings (lote 135b). The surface
    /// that owns the session fills it; without one the tool is not offered and,
    /// if it is called anyway, it says so.
    config_keys_desk: Option<Arc<dyn crate::tools::config::ConfigDesk>>,
    /// A trial run of a draft agent: its tools are real, but a call that would
    /// leave Blazer is answered instead of made.
    probe_mode: bool,
    project_slug: Option<String>,
    swarm_events_tx: Option<mpsc::UnboundedSender<(String, AgentMessage)>>,
    /// Where a child reports a refusal to whoever spawned it (P2). The
    /// coordinator's own background channel, so the notice arrives as a note
    /// in its transcript and wakes it if it is idle.
    coordinator_notice_tx: Option<mpsc::UnboundedSender<super::BackgroundAgentEvent>>,
    provider_catalog: std::collections::HashMap<String, blazer_common::llm::ProviderConfig>,
    /// Lote 75 — every model this host can put a worker on, with where it comes
    /// from (the server's keys, this machine's, or direct mode). The surface
    /// builds it because only it knows both sides; `list_models` reads it, and
    /// nothing else does.
    model_choices: Vec<blazer_common::model_search::ModelChoice>,
    profile_generation_override: Option<GenerationConfig>,
    resolved_generation: Option<GenerationConfig>,
    tool_mode: Option<blazer_common::llm::ToolMode>,
}

impl AgentBuilder {
    pub fn new() -> Self {
        Self {
            config: AgentConfig::default(),
            main_provider: None,
            compaction_provider: None,
            oracle_provider: None,
            system_prompt: "You are a helpful coding assistant.".into(),
            memory_prompt: None,
            tool_runtime_hint: None,
            workspace_dir: None,
            jail_pass_env: Vec::new(),
            jail_writable_paths: Vec::new(),
            host_capabilities_manifest: None,
            image_analysis_runtime: None,
            session_id: None,
            session_store_dir: None,
            durable_event_root: None,
            workspace_root: None,
            coauthor: None,
            session_tools: crate::tools::SessionTools::CLOSED,
            browser_session: None,
            browser_preference: None,
            plans_scope: PlansScope::default(),
            compaction_config: CompactionConfig::default(),
            hooks: Vec::new(),
            mcp_executor: None,
            mcp_tools: Vec::new(),
            mcp_summary_hint: None,
            is_subagent: false,
            person_present: false,
            concludes_once: false,
            parent_permission_mode: None,
            task_brief: None,
            inherited_plans_dir: None,
            action_reviewer: None,
            coordinator_session_id: None,
            peer_registry: None,
            session_peers: None,
            peer_rx: None,
            agent_definition: None,
            host_rx: None,
            injection_rx: None,
            injection_box: None,
            injection_tx: None,
            cancel_token: None,
            model_name: None,
            provider_id: None,
            billed_by_relay: false,
            account: None,
            ledger_surface: None,
            ledger: None,
            spend_meter: None,
            native_vision_supported: None,
            user_generation: None,
            search_keys: crate::tools::web::SearchKeys::new(),
            server_tool_base_url: None,
            server_auth_token: None,
            knowledge_search: None,
            designer_desk: None,
            config_desk: None,
            config_keys_desk: None,
            probe_mode: false,
            project_slug: None,
            swarm_events_tx: None,
            coordinator_notice_tx: None,
            provider_catalog: std::collections::HashMap::new(),
            model_choices: Vec::new(),
            profile_generation_override: None,
            resolved_generation: None,
            tool_mode: None,
        }
    }

    pub fn model_name(mut self, name: String) -> Self {
        self.model_name = Some(name);
        self
    }

    pub fn provider_id(mut self, id: String) -> Self {
        self.provider_id = Some(id);
        self
    }

    /// Set when this agent's provider is a `blazer-server` relay, which books
    /// every call it makes. The agent then keeps its own ledger line out, so
    /// the same call is not counted twice.
    pub fn billed_by_relay(mut self, yes: bool) -> Self {
        self.billed_by_relay = yes;
        self
    }

    /// The ceiling this agent and everyone it launches spend under. The
    /// providers handed to this builder are expected to be wrapped by the same
    /// meter already; the ones the agent makes for its children, it wraps.
    pub fn spend_meter(mut self, meter: Option<Arc<blazer_common::spend::SpendMeter>>) -> Self {
        self.spend_meter = meter;
        self
    }

    /// Who is paying for this session. The ledger stamps it on every line the
    /// agent writes, and a server with several accounts reads the book back
    /// through it: each person sees their own spend, the administrator sees all.
    pub fn account(mut self, account: Option<String>) -> Self {
        self.account = account;
        self
    }

    /// The surface that launched this agent, for the spending ledger's zones.
    /// `blazer mcp` passes `mcp`, `blazer agents` passes `cli`: without it
    /// every host agent's calls were filed as the TUI's.
    pub fn ledger_surface(mut self, surface: Option<String>) -> Self {
        self.ledger_surface = surface;
        self
    }

    /// Bill this agent's calls into this book instead of the process-wide one.
    ///
    /// The book is one per process, so a test that turns it on reads whatever
    /// every other agent in the run writes meanwhile (lote 180, punto 3). A
    /// test that brings its own book reads only its own calls, and no test has
    /// to switch the global one off to do it.
    pub fn ledger(mut self, ledger: Option<blazer_common::ledger::Ledger>) -> Self {
        self.ledger = ledger;
        self
    }

    /// Set the provider id only if the host could work one out. A host that
    /// cannot name its own provider leaves it unset rather than inventing one:
    /// a wrong id resolves to a real catalog entry and silently runs the wrong
    /// model, while an absent one is reported.
    pub fn provider_id_opt(self, id: Option<String>) -> Self {
        match id {
            Some(id) => self.provider_id(id),
            None => self,
        }
    }

    pub fn native_vision_supported(mut self, supported: bool) -> Self {
        self.native_vision_supported = Some(supported);
        self
    }

    pub fn user_generation(mut self, config: UserAgentGenerationConfig) -> Self {
        self.user_generation = Some(config);
        self
    }

    pub fn host_message_receiver(mut self, rx: mpsc::UnboundedReceiver<HostMessage>) -> Self {
        self.host_rx = Some(rx);
        self
    }

    pub fn injection_receiver(mut self, rx: mpsc::UnboundedReceiver<String>) -> Self {
        self.injection_rx = Some(rx);
        self
    }

    /// Mid-turn messages the host may still edit or withdraw (see
    /// `crate::injection_box`). Read at the same points as `injection_rx`.
    pub fn injection_box(
        mut self,
        inbox: std::sync::Arc<crate::injection_box::InjectionBox>,
    ) -> Self {
        self.injection_box = Some(inbox);
        self
    }

    pub fn injection_sender(mut self, tx: mpsc::UnboundedSender<String>) -> Self {
        self.injection_tx = Some(tx);
        self
    }

    pub fn cancel_token(mut self, token: CancellationToken) -> Self {
        self.cancel_token = Some(token);
        self
    }

    pub fn main_provider(mut self, p: Arc<dyn LlmProvider>) -> Self {
        self.main_provider = Some(p);
        self
    }

    /// Who writes the summaries, when it is not the session's own model.
    /// Surfaces that let the person pick a model per task (the TUI's
    /// `[workloads] compaction`) pass it here; without it every summary rides
    /// the conversation's provider, which is what reuses its prompt cache.
    pub fn compaction_provider(mut self, p: Arc<dyn LlmProvider>) -> Self {
        self.compaction_provider = Some(p);
        self
    }

    pub fn oracle_provider(mut self, p: Arc<dyn LlmProvider>) -> Self {
        self.oracle_provider = Some(p);
        self
    }

    pub fn system_prompt(mut self, prompt: String) -> Self {
        self.system_prompt = prompt;
        self
    }

    /// The host's memory block, kept apart from the system prompt so a
    /// session can keep the one it started with (memory saved mid-session
    /// would otherwise move the head of the cached prefix). Placed right
    /// after the system prompt, where hosts used to append it.
    pub fn memory_prompt(mut self, prompt: String) -> Self {
        self.memory_prompt = Some(prompt);
        self
    }

    pub fn tool_runtime_hint(mut self, hint: String) -> Self {
        self.tool_runtime_hint = Some(hint);
        self
    }

    pub fn workspace_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.workspace_dir = Some(dir.into());
        self
    }

    /// The environment variables the `auto` jail lets through, beside the ones
    /// every jail has: the person's own list plus what this session has
    /// already granted (decision of 13-12, tanda A5). Names only — the values
    /// are read where the jail is built, and never sit in a card or a record.
    pub fn jail_pass_env(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.jail_pass_env = names.into_iter().collect();
        self
    }

    /// The places the person opened to the `auto` jail read-write (lote 226):
    /// a shared lock outside the project, a cache in an unusual place. The
    /// surface has already read and validated its `[sandbox] writable_paths`;
    /// the jail mounts what is still there and keeps every key store shut.
    pub fn jail_writable_paths(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        self.jail_writable_paths = paths.into_iter().collect();
        self
    }

    pub fn host_capabilities_manifest(mut self, manifest: String) -> Self {
        self.host_capabilities_manifest = Some(manifest);
        self
    }

    pub fn image_analysis_runtime(
        mut self,
        runtime: crate::tools::image::ImageAnalysisRuntime,
    ) -> Self {
        self.image_analysis_runtime = Some(runtime);
        self
    }

    pub fn session_id(mut self, id: String) -> Self {
        self.session_id = Some(id);
        self
    }

    /// Take durable swarm events addressed to this session from the mailboxes
    /// under `root`, at every safe boundary of the run loop.
    ///
    /// Opt-in on purpose. This is the Task 4 compatibility adapter: hosts that
    /// do not call it keep exactly the wake paths they had, and none of those
    /// paths are removed until the tasks that replace them land.
    pub fn durable_event_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.durable_event_root = Some(root.into());
        self
    }

    /// Set the durable-event root only when one is available; keeps callers
    /// from writing an `Option` into the builder by hand.
    pub fn durable_event_root_opt(mut self, root: Option<&std::path::Path>) -> Self {
        self.durable_event_root = root.map(|path| path.to_path_buf());
        self
    }

    pub fn session_store_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.session_store_dir = Some(dir.into());
        self
    }

    pub fn workspace_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.workspace_root = Some(root.into());
        self
    }

    /// Whether this agent's `git` commits carry the Blazer co-author line.
    /// Unset keeps the environment's answer, which is what the TUI does.
    pub fn coauthor(mut self, sign: Option<bool>) -> Self {
        self.coauthor = sign;
        self
    }

    /// The browser and computer-use doors this agent is born with. A session
    /// that never says anything gets both closed, which is what a new or
    /// reopened conversation is; a child gets its parent's, handed over at
    /// birth (lote 110).
    pub fn session_tools(mut self, switches: crate::tools::SessionTools) -> Self {
        self.session_tools = switches;
        self
    }

    /// The browser window of the conversation this agent is built for. The
    /// same slot across the messages of one conversation is what keeps the
    /// browser open between them; unset, the agent gets one of its own and the
    /// browser ends with the turn (decision of 11-12, question 24.4).
    pub fn browser_session(mut self, slot: crate::tools::BrowserSlot) -> Self {
        self.browser_session = Some(slot);
        self
    }

    /// The browser the selector remembered on this surface. It travels to the
    /// prompt with the tool list it filters: the model is never told a browser
    /// it can then pick around (decision of 11-12, 27.1).
    pub fn browser_preference(mut self, preferred: Option<String>) -> Self {
        self.browser_preference = preferred;
        self
    }

    /// Where plans and todos live. Unset, they follow the workspace root, as
    /// they always did locally. A server sets this per project or per session.
    pub fn plans_scope(mut self, scope: PlansScope) -> Self {
        self.plans_scope = scope;
        self
    }

    pub fn context_window_tokens(mut self, max_context_tokens: usize) -> Self {
        if max_context_tokens > 0 {
            self.compaction_config.max_context_tokens = max_context_tokens;
        }
        self
    }

    pub fn output_reserve_tokens(mut self, max_output_tokens: usize) -> Self {
        if max_output_tokens > 0 {
            self.compaction_config.max_output_tokens = max_output_tokens;
        }
        self
    }

    pub fn with_auto_approve_read_only(mut self, v: bool) -> Self {
        self.config.auto_approve_read_only = v;
        self
    }

    pub fn permission_mode(mut self, mode: PermissionMode) -> Self {
        self.config.permission_mode = mode.clone();
        // An explicit mode set AFTER a definition must win: `build()` resolves
        // the final mode from `agent_definition` first, so patch the definition
        // in place as well. Sub-agent/swarm children rely on this to run
        // autonomous while keeping the definition's system prompt.
        if let Some(definition) = self.agent_definition.as_mut() {
            definition.permission_mode = mode;
        }
        self
    }

    /// A step ceiling for the model/tool loop, when somebody asks for one:
    /// `--max-steps`, an agent's file, a profile. Nobody asking means no cap
    /// (see `AgentConfig::max_iterations`).
    pub fn max_iterations(mut self, max: usize) -> Self {
        if max > 0 {
            self.config.max_iterations = Some(max);
            if let Some(definition) = self.agent_definition.as_mut() {
                definition.max_iterations = Some(max);
            }
        }
        self
    }

    /// The whole turn's ceiling, in model calls, when the agent itself asks for
    /// one («Máx. pasos» in its file). Unlike [`Self::max_iterations`], this one
    /// ends the turn: the batch cap is refilled by the outer loop while the
    /// context has room, so it cannot keep the promise an agent's number makes.
    pub fn turn_call_ceiling(mut self, max: Option<usize>) -> Self {
        self.config.max_turn_calls = max.filter(|max| *max > 0);
        self
    }

    pub fn with_ask_user_tool_enabled(mut self, enabled: bool) -> Self {
        self.config.ask_user_tool_enabled = enabled;
        self
    }

    /// What this surface can paint of an option's preview (decision 10.3). The
    /// terminal shows text drawings; the web shows text and HTML inside an
    /// isolated frame. It is said once, when the agent is built — the client's
    /// word to the model about which kind to write.
    pub fn with_ask_previews(mut self, kinds: Vec<blazer_common::ask::AskPreviewKind>) -> Self {
        self.config.ask_previews = kinds;
        self
    }

    pub fn oracle_escalation_threshold(mut self, threshold: u32) -> Self {
        self.config.oracle_escalation_threshold = threshold;
        self
    }

    pub fn skills_enabled(mut self, enabled: bool) -> Self {
        self.config.skills_enabled = enabled;
        self
    }

    /// Whether the person wants skills used right now. The prompt keeps the
    /// switch it was built with; this one decides whether a load is refused.
    pub fn skills_allowed(mut self, allowed: bool) -> Self {
        self.config.skills_allowed = allowed;
        self
    }

    pub fn claude_code_skills_enabled(mut self, enabled: bool) -> Self {
        self.config.claude_code_skills_enabled = enabled;
        self
    }

    pub fn builtin_customize_skill(mut self, enabled: bool) -> Self {
        self.config.builtin_customize_skill = enabled;
        self
    }

    /// The search providers this agent may use, in the order to spend them.
    pub fn search_keys(mut self, keys: crate::tools::web::SearchKeys) -> Self {
        self.search_keys = keys;
        self
    }

    pub fn server_tool_base_url(mut self, url: Option<String>) -> Self {
        self.server_tool_base_url = url;
        self
    }

    /// The account credential the TUI already uses for the relay and session
    /// sync, so server-side tools work from another machine.
    pub fn server_auth_token(mut self, token: Option<String>) -> Self {
        self.server_auth_token = token;
        self
    }

    pub fn knowledge_search(mut self, ks: Arc<dyn crate::KnowledgeSearch>) -> Self {
        self.knowledge_search = Some(ks);
        self
    }

    /// Where the designer's tools run. Only the server sets it; without it they
    /// answer as they did in DA1.
    pub fn designer_desk(mut self, desk: Arc<dyn crate::tools::DesignerDesk>) -> Self {
        self.designer_desk = Some(desk);
        self
    }

    /// The configuration designer's workbench (`probe_provider` and the three
    /// draft tools), for a `config_designer` turn in the server.
    pub fn config_desk(
        mut self,
        desk: Arc<crate::agent::config_designer::Desk>,
    ) -> Self {
        self.config_desk = Some(desk);
        self
    }

    /// Where `read_config` reads the person's settings from (lote 135b): the
    /// TUI's own `client.toml` desk, or the server's. Without one the tool is
    /// not part of the turn — it is not offered and then denied; it is not
    /// offered.
    pub fn config_keys_desk(mut self, desk: Arc<dyn crate::tools::config::ConfigDesk>) -> Self {
        self.config_keys_desk = Some(desk);
        self
    }

    /// Build the trial run of a draft agent («Probar», `test_agent`): the same
    /// prompt, model and tools, with every call that would leave Blazer
    /// answered instead of made.
    pub fn probe_mode(mut self, on: bool) -> Self {
        self.probe_mode = on;
        self
    }

    pub fn project_slug(mut self, slug: String) -> Self {
        self.project_slug = Some(slug);
        self
    }

    pub fn agent_definition(mut self, definition: AgentDefinition) -> Self {
        self.config.permission_mode = definition.permission_mode.clone();
        // `None` here is a statement too: this agent type declares no ceiling
        // of its own, so it must not inherit one from a definition merged
        // earlier.
        self.config.max_iterations = definition.max_iterations;
        self.agent_definition = Some(definition);
        self
    }

    /// Apply a user profile's prompt and iteration limit on top of the builtin
    /// definition. Call AFTER `use_builtin_agent`: `build()` resolves both from
    /// `agent_definition` first, so — like `permission_mode` — an override has
    /// to patch the definition in place to win.
    pub fn profile_overrides(
        mut self,
        system_prompt: Option<&str>,
        max_iterations: Option<usize>,
    ) -> Self {
        if let Some(prompt) = system_prompt
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
        {
            if let Some(definition) = self.agent_definition.as_mut() {
                definition.system_prompt = prompt.to_string();
            }
            self.system_prompt = prompt.to_string();
        }
        if let Some(max) = max_iterations.filter(|max| *max > 0) {
            if let Some(definition) = self.agent_definition.as_mut() {
                definition.max_iterations = Some(max);
            }
            self.config.max_iterations = Some(max);
        }
        self
    }

    pub fn use_builtin_agent(mut self, name: &str) -> Self {
        if let Some(definition) = super::builtin_agent_definition(name) {
            self = self.agent_definition(definition);
        }
        self
    }

    pub fn with_hook(mut self, hook: Arc<dyn AgentHook>) -> Self {
        self.hooks.push(hook);
        self
    }

    pub fn mcp_executor(mut self, executor: Arc<dyn super::McpToolExecutor>) -> Self {
        self.mcp_executor = Some(executor);
        self
    }

    pub fn mcp_tools(mut self, tools: Vec<McpToolEntry>) -> Self {
        self.mcp_tools = tools;
        self
    }

    pub fn mcp_summary_hint(mut self, hint: String) -> Self {
        self.mcp_summary_hint = Some(hint);
        self
    }

    pub fn is_subagent(mut self, val: bool) -> Self {
        self.is_subagent = val;
        self
    }

    /// Somebody is in front of this session and can answer a question (lote
    /// 168). Only a surface that has a person to ask sets it — the TUI's own
    /// turn, and a headless agent whose caller waits for replies. Left alone it
    /// is `false`, which is the whole of a child, a coder job, the web chat and
    /// an MCP run: there, a question is a hang or a silent approval, so nothing
    /// turns into one.
    pub fn person_present(mut self, val: bool) -> Self {
        self.person_present = val;
        self
    }

    /// A child whose single answer IS the deliverable (`sub_agent`, and a
    /// resumed one). A swarm member is addressed again and again, and the next
    /// message can say what was missing, so it is not this.
    pub fn concludes_once(mut self, val: bool) -> Self {
        self.concludes_once = val;
        self
    }

    /// The mode the parent is running in. A child never runs looser than a
    /// `plan` parent: that turn looks around through its children, so they run
    /// `plan` too and keep reading as their way of working (lote 24). Unset —
    /// an agent built for itself — leaves the lot-20 answer alone.
    pub fn parent_permission_mode(mut self, mode: PermissionMode) -> Self {
        self.parent_permission_mode = Some(mode);
        self
    }

    /// The words the coordinator gave this child (lote 87, tarea 4). The
    /// reviewer a child inherits asks one question — whether the action fits
    /// this brief — so the brief travels with the agent.
    pub fn task_brief(mut self, brief: impl Into<String>) -> Self {
        self.task_brief = Some(brief.into());
        self
    }

    /// The plans folder of the run that spawned this child. A plan written in
    /// the child's own corner is a plan nobody reads, so the child writes where
    /// the run already writes. Unset, the child keeps the folder its own scope
    /// asks for.
    pub fn inherited_plans_dir(mut self, dir: PathBuf) -> Self {
        self.inherited_plans_dir = Some(dir);
        self
    }

    /// The `auto`-mode reviewer (P4), injected by the surface. Unset means
    /// there is nobody to review: a High action in `auto` asks the person, the
    /// row `edit` has for that level (§5.6 of lot 104's report, 06-12).
    pub fn action_reviewer(mut self, reviewer: Arc<dyn crate::reviewer::ActionReviewer>) -> Self {
        self.action_reviewer = Some(reviewer);
        self
    }

    /// [`AgentBuilder::action_reviewer`] for a caller that holds the host's
    /// reviewer as an `Option`. Children are built with this: the reviewer is
    /// the host's, and a host without one keeps building children without one.
    pub fn action_reviewer_opt(
        mut self,
        reviewer: Option<Arc<dyn crate::reviewer::ActionReviewer>>,
    ) -> Self {
        self.action_reviewer = reviewer;
        self
    }

    /// Session id of the coordinator that spawned this agent. `swarm_message`
    /// uses it to recognise "talk to my parent" — the coordinator is not a
    /// registry member, so member resolution alone can never reach it.
    pub fn coordinator_session_id(mut self, id: String) -> Self {
        self.coordinator_session_id = Some(id);
        self
    }

    /// Share the coordinator's member registry so this member can reach its
    /// SIBLINGS. Peer resolution only — see `Agent::peer_registry` for why it is
    /// kept separate from `running_subagents`.
    pub fn peer_registry(
        mut self,
        reg: std::sync::Arc<crate::swarm_registry::SwarmRegistry>,
    ) -> Self {
        self.peer_registry = Some(reg);
        self
    }

    /// Give this agent the instance's session registry and the channel other
    /// sessions write this turn on.
    pub fn session_peers(
        mut self,
        peers: std::sync::Arc<crate::peer_sessions::PeerSessions>,
        inbox: mpsc::UnboundedReceiver<crate::peer_sessions::PeerMessage>,
    ) -> Self {
        self.session_peers = Some(peers);
        self.peer_rx = Some(inbox);
        self
    }

    pub fn swarm_events_tx(mut self, tx: mpsc::UnboundedSender<(String, AgentMessage)>) -> Self {
        self.swarm_events_tx = Some(tx);
        self
    }

    /// Where this child sends the notice of a refused call (P2). The spawn
    /// paths hand it the coordinator's own background channel.
    pub(crate) fn coordinator_notice_tx(
        mut self,
        tx: mpsc::UnboundedSender<super::BackgroundAgentEvent>,
    ) -> Self {
        self.coordinator_notice_tx = Some(tx);
        self
    }

    pub fn provider_catalog(
        mut self,
        catalog: std::collections::HashMap<String, blazer_common::llm::ProviderConfig>,
    ) -> Self {
        self.provider_catalog = catalog;
        self
    }

    /// Lote 75 — the models a worker may be put on, as `list_models` answers
    /// them. The surface fills it: in server mode it holds the server's models
    /// and this machine's, each with its origin.
    pub fn model_choices(
        mut self,
        choices: Vec<blazer_common::model_search::ModelChoice>,
    ) -> Self {
        self.model_choices = choices;
        self
    }

    pub fn profile_generation_override(mut self, gen: GenerationConfig) -> Self {
        self.profile_generation_override = Some(gen);
        self
    }

    /// Apply a complete result from `resolve_agent_runtime`. Call after
    /// `use_builtin_agent` so the resolved prompt/limits/tool restrictions
    /// replace that definition instead of being merged a second time.
    pub fn resolved_runtime(mut self, runtime: &crate::ResolvedAgentRuntime) -> Self {
        if let Some(definition) = self.agent_definition.as_mut() {
            definition.system_prompt = runtime.system_prompt.clone();
            definition.max_iterations = runtime.max_iterations;
            definition.permission_mode = runtime.permission_mode.clone();
            definition.tools_blocked = runtime.tools_blocked.clone();
            definition.generation = runtime.generation.clone();
        }
        self.config.max_iterations = runtime.max_iterations;
        self.config.permission_mode = runtime.permission_mode.clone();
        self.resolved_generation = Some(runtime.generation.clone());
        self.model_name = Some(runtime.model.clone());
        self.provider_id = Some(runtime.provider_id.clone());
        self.tool_mode = Some(runtime.tool_mode);
        if runtime.context_window_tokens > 0 {
            self.compaction_config.max_context_tokens = runtime.context_window_tokens;
        }
        if runtime.output_reserve_tokens > 0 {
            self.compaction_config.max_output_tokens = runtime.output_reserve_tokens;
        }
        self
    }

    /// Tool-calling mode resolved by the surface for (provider, model).
    /// Defaults to the text protocol when unset and the provider catalog
    /// carries no mode for `provider_id`.
    pub fn tool_mode(mut self, mode: blazer_common::llm::ToolMode) -> Self {
        self.tool_mode = Some(mode);
        self
    }

    pub fn build(self, event_tx: mpsc::Sender<AgentMessage>) -> anyhow::Result<Agent> {
        let AgentBuilder {
            config,
            main_provider,
            compaction_provider,
            oracle_provider,
            system_prompt,
            memory_prompt,
            tool_runtime_hint,
            workspace_dir,
            jail_pass_env,
            jail_writable_paths,
            host_capabilities_manifest,
            image_analysis_runtime,
            session_id,
            session_store_dir,
            durable_event_root,
            workspace_root,
            coauthor,
            session_tools,
            browser_session,
            browser_preference,
            plans_scope,
            compaction_config,
            hooks,
            mcp_executor,
            mcp_tools,
            mcp_summary_hint,
            is_subagent,
            person_present,
            concludes_once,
            parent_permission_mode,
            task_brief,
            inherited_plans_dir,
            action_reviewer,
            coordinator_session_id,
            peer_registry,
            session_peers,
            peer_rx,
            agent_definition,
            host_rx,
            injection_rx,
            injection_box,
            injection_tx: _injection_tx,
            cancel_token,
            model_name,
            provider_id,
            billed_by_relay,
            account,
            ledger_surface,
            ledger,
            spend_meter,
            native_vision_supported,
            user_generation,
            search_keys,
            server_tool_base_url,
            server_auth_token,
            knowledge_search,
            designer_desk,
            config_desk,
            config_keys_desk,
            probe_mode,
            project_slug,
            swarm_events_tx,
            coordinator_notice_tx,
            provider_catalog,
            model_choices,
            profile_generation_override,
            resolved_generation,
            tool_mode,
        } = self;
        // Lote 75 — a surface that fills the list knows better (server mode: the
        // server's models and this machine's, with their origins). One that does
        // not — the MCP host, a test — still gets the models its own catalogue
        // declares, so `list_models` is never an empty promise.
        let model_choices = if model_choices.is_empty() {
            blazer_common::model_search::choices_from_catalog(
                &provider_catalog,
                blazer_common::model_search::ModelOrigin::Local,
            )
        } else {
            model_choices
        };
        // A profile that names its MCP connectors sees those and no others
        // (lote 4 of the 01-12 design, task 5). Wrapped here, once, so every
        // way of asking — the prompt's guides, `tool_search`, the turn's
        // notice and a call — answers the same list. A profile that names
        // none keeps the executor it was given, exactly as before.
        let mcp_executor = match (agent_definition.as_ref(), mcp_executor) {
            (Some(definition), Some(inner)) if !definition.mcp.is_empty() => {
                Some(Arc::new(super::ScopedMcpExecutor::new(
                    inner,
                    definition.mcp.clone(),
                )) as Arc<dyn super::McpToolExecutor>)
            }
            (_, only) => only,
        };
        let main_provider =
            main_provider.ok_or_else(|| anyhow::anyhow!("main_provider is required"))?;

        let sid = session_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        let base_dir = match session_store_dir {
            Some(dir) => dir,
            None => {
                return Err(anyhow::anyhow!(
                    "session_store_dir is required (use workspace session dir)"
                ))
            }
        };
        // A research plan belongs to the run that wrote it, and to nothing
        // else. Shared with the workspace it becomes a hazard: by 2026-08-23
        // eight plans from six sessions across four days sat in one pile, and a
        // new run opened by reading the one whose name matched its subject —
        // a previous run's answer, mistaken for its own starting point.
        //
        // Elsewhere the sharing is the point: a project's sessions should see
        // what the project already planned. Only research is pinned to its
        // session, where it can still be read and edited by the run that owns
        // it, and by no other.
        let research_plans_are_private = agent_definition
            .as_ref()
            .is_some_and(|definition| definition.name == "research");
        //
        // An explicit scope (set by a server) wins over the workspace root, so
        // neither plans nor todos leak between the chats sharing that root.
        let (todo_path, plans_dir) = match (&plans_scope, workspace_root) {
            (PlansScope::Session, _) => (
                super::session_todos_path(&base_dir, &sid),
                super::session_plans_dir(&base_dir, &sid),
            ),
            (PlansScope::Dir(dir), _) if research_plans_are_private => (
                dir.join("todos.json"),
                super::session_plans_dir(&base_dir, &sid),
            ),
            (PlansScope::Dir(dir), _) => (dir.join("todos.json"), dir.join("plans")),
            (PlansScope::Workspace, Some(ref ws_root)) if !research_plans_are_private => (
                super::workspace_todos_path(ws_root),
                super::workspace_plans_dir(ws_root),
            ),
            (PlansScope::Workspace, Some(ref ws_root)) => (
                super::workspace_todos_path(ws_root),
                super::session_plans_dir(&base_dir, &sid),
            ),
            (PlansScope::Workspace, None) => (
                super::session_todos_path(&base_dir, &sid),
                super::session_plans_dir(&base_dir, &sid),
            ),
        };
        // Lote 24 — a child handed its parent's folder writes the plan where the
        // run reads it. Everything else keeps the folder its scope asked for.
        let plans_dir = inherited_plans_dir.unwrap_or(plans_dir);
        std::fs::create_dir_all(&plans_dir)?;
        let mut session =
            SessionStore::new_in_dir_with_project(&base_dir, &sid, workspace_dir.as_deref())?;
        // A session id that is not a UUID cannot address a mailbox, and a
        // mailbox root that will not open is a host misconfiguration. Both are
        // reported here rather than silently leaving the agent deaf to events
        // it was explicitly asked to receive.
        let durable_events = match durable_event_root {
            Some(root) => {
                let session_id: AgentSessionId = sid.parse().map_err(|_| {
                    anyhow::anyhow!("durable events need a UUID session id, got {sid:?}")
                })?;
                if !is_subagent {
                    let store = crate::swarm_store::SwarmStore::new(&root)?;
                    let legacy_root = crate::session::blazer_dir()
                        .join("sessions")
                        .join("subagent");
                    store.migrate_legacy_subagent_sidecars(&legacy_root)?;
                }
                Some((MailboxHub::for_root(root)?, session_id))
            }
            None => None,
        };
        session.migrate_legacy_swarm_injections()?;
        let entries = session.load()?;
        // The pair this turn is being built with, on disk from the first turn.
        //
        // `/model` writes it the moment it is picked. A session that stayed on
        // the installation default — or inherited the pair of the conversation
        // it was born from — left no trace at all, and reopening it fell back to
        // the default ("Esta sesión no guardaba modelo; se usará inkling-2-mini",
        // 03-12). Only when the session's own metadata says nothing: a later
        // answer must not rewrite a pair the person chose.
        if !is_subagent {
            if let (Some(model), Some(provider)) = (model_name.as_deref(), provider_id.as_deref()) {
                if crate::session::session_meta_pair_from_entries(&entries).is_empty() {
                    let _ = session.append_model_pair(provider, model);
                }
            }
        }
        let mut history = Vec::new();
        // Contracts this session has already read. Not part of the
        // conversation — a fact about the session that outlives the `Agent`,
        // and outlives a compaction too, so it is gathered from the WHOLE file
        // while the conversation below is not.
        let mut loaded_skills: std::collections::HashMap<String, u32> =
            std::collections::HashMap::new();
        for entry in &entries {
            match entry {
                SessionEntry::SkillLoaded { name, version, .. } => {
                    let recorded = loaded_skills.entry(name.clone()).or_insert(*version);
                    *recorded = (*recorded).max(*version);
                }
                // A compaction that did not carry a skill's text takes its mark
                // with it (2026-11-29): in file order, so a later re-read wins.
                SessionEntry::SkillUnloaded { name, .. } => {
                    loaded_skills.remove(name);
                }
                _ => {}
            }
        }
        // Rebuild the conversation from the last compaction marker, not from
        // the first line. A marker means "everything above was replaced by this
        // summary"; replaying those turns anyway brought back every message the
        // summary had just paid a model call to condense, and left the summary
        // on top of them. Measured 2026-09-14: a session compacted at 236k came
        // back at 240k — bigger. The token counters had always started here
        // (`last_compaction_index`); this loader was the one place that did not.
        let conversation_start = crate::session::last_compaction_index(&entries).unwrap_or(0);
        // Undone compactions are still present in the file; the reload must
        // skip them exactly as the start index does.
        let undone_compactions = crate::session::undone_compaction_parts(&entries);
        let mut pending_images: Vec<ImageAttachment> = Vec::new();
        // Where the turn being rebuilt began: its `WireTurn`, when there is
        // one, replaces everything rebuilt from here (see SessionEntry::WireTurn).
        let mut wire_turn_mark: Option<usize> = None;
        // A turn in flight has its wire copy written step by step, so from the
        // first of those on the entries behind it are the display form of what
        // the wire already holds: replaying them duplicated every step. They stay
        // out when the turn ended without its whole copy too (the process died):
        // up to the last closed step is what the model was given, and the next
        // `TurnStart` is what ends the turn here.
        let mut wire_turn_started = false;
        // The name of the turn being rebuilt, and the opening messages of the
        // ones the next `TurnStart` found without their end: what tells a late
        // end apart from this turn's own (see `ends_another_turn`).
        let mut open_turn: Option<String> = None;
        let mut left_open: Vec<ChatMessage> = Vec::new();
        // Native turns travel as native pairs; a turn this build recorded, with
        // no wire copy of its own, is put back together as one from its entries
        // (see `push_native_tool_result`). The marker is what tells them apart:
        // history written before turns were recorded has none, and it stays the
        // text it was written in — it is the oldest, most cached part of a
        // session, and a native provider accepts it as it is (encargo 37).
        let rebuild_native = matches!(tool_mode, Some(blazer_common::llm::ToolMode::Native));
        let mut rebuilt_calls: usize = 0;
        for entry in &entries[conversation_start..] {
            match entry {
                SessionEntry::SkillLoaded { .. } | SessionEntry::SkillUnloaded { .. } => {}
                SessionEntry::Coauthor { .. } => {}
                SessionEntry::TurnStart { turn, .. } => {
                    if wire_turn_started {
                        left_open.extend(wire_turn_mark.and_then(|m| history.get(m)).cloned());
                    }
                    open_turn = turn.clone();
                    wire_turn_mark = Some(history.len());
                    wire_turn_started = false;
                }
                SessionEntry::WireTurn {
                    messages,
                    appended,
                    turn,
                    ..
                } => {
                    let Some(mark) = wire_turn_mark.filter(|m| *m <= history.len()) else {
                        continue;
                    };
                    let another = match (turn, &open_turn) {
                        (Some(turn), Some(open)) => turn != open,
                        _ => !*appended && ends_another_turn(messages, &left_open, &history[..mark]),
                    };
                    if another {
                        // That turn's closed steps are already in place; this one
                        // goes on as if the line were not there.
                        continue;
                    }
                    // The whole turn replaces whatever the display entries
                    // rebuilt; a step of a turn in flight replaces the display
                    // form of that step and then extends what is already there.
                    if *appended {
                        if !wire_turn_started {
                            history.truncate(mark);
                            wire_turn_started = true;
                        }
                    } else {
                        history.truncate(mark);
                        wire_turn_mark = None;
                        wire_turn_started = false;
                    }
                    history.extend(messages.iter().cloned());
                }
                SessionEntry::Attachment {
                    stored_path,
                    mime_type,
                    kind,
                    ..
                } => {
                    if kind == "image" {
                        pending_images.push(ImageAttachment {
                            path: stored_path.clone(),
                            mime_type: mime_type.clone(),
                        });
                    }
                }
                SessionEntry::User { content, kind, .. } => {
                    if wire_turn_started {
                        // Written before the step's wire copy: that copy already
                        // carries what the model was given.
                        pending_images.clear();
                        continue;
                    }
                    if crate::session::is_hidden_injected_user_content(content) {
                        pending_images.clear();
                        continue;
                    }
                    let content = crate::session::sanitize_user_content(content);
                    let model_content = if kind.as_deref() == Some(crate::session::REMINDER_KIND) {
                        format!(
                            "<system_reminder>\n[User annotation while agent was running]: {}\n</system_reminder>",
                            content
                        )
                    } else {
                        content
                    };
                    let images = std::mem::take(&mut pending_images);
                    history.push(if images.is_empty() {
                        ChatMessage::text("user", model_content)
                    } else {
                        ChatMessage::with_images("user", model_content, images)
                    });
                }
                SessionEntry::Assistant {
                    content, thinking, ..
                } => {
                    if wire_turn_started {
                        continue;
                    }
                    // The reasoning is persisted beside the answer, so a
                    // reloaded turn has to carry it too. Dropping it here made
                    // the same turn two different things depending on whether
                    // it came from memory or from disk — and nothing sends the
                    // field on the wire today, so it went unnoticed. The day
                    // reasoning travels in its own field (Moonshot asks for it
                    // by name in multi-turn tool calling), a resumed session
                    // would quietly send less than a live one, and "sometimes"
                    // is the one thing a cached prefix cannot survive.
                    let mut message = ChatMessage::text("assistant", content.clone());
                    message.thinking = thinking.clone();
                    history.push(message);
                }
                SessionEntry::AgentEvent { event, .. } => {
                    if wire_turn_started {
                        continue;
                    }
                    history.push(ChatMessage::text("user", event.project_for_model()));
                }
                SessionEntry::ToolCall {
                    name, args, result, ..
                } => {
                    if wire_turn_started {
                        continue;
                    }
                    if rebuild_native && wire_turn_mark.is_some() && !is_runtime_notice_tool(name) {
                        push_native_tool_result(
                            &mut history,
                            name,
                            args,
                            result,
                            &mut rebuilt_calls,
                        );
                        continue;
                    }
                    history.push(ChatMessage::text(
                        "user",
                        format!("[Tool: {}]\n{}\n\n", name, result),
                    ));
                }
                SessionEntry::Compaction {
                    summary,
                    part,
                    replay_history,
                    ..
                } => {
                    if undone_compactions.contains(part) {
                        continue;
                    }
                    // The history is replaced: a turn begun before this has no
                    // place left to put its wire copy.
                    wire_turn_mark = None;
                    wire_turn_started = false;
                    // Micro/Emergency do not produce prose to replace history
                    // with — they mutated `self.history` directly when they
                    // ran, and `replay_history` is that exact post-rung
                    // history, persisted verbatim (design point 5). Installing
                    // it lets a reload see precisely what the model saw
                    // instead of replaying the raw messages the rung had just
                    // trimmed or discarded, which would bring the overflow
                    // right back.
                    match replay_history {
                        Some(persisted) => {
                            history = persisted.clone();
                        }
                        None => {
                            history.push(ChatMessage::text(
                                "user",
                                crate::compaction::session_summary_message(summary),
                            ));
                        }
                    }
                }
                SessionEntry::Artifact { .. }
                | SessionEntry::SessionStart { .. }
                | SessionEntry::SessionMeta { .. }
                | SessionEntry::Migration { .. }
                | SessionEntry::LlmCallUsage { .. }
                | SessionEntry::ReviewDecision { .. }
                | SessionEntry::CompactionLink { .. }
                // A card for the person, not something the model said: sending
                // it back as history would cost a turn that never happened.
                | SessionEntry::TurnFailed { .. }
                | SessionEntry::CompactionUndo { .. }
                // The cut itself, already applied by `apply_rewinds`: what it
                // hides never reached this loop.
                | SessionEntry::Rewind { .. } => {}
            }
        }
        // A cut can land in the middle of a turn — the person aims at the
        // sentence they answered, not at a step. What is left has to be a
        // history a provider accepts, so the last half-written step goes: a
        // call without its result is a request that never leaves. Only after a
        // rewind, so a file an old build left mid-turn keeps loading as it did.
        if entries
            .iter()
            .any(|entry| matches!(entry, SessionEntry::Rewind { .. }))
        {
            trim_unfinished_tail(&mut history);
        }
        let persisted_entries = session.load()?;
        // The project's lists (design 2026-09-18): this session's own comes
        // back hooked; a session without one is told which free lists are
        // there, and takes one only on purpose.
        let todo_store = TodoStore::new(todo_path.parent().unwrap_or(&base_dir));
        let todo_list = todo_store.hooked_by(&sid).unwrap_or_default();
        // A skill the reflection proposed after the last turn: the agent is
        // told on this one turn only, so "sí, guárdala" can be acted on and an
        // unrelated reply lets it lapse (design 2026-10-31).
        let (skill_proposal_note, skill_saved_note) = if is_subagent {
            (None, None)
        } else {
            let store = crate::skill_proposals::SkillProposals::in_state_dir(
                &crate::session::session_state_dir(&base_dir, &sid),
            );
            (
                crate::skill_proposals::proposal_note(&store.take_pending()),
                // Accepted from the screen since the last turn: the agent
                // never saw it happen.
                crate::skill_proposals::saved_note(&store.take_saved_untold()),
            )
        };
        let free_lists_note = if todo_list.list_id().is_empty() {
            let free = todo_store.free_unfinished(&sid);
            (!free.is_empty()).then(|| {
                let lines = free
                    .iter()
                    .map(|list| format!("- {}", list.headline()))
                    .collect::<Vec<_>>()
                    .join("\n");
                format!(
                    "This project has todo lists that no session holds, with work left:\n{lines}\n\
                     None of them is yours. If your task continues one, ask the person before \
                     taking it with todo_take; otherwise todo_create starts your own."
                )
            })
        } else {
            None
        };
        if !todo_list.is_empty() {
            // The panel shows the list from the start, not from the first
            // todo call: a session reopened with pending work shows it.
            let _ = event_tx.try_send(AgentMessage::TodoUpdated {
                items: todo_list.read().to_vec(),
            });
        }
        let permission_mode = agent_definition
            .as_ref()
            .map(|definition| definition.permission_mode.clone())
            .unwrap_or_else(|| config.permission_mode.clone());
        // P2 — `auto` is the ceiling. A user profile (or a surface) can hand a
        // child `yolo`, but nothing reviews a child and nobody answers its
        // prompt, so `yolo` must not reach it. Read-only stays read-only, and a
        // `plan` parent narrows every child to `plan` (lote 24).
        let permission_mode = if is_subagent {
            super::subagent_policy::ceiling_mode(&permission_mode, parent_permission_mode.as_ref())
        } else {
            permission_mode
        };
        let mode_block = Agent::permission_mode_system_prompt(&permission_mode);
        // General to specific: who you are and how to work, then the role this
        // agent plays, then what it may do. The tool block goes after all of it
        // (below). It used to be the reverse — the model met ~170 lines of tools
        // before learning who it was.
        // Memory as the session first saw it; what was saved since rides the
        // tail as a system reminder (same as skills, below).
        let mut memory_note = None;
        let system_prompt = match memory_prompt.filter(|m| !m.trim().is_empty()) {
            Some(memory) => {
                let (memory, note) = session_frozen_block(
                    &crate::session::session_state_dir(&base_dir, &sid).join("memory_prompt.md"),
                    &memory,
                    "Memory saved or updated since this conversation began:",
                );
                memory_note = note;
                format!("{}\n\n{}", system_prompt, memory)
            }
            None => system_prompt,
        };
        let system_prompt = match &agent_definition {
            Some(definition) if !definition.system_prompt.trim().is_empty() => {
                format!(
                    "{}\n\n## Your role\n{}\n\n{}",
                    system_prompt.trim(),
                    definition.system_prompt.trim(),
                    mode_block
                )
            }
            _ => format!("{}\n\n{}", system_prompt.trim(), mode_block),
        };

        // P2 — a child is told, before it hits the wall, what it cannot do and
        // whom to ask instead. It goes into the CHILD's instructions, never
        // into the coordinator's: the coordinator's prompt is the provider's
        // cache prefix, and it carries the same list in the spawn result.
        //
        // Lote 24 — a `plan` child gets the plan paragraph too: it is read-only,
        // and the one thing it may write is the plan, in that folder.
        let system_prompt = if is_subagent {
            format!(
                "{}\n\n{}",
                system_prompt,
                super::subagent_policy::child_instructions(
                    coordinator_session_id.is_some(),
                    (permission_mode == PermissionMode::Plan).then_some(plans_dir.as_path()),
                )
            )
        } else {
            system_prompt
        };

        // Inject profile listing into coordinator system prompt (not for sub-agents)
        let mut system_prompt = if !is_subagent {
            let with_profiles = match user_generation.as_ref() {
                Some(ucfg) if !ucfg.profiles.is_empty() => {
                    format!("{}{}", system_prompt, build_profile_listing(&ucfg.profiles))
                }
                _ => system_prompt,
            };
            // The providers a worker can be put on, always: a coordinator told
            // it may name `provider` + `model` needs the names it may write.
            format!(
                "{}{}",
                with_profiles,
                build_spawn_provider_listing(&provider_catalog)
            )
        } else {
            system_prompt
        };

        // Read once: the switches the prompt is built with are the ones the
        // agent compares against for mid-session changes.
        let connectors_seen = blazer_common::connectors::ConnectorsConfig::load();
        // The MCP hint is part of the head too, and a surface that rebuilds
        // the agent every turn decides its presence from a fresh read of its
        // connectors: a read that fails once must not add or remove the hint —
        // and the `mcp_call` tool it carries — under a running conversation.
        // Frozen at the first build, like the memory block and the skills
        // listing; the absence is frozen too.
        let mcp_summary_hint = session_frozen_hint(
            &crate::session::session_state_dir(&base_dir, &sid).join("mcp_summary_hint.md"),
            mcp_summary_hint,
        );
        // Before the list is filtered on it: the executor below sets the same
        // flag, but too late for the first agent after a restart.
        if knowledge_search.is_some() {
            crate::tools::mark_knowledge_search_available();
        }
        let mut prompt_tools = crate::tools::system_prompt::prompt_tools_from_host_manifest_for(
            host_capabilities_manifest.as_deref(),
            &connectors_seen,
            session_tools,
        );
        if mcp_summary_hint.is_some() && !prompt_tools.contains(&ToolType::McpCall) {
            prompt_tools.push(ToolType::McpCall);
        }
        // Lote 135c, the design's §2.7: the pair is offered where the desk is,
        // and nowhere else — a tool that is offered and then denies everything
        // teaches the model to try it. `should_expose_in_prompt` cannot know
        // about a desk, which is why the answer is here and not in its table.
        if config_keys_desk.is_some() && !is_subagent {
            for tool in [ToolType::ReadConfig, ToolType::SetConfig] {
                if !prompt_tools.contains(&tool) {
                    prompt_tools.push(tool);
                }
            }
        }

        // Whether skills are part of THIS conversation's prompt is decided once,
        // at its first build, and never again (decided 11-12-2026): the index
        // is part of the prefix the provider caches, so flipping it under a
        // running conversation would throw that prefix away for a decision
        // about the person's wish, not about the work. What they want now
        // reaches the model as a note at the tail, and a load is refused while
        // they have them off.
        //
        // The tool is NOT part of that freeze (decided 13-12-2026, tanda A2):
        // it is offered whether the person has skills on or off, so switching
        // them on under a running conversation works then and there — the tool
        // was already in the cached list — and so the list itself never changes
        // because of the switch. Off, `Agent::skills_refusal` answers the model
        // that the person has them off, with the reason.
        let skills_switch_file =
            crate::session::session_state_dir(&base_dir, &sid).join("skills_switch");
        let (skills_in_prompt, skills_switch_moved) =
            session_skills_switch(&skills_switch_file, config.skills_enabled);

        if is_subagent {
            prompt_tools.retain(|t| {
                !matches!(
                    t,
                    ToolType::SubAgent
                        | ToolType::SubAgentInject
                        | ToolType::SubAgentResume
                        | ToolType::AskUser
                        | ToolType::OracleCall
                        | ToolType::SwarmSpawn
                        | ToolType::SwitchMode
                        // A worker reports to its parent. Letting it write
                        // into arbitrary sessions would be a way around
                        // whatever its own parent was denied.
                        | ToolType::ListSessions
                        | ToolType::SendMessage
                )
            });
            // A member may ask its coordinator only when it HAS one; it never
            // answers questions (that is the coordinator's job).
            if coordinator_session_id.is_none() {
                prompt_tools.retain(|t| *t != ToolType::SwarmAskCoordinator);
            }
            prompt_tools.retain(|t| *t != ToolType::SwarmReply);
        } else {
            // Non-members never ask a coordinator; only a swarm coordinator
            // may answer member questions.
            prompt_tools.retain(|t| *t != ToolType::SwarmAskCoordinator);
            if permission_mode != PermissionMode::Swarm {
                prompt_tools.retain(|t| {
                    !matches!(
                        t,
                        ToolType::SwarmReply
                            | ToolType::SwarmPause
                            | ToolType::SwarmMove
                            | ToolType::SwarmMerge
                    )
                });
            }
        }
        // Gate image_analysis: only expose when a vision binding is configured
        // AND the model lacks native vision (delegation scenario). When the model
        // can see images natively, images go straight to the model as content
        // blocks — no need for a separate tool.
        let model_has_vision = native_vision_supported.unwrap_or_else(|| {
            provider_id
                .as_deref()
                .and_then(|pid| provider_catalog.get(pid))
                .map(|cfg| cfg.vision_supported)
                .unwrap_or(false)
        });
        let vision_configured = image_analysis_runtime.is_some();
        crate::tools::system_prompt::filter_image_analysis_tool(
            &mut prompt_tools,
            vision_configured,
            model_has_vision,
        );

        // Enforce AgentDefinition.tools_blocked: this is the runtime allowlist
        // (prompt_tools), so removing a tool here genuinely makes it
        // uninvokable — not merely hidden from the system prompt. Free-text
        // entries (builtin defs and user agent-builder profiles alike) are
        // matched tolerantly: trimmed, case-insensitive against the tool's
        // `name()`, and also resolved through `ToolType::from_name` so
        // aliases work. An entry that matches nothing is ignored rather than
        // erroring — a user typo in the agent-builder must not brick the
        // agent.
        if let Some(definition) = agent_definition.as_ref() {
            prompt_tools.retain(|t| {
                !definition.tools_blocked.iter().any(|blocked| {
                    let blocked = blocked.trim();
                    ToolType::from_name(blocked) == Some(t.clone())
                        || blocked.eq_ignore_ascii_case(t.name())
                })
            });
        }

        let mut skills_note = None;
        let mut skills_switch_note = None;
        // The index is read when the conversation carries skills, and also when
        // the person has just switched them on: the note at the tail names what
        // there is, even though this conversation's prompt has no room for it.
        if skills_in_prompt || skills_switch_moved == Some(true) {
            let skills_prompt = crate::tools::skills::build_skills_prompt_with_options(
                host_capabilities_manifest.as_deref(),
                &crate::tools::skills::SkillDiscoveryOptions {
                    claude_code_skills: config.claude_code_skills_enabled,
                    builtin_customize: config.builtin_customize_skill,
                    // Only a session already coordinating carries the
                    // line. `swarm_spawn` is offered in ordinary modes too
                    // (behind user approval), and putting the contract in
                    // every prompt to cover that costs every session for
                    // the few that spawn — the refusal names the skill, and
                    // reading it is never gated.
                    swarm_tools: permission_mode == PermissionMode::Swarm,
                },
            );
            if skills_in_prompt {
                if let Some(skills_prompt) = skills_prompt.as_deref() {
                    let (frozen, note) = session_skills_listing(
                        &crate::session::session_state_dir(&base_dir, &sid)
                            .join("skills_prompt.md"),
                        skills_prompt,
                    );
                    skills_note = note;
                    system_prompt = format!("{}\n\n{}", system_prompt, frozen);
                }
            }
            if skills_switch_moved == Some(true) {
                skills_switch_note = Some(match skills_prompt {
                    Some(listing) => format!(
                        "{} The ones this machine has now:\n{}",
                        SKILLS_SWITCHED_ON,
                        listing
                    ),
                    None => SKILLS_SWITCHED_ON.to_string(),
                });
            }
        }
        if skills_switch_moved == Some(false) {
            skills_switch_note = Some(SKILLS_SWITCHED_OFF.to_string());
        }

        // The plans listing helps an agent avoid re-planning work a previous
        // session already planned. For an agent whose methodology opens with
        // "your first action is plan_write" it does the opposite, and it lands
        // LAST in the assembled prompt, so its closing line — "use
        // plan_read(filename) to view one before starting related work" — is
        // the most recent instruction the model reads.
        //
        // On 2026-08-23 that is exactly what happened: a research run opened by
        // reading a stale plan left by an earlier run on the same topic, never
        // wrote one of its own, and so never reached the approval gate (which
        // waits on plan_write) or the query planner (which waits on a plan).
        // The whole designed opening — plan, then approval, then search — was
        // skipped because the last line of the prompt invited it to be.
        //
        // A research run's plan is the run's own artifact. Last week's plan on
        // the same subject is not context; it is a wrong answer already
        // written down.
        let plans_listing_would_mislead = agent_definition
            .as_ref()
            .is_some_and(|definition| definition.name == "research");
        // Kept OUT of the system prompt, deliberately.
        //
        // This listing changes whenever anybody writes a plan, and the system
        // prompt is the provider's cache prefix: putting it there means one
        // plan written in one session re-pays prompt processing for every
        // session in the workspace. It also landed last, so its closing line
        // was the most recent instruction the model read — which is how it
        // came to override a mode's own methodology on 2026-08-23.
        //
        // It rides the end of the turn's history instead: after everything
        // cached, so a change costs its own tokens and nothing else's.
        let plans_note = (!plans_listing_would_mislead)
            .then(|| super::build_plans_prompt(&plans_dir))
            .flatten();

        // Surface-provided mode wins; otherwise fall back to the resolved mode
        // the provider catalog carries for (provider_id), else the text protocol.
        let tool_mode = tool_mode
            .or_else(|| {
                provider_id
                    .as_deref()
                    .and_then(|pid| provider_catalog.get(pid))
                    .and_then(|cfg| cfg.tool_mode)
            })
            .unwrap_or_default();

        let (prompt_date, new_day_note) =
            session_prompt_date(&persisted_entries, chrono::Local::now().date_naive());
        // A server's handshake `instructions` are its guide for the model, the
        // way a native connector's `guide.md` is. They are frozen at the
        // conversation's first build, like the memory block and the skills
        // listing: the surfaces rebuild the agent on every turn and re-read
        // their connectors each time, so an unfrozen block would rewrite the
        // cached prefix whenever a server connected late, a connector changed
        // its guide, or a read failed once. What appears or changes later
        // rides the tail as a note, the way `McpDetectionHook` announces a
        // server that appears mid-session. The absence is frozen too: a
        // conversation born without guides does not gain them in its head.
        let mut mcp_note = None;
        let mcp_state_dir = crate::session::session_state_dir(&base_dir, &sid);
        let mcp_block_file = mcp_state_dir.join("mcp_instructions.md");
        let live_mcp_block = mcp_executor
            .as_ref()
            .and_then(|executor| executor.live_mcp_instructions())
            .map(|servers| crate::tools::system_prompt::build_mcp_instructions_block(&servers));
        let system_prompt = match live_mcp_block {
            Some(block) => {
                let (frozen, note) = session_frozen_block(
                    &mcp_block_file,
                    &block,
                    "MCP connectors that connected or changed their guide since this conversation began:",
                );
                // Said once per change, not on every turn: the agent is
                // rebuilt each turn and would recompute the same note from
                // the same frozen file.
                mcp_note = note.and_then(|note| {
                    once_per_change(&mcp_state_dir.join("mcp_instructions_told"), note)
                });
                if frozen.is_empty() {
                    system_prompt
                } else {
                    format!("{system_prompt}\n\n{frozen}")
                }
            }
            None => match std::fs::read_to_string(&mcp_block_file) {
                // No live read this turn (no connector with a guide, or a read
                // that failed): the frozen block stays, so a blip cannot
                // rewrite the prefix either.
                Ok(frozen) if !frozen.is_empty() => format!("{system_prompt}\n\n{frozen}"),
                _ => {
                    // First build with nothing to freeze: remember the
                    // absence, so a server that connects on a later turn is
                    // news at the tail and not a rewrite of the head.
                    if let Some(parent) = mcp_block_file.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::write(&mcp_block_file, "");
                    system_prompt
                }
            },
        };
        let full_system_prompt = format!(
            "{}\n\n{}",
            system_prompt,
            build_tool_definitions_for_mode_on(
                tool_runtime_hint.as_deref(),
                &prompt_tools,
                tool_mode,
                &prompt_date
            )
        );
        // What the prompt just described, to notice a mid-session change.
        let generation_tiers_seen = prompt_tools
            .iter()
            .any(|t| matches!(t, ToolType::GenerateImage | ToolType::GenerateVideo))
            .then(blazer_common::generation::GenerationTiersConfig::load);
        // Runtime context rides the tail of the turn, never the prompt: it is
        // re-derived per build and never persisted, so it cannot drift and it
        // costs its own tokens once instead of invalidating everything cached
        // behind it.
        if let Some(plans_note) = plans_note {
            history.push(ChatMessage::text("user", plans_note));
        }

        let current_tokens = estimate_context_window_tokens(
            &persisted_entries,
            None,
            Some(full_system_prompt.as_str()),
        );

        // The RUNTIME's injection channel: background task completions, and
        // whatever the host puts on it through `Agent::runtime_injection_sender`.
        // Deliberately not the same channel as the human's mid-turn messages —
        // the two are different authors and the session records which is which.
        let (tool_tx, tool_rx) = mpsc::unbounded_channel::<String>();
        let (background_event_tx, background_event_rx) =
            mpsc::unbounded_channel::<BackgroundAgentEvent>();

        // Four-layer merge: builtin → user defaults → user per-type → profile override
        let generation = if let Some(generation) = resolved_generation {
            generation
        } else {
            let builtin = agent_definition
                .as_ref()
                .map(|d| d.generation.clone())
                .unwrap_or_default();
            let agent_name = agent_definition
                .as_ref()
                .map(|d| d.name.as_str())
                .unwrap_or("");
            let merged = if let Some(ref ucfg) = user_generation {
                let with_defaults = builtin.merge(ucfg.defaults.clone());
                with_defaults.merge(ucfg.per_type.get(agent_name).cloned().unwrap_or_default())
            } else {
                builtin
            };
            if let Some(profile_gen) = profile_generation_override {
                merged.merge(profile_gen)
            } else {
                merged
            }
        };
        let tool_tx_for_agent = tool_tx.clone();
        let agent_mcp_tools = mcp_tools.clone();
        // Captured before `config` moves into the Agent — the tool executor
        // needs it to gate the Claude fallback inside skill_read.
        let claude_code_skills_enabled = config.claude_code_skills_enabled;
        let builtin_customize_skill = config.builtin_customize_skill;

        // `prompt_tools` moves into the Agent below; the executor keeps its own
        // copy to describe what this agent can call.
        let offered_tools = prompt_tools.clone();

        Ok(Agent {
            config,
            cache_trace: Default::default(),
            state: AgentState::Idle,
            main_provider,
            compaction_provider,
            oracle_provider,
            mcp_summary_hint,
            mcp_tools: agent_mcp_tools,
            host_capabilities_manifest: host_capabilities_manifest.clone(),
            tool_executor: {
                let mut te = ToolExecutor::new_with_host_capabilities(
                    host_capabilities_manifest,
                    image_analysis_runtime,
                );
                te.injection_tx = Some(tool_tx);
                te.set_offered_tools(&offered_tools);
                te.set_session_tools(session_tools);
                // The conversation's browser, when its surface keeps one: the
                // same window from one message to the next (decision of 11-12,
                // question 24.4).
                if let Some(slot) = browser_session {
                    te.set_browser_session(slot);
                }
                te.set_browser_preference(browser_preference);
                te.set_workspace_dir(workspace_dir.clone());
                te.set_coauthor(coauthor);
                te.set_ledger_user(account.clone());
                te.set_ledger_surface(ledger_surface);
                te.set_ledger_context(
                    sid.clone(),
                    is_subagent,
                    // The conversation a sub-agent was launched from, written
                    // onto every line it files: the server that ends up holding
                    // those lines has none of this machine's session files.
                    is_subagent.then(|| {
                        coordinator_session_id
                            .clone()
                            .unwrap_or_else(|| sid.clone())
                    }),
                );
                te.set_search_keys(search_keys);
                te.set_notice_tx(event_tx.clone());
                te.set_claude_code_skills(claude_code_skills_enabled);
                te.set_builtin_customize_skill(builtin_customize_skill);
                te.set_server_tool_base_url(server_tool_base_url);
                te.set_server_auth_token(server_auth_token);
                te.set_knowledge_search(knowledge_search);
                te.set_designer_desk(designer_desk);
                te.set_model_choices(model_choices.clone());
                te.set_config_desk(config_desk);
                te.set_config_keys_desk(config_keys_desk);
                te.set_project_slug(project_slug);
                te.set_probe_mode(probe_mode);
                te.set_mcp_tools(mcp_tools);
                te.set_mcp_live(mcp_executor.clone());
                // The jail's own extra environment: the person's list plus
                // what this session has already granted. Replaced every turn
                // (the surface reads both fresh), and grown by a yes to
                // `env_request` while the turn runs.
                te.set_jail_pass_env(jail_pass_env.clone());
                te.set_jail_writable_paths(jail_writable_paths.clone());
                te
            },
            mcp_executor,
            event_tx,
            session_write_warned: false,
            host_rx,
            pending_user_response: None,
            research_plan_written: false,
            research_plan_approved: false,
            research_searches_since_tick: 0,
            repeat_guard: Default::default(),
            current_call_arguments: serde_json::Value::Null,
            history,
            loaded_skills,
            swarm_draft: None,
            system_prompt,
            tool_runtime_hint,
            prompt_date,
            last_call_system: None,
            callable_tools: prompt_tools.clone(),
            prompt_tools,
            connectors_seen,
            tool_mode,
            workspace_dir,
            session,
            durable_events,
            permission_mode,
            agent_definition,
            is_subagent,
            person_present,
            concludes_once,
            action_reviewer,
            reviewer_state: crate::reviewer::ReviewerStore::in_state_dir(
                &crate::session::session_state_dir(&base_dir, &sid),
            )
            .load(),
            reviewer_store: crate::reviewer::ReviewerStore::in_state_dir(
                &crate::session::session_state_dir(&base_dir, &sid),
            ),
            todo_list,
            todo_reminder: TodoReminder::in_state_dir(&crate::session::session_state_dir(
                &base_dir, &sid,
            )),
            todo_store,
            plans_dir,
            compaction_config,
            current_tokens,
            hooks,
            pending_system_reminders: new_day_note
                .into_iter()
                .chain(free_lists_note)
                .chain(memory_note)
                .chain(mcp_note)
                .chain(skills_note)
                .chain(skills_switch_note)
                .chain(skill_saved_note)
                .chain(skill_proposal_note)
                .collect(),
            guides_delivered: std::collections::HashSet::new(),
            generation_tiers_seen,
            pending_user_reminders: Vec::new(),
            pending_injection_images: Vec::new(),
            steer_pending: None,
            pending_approval_payload: None,
            cancel: cancel_token.unwrap_or_else(CancellationToken::new),
            turn_token: CancellationToken::new(),
            turn_state: blazer_common::llm::TurnState::new(),
            current_tool_cancel: None,
            turn_pause_reason: None,
            turn_aborted_by_lifetime: false,
            injection_rx,
            injection_box,
            tool_injection_rx: Some(tool_rx),
            tool_injection_tx: tool_tx_for_agent,
            background_event_tx,
            background_event_rx,
            files_read_this_session: std::collections::HashSet::new(),
            line_edit_previews: std::collections::HashSet::new(),
            oracle_call_count: 0,
            rewind_store: crate::tools::rewind::RewindStore::new(),
            coordinator_session_id,
            peer_registry,
            session_peers,
            peer_rx,
            // Member registry: scoped to the COORDINATOR session (stable across
            // turns) for top-level agents, so live members stay reachable after
            // the coordinator's turn closes and its per-turn Agent is dropped.
            // Sub-agents never coordinate, so they get a private fresh registry.
            running_subagents: if is_subagent {
                std::sync::Arc::new(crate::swarm_registry::SwarmRegistry::new())
            } else {
                crate::swarm_registry::registry_for_session(&sid)
            },
            swarm_events_tx,
            coordinator_notice_tx,
            swarm_context: None,
            model_name,
            provider_id,
            billed_by_relay,
            ledger,
            spend_meter,
            native_vision_supported,
            history_len_at_turn_start: 0,
            native_turn_tail: Vec::new(),
            wire_turn_anchor: None,
            wire_turn_id: None,
            wire_turn_written: 0,
            generation,
            // Lote 75 — the child's policy reads the mode its parent runs in.
            parent_permission_mode: parent_permission_mode.clone(),
            task_brief: task_brief.clone(),
            user_generation: user_generation.clone().unwrap_or_default(),
            provider_catalog,
            model_choices,
            cached_context_token_estimate: current_tokens,
            // No real provider call has happened yet in this Agent instance —
            // the decision falls back to the full estimate until the first
            // one reports usage.
            real_input_token_baseline: None,
            recent_toolcall_signatures: std::collections::VecDeque::with_capacity(3),
            // A goal outlives the Agent: the TUI builds one per message.
            active_goal: if is_subagent {
                None
            } else {
                super::goal::GoalStore::in_state_dir(&crate::session::session_state_dir(
                    &base_dir, &sid,
                ))
                .load()
            },
            goal_evidence: std::collections::VecDeque::new(),
            goal_rounds: 0,
            goal_review: None,
            goal_rounds_at_check: 0,
            goal_idle_checks: 0,
            recent_goal_diffs: std::collections::VecDeque::with_capacity(
                super::goal::STAGNATION_WINDOW,
            ),
            recent_goal_errors: std::collections::VecDeque::with_capacity(
                super::goal::STAGNATION_WINDOW,
            ),
            skills_used_this_turn: Vec::new(),
            workspace_exec_used_this_turn: false,
            workspace_keep_proposed: false,
            turn_toolcall_batches: std::collections::HashSet::new(),
            skill_reflection_cadence: Default::default(),
            oracle_used_this_turn: false,
        })
    }
}

impl Default for AgentBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a whole `WireTurn` with no name on it is the end of a turn that was
/// left open, written after the next one began.
///
/// A turn told to stop can still be inside a tool, and files older than the
/// turn's name hold such ends (10-12). It opens with that turn's first message
/// and repeats calls its steps already put before this turn. Both, because one
/// alone is not proof: a person says «sigue» twice, and some models call every
/// first call `call_0`.
fn ends_another_turn(
    messages: &[ChatMessage],
    left_open: &[ChatMessage],
    before: &[ChatMessage],
) -> bool {
    let Some(first) = messages.first() else {
        return false;
    };
    if !left_open
        .iter()
        .any(|open| open.role == first.role && open.content == first.content)
    {
        return false;
    }
    let calls = |messages: &[ChatMessage]| -> std::collections::HashSet<String> {
        messages
            .iter()
            .flat_map(|message| message.tool_calls.iter().flatten())
            .map(|call| call.id.clone())
            .collect()
    };
    !calls(messages).is_disjoint(&calls(before))
}

/// Tool names the runtime writes as notices of its own, never as a call the
/// model made: a sub-agent's report and a refused call arrive as `ToolCall`
/// entries, and in the turn in flight they travel as a plain message rather than
/// as a native pair.
fn is_runtime_notice_tool(name: &str) -> bool {
    matches!(
        name,
        "sub_agent_result" | "sub_agent_refusal" | "swarm_member_result" | "swarm_message"
    )
}

/// Put a call and its result back together as the native pair a provider takes,
/// for a turn that has no `WireTurn` of its own.
///
/// The entries hold everything the pair needs — the tool's name and arguments,
/// and what it said — but their display forms are what a native model copies
/// when it reads them: `<tool_call>{…}` written inside an answer, and a result
/// signed by the person as `[Tool: x]`. It imitates that shape instead of
/// calling (audit 2026-12-03, finding 4: 2 of 18 turns, 94 of 316 calls). The
/// result keeps its `[Tool: x]` head because that is what the turn in flight
/// sent; what disappears is the message written in the user's name.
fn push_native_tool_result(
    history: &mut Vec<ChatMessage>,
    name: &str,
    args: &serde_json::Value,
    result: &str,
    rebuilt_calls: &mut usize,
) {
    // Deterministic on purpose: a provider caches bytes, and two loads of the
    // same file must build the same request.
    let id = format!("rebuilt_{rebuilt_calls}");
    *rebuilt_calls += 1;
    let call = blazer_common::llm::NativeToolCall {
        id: id.clone(),
        name: name.to_string(),
        arguments: args.clone(),
    };
    // The answer that asked for it is the last assistant message before this
    // batch of results.
    let mut at = history.len();
    while at > 0 && history[at - 1].role == "tool" {
        at -= 1;
    }
    if at > 0 && history[at - 1].role == "assistant" {
        let answer = &mut history[at - 1];
        if answer.tool_calls.is_none() {
            // Its calls were rendered into its text for the text protocol; the
            // prose is what is left once they are items again.
            answer.content = super::visible_answer_text(&answer.content);
        }
        match answer.tool_calls {
            Some(ref mut calls) => calls.push(call),
            None => answer.tool_calls = Some(vec![call]),
        }
    } else {
        history.push(ChatMessage::assistant_tool_calls("", vec![call]));
    }
    history.push(ChatMessage::tool_result(
        id,
        format!("[Tool: {name}]\n{result}\n\n"),
    ));
}

/// The date a session's prompt states, and the note to give it when that is
/// no longer today.
///
/// The prompt sits at the head of every cached prefix, so it states the day
/// the session STARTED (from its `SessionStart` entry), which never changes.
/// A session still running on a later day is told the real date at the tail of
/// the turn, where it costs a few tokens instead of the whole cache. A new
/// session, or one whose start cannot be read, simply states today.
/// The skills listing a session keeps for its whole life, like its date.
///
/// The listing sits in the system prompt, the head of the provider's cache
/// prefix. Skill reflection saves skills after ordinary turns, so the listing
/// changed under a running session and the next call re-read everything
/// behind it: 375,964 tokens at 0% cached, $0.17, for a `/compact` on
/// 2026-10-26 (and a model at $4/M would have made it ~$1.50). The first
/// build of a session stores the listing; later builds reuse it and say
/// what changed in a note at the tail, which costs only its own tokens.
/// What the model hears when the person switches skills off under a running
/// conversation: it cannot use them, and it should not try.
pub(crate) const SKILLS_SWITCHED_OFF: &str = "The person has switched skills off for this conversation: do not use a skill, do not load one, and do not propose or change one. Anything that tries is refused with this same reason. Carry on without them.";

/// And when they switch them back on: what is there to use.
pub(crate) const SKILLS_SWITCHED_ON: &str = "The person has switched skills back on for this conversation: use them when a task matches one. The tool that reads them is in your list, and it works now; this conversation's prompt was built without the index, so the listing above is what there is.";

/// Whether this conversation's prompt carries the skills index — frozen at its
/// first build — and, when the switch has moved since the model was last told,
/// which way it moved.
///
/// The index is part of the prefix the provider caches, so flipping it under a
/// conversation would throw that prefix away to carry out a decision about the
/// person's wish, not about the work. What they want now travels to the model
/// as a note at the tail instead (decided 11-12-2026), and
/// `Agent::skills_refusal` refuses a load while they have them off. The tool
/// itself does not freeze: it is offered either way (decided 13-12-2026), so
/// switching them on gives them in the turn that follows.
///
/// The file holds both answers — `prompt=` (what the conversation was built
/// with) and `told=` (the last switch the model heard) — so a conversation
/// reopened after a restart keeps its prefix and the note is said once, not on
/// every turn.
pub(crate) fn session_skills_switch(
    stored: &std::path::Path,
    live: bool,
) -> (bool, Option<bool>) {
    let read = |line: &str| -> Option<bool> {
        match line.trim() {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        }
    };
    let parsed = std::fs::read_to_string(stored).ok().and_then(|text| {
        let mut prompt = None;
        let mut told = None;
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("prompt=") {
                prompt = read(value);
            } else if let Some(value) = line.strip_prefix("told=") {
                told = read(value);
            }
        }
        prompt.zip(told)
    });
    let Some((in_prompt, told)) = parsed else {
        // A first build, or a file nobody can read back: the conversation is
        // what the person has chosen, and the model is about to see it.
        write_skills_switch(stored, live, live);
        return (live, None);
    };
    if told == live {
        return (in_prompt, None);
    }
    write_skills_switch(stored, in_prompt, live);
    (in_prompt, Some(live))
}

fn write_skills_switch(stored: &std::path::Path, in_prompt: bool, told: bool) {
    let name = |value: bool| if value { "on" } else { "off" };
    if let Some(parent) = stored.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(
        stored,
        format!("prompt={}\ntold={}\n", name(in_prompt), name(told)),
    );
}

pub(crate) fn session_skills_listing(
    stored: &std::path::Path,
    current: &str,
) -> (String, Option<String>) {
    session_frozen_block(
        stored,
        current,
        "Skills saved or updated since this conversation began (read one with skill_read before relying on it):",
    )
}

/// A prompt block that may change under a running session (skills, memory)
/// kept as it was at the session's first build; what was added since comes
/// back as a note for the tail. See `session_skills_listing`.
pub(crate) fn session_frozen_block(
    stored: &std::path::Path,
    current: &str,
    heading: &str,
) -> (String, Option<String>) {
    let frozen = match std::fs::read_to_string(stored) {
        Ok(text) => text,
        Err(_) => {
            if let Some(parent) = stored.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(stored, current);
            return (current.to_string(), None);
        }
    };
    if frozen == current {
        return (frozen, None);
    }
    let added: Vec<&str> = current
        .lines()
        .filter(|line| !line.trim().is_empty() && !frozen.lines().any(|f| f == *line))
        .collect();
    let note = (!added.is_empty()).then(|| format!("{heading}\n{}", added.join("\n")));
    (frozen, note)
}

/// The MCP hint a conversation was built with, frozen at its first build.
/// `None` (no hint) is frozen too: an empty file remembers the absence, so a
/// connector read that fails on a later turn cannot add the hint back under a
/// running conversation — it would rewrite the cached prefix.
fn session_frozen_hint(stored: &std::path::Path, live: Option<String>) -> Option<String> {
    match std::fs::read_to_string(stored) {
        Ok(text) => (!text.is_empty()).then_some(text),
        Err(_) => {
            if let Some(parent) = stored.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(stored, live.as_deref().unwrap_or(""));
            live
        }
    }
}

/// Gate a tail note so it is said once per change, not on every turn. The
/// surfaces rebuild the agent each turn and recompute the note from the same
/// frozen file, so without a marker the same reminder would be injected again
/// and again. `told` holds the last noted text; a note equal to it is silent.
fn once_per_change(told_file: &std::path::Path, note: String) -> Option<String> {
    if std::fs::read_to_string(told_file).ok().as_deref() == Some(note.as_str()) {
        return None;
    }
    if let Some(parent) = told_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(told_file, &note);
    Some(note)
}

pub(crate) fn session_prompt_date(
    entries: &[SessionEntry],
    today: chrono::NaiveDate,
) -> (String, Option<String>) {
    let started = entries.iter().find_map(|entry| match entry {
        SessionEntry::SessionStart { ts, .. } => chrono::DateTime::parse_from_rfc3339(ts)
            .ok()
            .map(|at| at.with_timezone(&chrono::Local).date_naive()),
        _ => None,
    });
    match started {
        Some(day) if day < today => (
            day.format("%Y-%m-%d").to_string(),
            Some(format!(
                "This conversation started on {}; today's local date is now {}.",
                day.format("%Y-%m-%d"),
                today.format("%Y-%m-%d")
            )),
        ),
        _ => (today.format("%Y-%m-%d").to_string(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An agent nobody capped carries no step ceiling (decision of 10-12): the
    /// turn ends when the context says so, or when one of the loop's guards
    /// fires — never because a number shipped with the build.
    #[test]
    fn an_agent_nobody_capped_has_no_step_ceiling() {
        let store = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(store.path().to_path_buf())
            .session_id("no-step-ceiling".into())
            .build(event_tx)
            .expect("agent builds");
        assert_eq!(
            agent.config.max_iterations, None,
            "a chat turn with no agent file and no profile has no step ceiling"
        );
    }

    /// Decision 10.3: the client says at the start which preview shapes it can
    /// paint, and that word reaches the model — in the tool's own description
    /// when the provider carries schemas, and beside the tool list when the
    /// prompt is the only place the model reads them.
    #[test]
    fn the_surface_says_which_previews_it_can_paint_and_the_prompt_says_it_back() {
        use blazer_common::ask::AskPreviewKind;

        let store = tempfile::TempDir::new().unwrap();
        let build = |kinds: Vec<AskPreviewKind>, id: &str| {
            let (event_tx, _event_rx) = mpsc::channel(8);
            AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(store.path().to_path_buf())
                .session_id(id.into())
                .with_ask_previews(kinds)
                .build(event_tx)
                .expect("agent builds")
        };

        let terminal = build(vec![AskPreviewKind::Text], "ask-previews-terminal");
        let prompt = terminal.combined_system_prompt();
        assert!(
            prompt.contains("never for a yes/no"),
            "the rule of use must reach the model: {prompt}"
        );
        assert!(
            prompt.contains("character drawing") && !prompt.contains("self-contained page"),
            "a terminal is told about text alone: {prompt}"
        );

        let web = build(
            vec![AskPreviewKind::Text, AskPreviewKind::Html],
            "ask-previews-web",
        );
        let prompt = web.combined_system_prompt();
        assert!(prompt.contains("isolated frame"), "{prompt}");

        // Nobody said anything: no previews are promised.
        let silent = build(Vec::new(), "ask-previews-none");
        let prompt = silent.combined_system_prompt();
        assert!(prompt.contains("cannot show previews"), "{prompt}");
    }

    /// ...and an agent that asks for one still gets it: `max_steps` is the
    /// person's promise, not something the default takes away.
    #[test]
    fn an_agent_that_asks_for_a_ceiling_gets_it() {        let store = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(store.path().to_path_buf())
            .session_id("step-ceiling".into())
            .max_iterations(3)
            .build(event_tx)
            .expect("agent builds");
        assert_eq!(agent.config.max_iterations, Some(3));
    }

    // Memory saved mid-session moved the head of the cached prefix, so the
    // next call re-read the whole conversation (same as skills, 2026-10-26).
    #[test]
    fn a_session_keeps_the_memory_it_started_with() {
        let store = tempfile::TempDir::new().unwrap();
        let build = |memory: &str| {
            let (event_tx, _event_rx) = mpsc::channel(8);
            AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(store.path().to_path_buf())
                .session_id("memory-freeze".into())
                .memory_prompt(memory.into())
                .build(event_tx)
                .expect("agent builds")
        };
        let first = build("## Memory\n- usa jobs=4");
        let second = build("## Memory\n- usa jobs=4\n- nunca push sin validar");
        assert_eq!(
            first.combined_system_prompt(),
            second.combined_system_prompt()
        );
        assert!(second.combined_system_prompt().contains("usa jobs=4"));
        assert!(!second.combined_system_prompt().contains("nunca push"));
        assert!(second
            .pending_system_reminders
            .iter()
            .any(|note| note.contains("nunca push sin validar")));
    }

    /// Lote 110 — the session's two doors reach the agent twice: the executor
    /// that answers the call, and the prompt the model reads. The host
    /// manifest below offers every tool, so what is missing was filtered by
    /// the switch and by nothing else.
    #[test]
    fn the_sessions_switches_reach_the_executor_and_the_prompt() {
        let store = tempfile::TempDir::new().unwrap();
        let build = |switches: crate::tools::SessionTools| {
            let (event_tx, _event_rx) = mpsc::channel(8);
            let available: Vec<_> = ToolType::all()
                .iter()
                .filter(|t| !matches!(t, ToolType::Canvas | ToolType::CanvasEdit))
                .map(|t| serde_json::json!({ "id": t.name() }))
                .collect();
            let manifest = serde_json::json!({
                "runtime": { "surface": "tui", "workload": "coding" },
                "tools": { "available": available },
            })
            .to_string();
            AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(store.path().to_path_buf())
                .session_id("switches".into())
                .host_capabilities_manifest(manifest)
                .session_tools(switches)
                .build(event_tx)
                .expect("agent builds")
        };

        let closed = build(crate::tools::SessionTools::CLOSED);
        assert_eq!(closed.tool_executor.session_tools(), crate::tools::SessionTools::CLOSED);
        assert!(!closed.prompt_tools.contains(&ToolType::BrowserOpen));
        assert!(!closed.prompt_tools.contains(&ToolType::DesktopUi));
        assert!(!closed.combined_system_prompt().contains("Acting on the person's behalf"));

        let opened = build(crate::tools::SessionTools {
            browser: true,
            computer_use: true,
            run_script: true,
        });
        assert!(opened.tool_executor.browser_enabled());
        assert!(opened.tool_executor.computer_use_enabled());
        // The tools reach the allowlist the parser and the executor read — the
        // line in the prompt is behind `tool_search` now — and the rules for
        // acting in the person's name reach the prompt, which is what a switch
        // that changed nothing was losing (P1/P2, lote 115).
        assert!(opened.prompt_tools.contains(&ToolType::BrowserOpen));
        assert!(opened.prompt_tools.contains(&ToolType::DesktopUi));
        let prompt = opened.combined_system_prompt();
        assert!(prompt.contains("Acting on the person's behalf"), "{prompt}");
    }

    /// Decision of 11-12, question 24.4: the browser is the conversation's,
    /// not the message's. A surface that keeps one slot per conversation hands
    /// the same one to every agent it builds, so the second message finds the
    /// window the first one opened — its tab, its logins — instead of a fresh
    /// one. An agent nobody hands a slot to still gets its own, which is the
    /// old behaviour and the safe default.
    #[test]
    fn the_browser_belongs_to_the_conversation_and_outlives_the_message() {
        let store = tempfile::TempDir::new().unwrap();
        let slot: crate::tools::BrowserSlot =
            Arc::new(tokio::sync::Mutex::new(Default::default()));

        let build = |slot: Option<crate::tools::BrowserSlot>, session: &str| {
            let (event_tx, _event_rx) = mpsc::channel(8);
            let mut builder = AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(store.path().to_path_buf())
                .session_id(session.into());
            if let Some(slot) = slot {
                builder = builder.browser_session(slot);
            }
            builder.build(event_tx).expect("agent builds")
        };

        let first = build(Some(Arc::clone(&slot)), "conversation");
        assert!(
            Arc::ptr_eq(&first.tool_executor.browser_session, &slot),
            "the agent drives the conversation's browser"
        );
        // What the first message left in the slot is what the next one reads:
        // this is the state a live browser keeps (its profile, its tab).
        #[cfg(feature = "browser")]
        {
            first
                .tool_executor
                .browser_session
                .try_lock()
                .expect("nothing is driving the browser in a test")
                .last_connect_url = Some("http://127.0.0.1:9222".to_string());
        }
        drop(first);

        let second = build(Some(Arc::clone(&slot)), "conversation");
        assert!(
            Arc::ptr_eq(&second.tool_executor.browser_session, &slot),
            "the second message of the conversation finds the same browser"
        );
        #[cfg(feature = "browser")]
        assert_eq!(
            second
                .tool_executor
                .browser_session
                .try_lock()
                .unwrap()
                .last_connect_url
                .as_deref(),
            Some("http://127.0.0.1:9222"),
            "and what the first one left there"
        );

        // Two conversations do not share a browser, and a surface that says
        // nothing gets the old behaviour.
        let other = build(None, "another-conversation");
        assert!(!Arc::ptr_eq(
            &other.tool_executor.browser_session,
            &slot
        ));
        assert!(!Arc::ptr_eq(
            &other.tool_executor.browser_session,
            &second.tool_executor.browser_session
        ));
    }

    /// A TUI in `server` mode must hand its ACCOUNT credential to the agent:
    /// `BLAZER_INTERNAL_TOKEN` only exists inside the server process, so a
    /// request built from the TUI without this token goes out unauthenticated.
    #[test]
    fn the_agent_hands_its_account_credential_to_server_side_tool_calls() {
        let store = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(store.path().to_path_buf())
            .session_id("server-tool-credential".into())
            .server_tool_base_url(Some("http://127.0.0.1:9".into()))
            .server_auth_token(Some("account-credential".into()))
            .build(event_tx)
            .expect("agent builds");
        assert_eq!(
            agent.tool_executor.server_auth_token_for_test().as_deref(),
            Some("account-credential")
        );
    }

    /// The listing is only worth writing if the coordinator's own prompt
    /// carries it: `/agents` and the config file are the person's side, this is
    /// the agent's. Before this test nobody checked the seam at all.
    #[test]
    fn the_coordinators_prompt_lists_the_profiles_with_what_they_are_for() {
        let store = tempfile::TempDir::new().unwrap();
        let mut generation = UserAgentGenerationConfig::default();
        generation.profiles.insert(
            "oraculo".into(),
            crate::UserAgentProfile {
                base: "plan".into(),
                name: Some("Oráculo".into()),
                description: Some("answers the hard questions about the cache".into()),
                provider: Some("chatgpt".into()),
                ..Default::default()
            },
        );
        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(store.path().to_path_buf())
            .session_id("profile-listing".into())
            .user_generation(generation)
            .build(event_tx)
            .expect("agent builds");

        let prompt = agent.combined_system_prompt();
        assert!(
            prompt.contains(
                "- oraculo (base: plan, provider: chatgpt) — Oráculo: answers the hard \
                 questions about the cache"
            ),
            "the coordinator must be able to name the profile and say what it is for: {prompt}"
        );
    }

    /// A coordinator that can be told `provider` + `model` needs to know what
    /// this machine has, or it invents names and learns from a refusal. One
    /// line per provider, its default model beside it: the whole catalogue
    /// would be hundreds of ids on every request.
    #[test]
    fn the_coordinators_prompt_says_which_providers_a_worker_can_run_on() {
        use blazer_common::llm::{ProviderConfig, ProviderKind};
        let store = tempfile::TempDir::new().unwrap();
        let mut catalog = std::collections::HashMap::new();
        for (id, model) in [("chatgpt", "gpt-6.2-sol"), ("primo", "inkling-2-mini")] {
            catalog.insert(
                id.to_string(),
                ProviderConfig {
                    provider: ProviderKind::OpenAiCompat,
                    base_url: format!("http://127.0.0.1:1/{id}/v1"),
                    model_name: Some(model.to_string()),
                    ..Default::default()
                },
            );
        }
        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(store.path().to_path_buf())
            .session_id("provider-listing".into())
            .provider_catalog(catalog)
            .build(event_tx)
            .expect("agent builds");

        let prompt = agent.combined_system_prompt();
        assert!(
            prompt.contains("chatgpt → gpt-6.2-sol") && prompt.contains("primo → inkling-2-mini"),
            "the coordinator must know which providers it can hand work to: {prompt}"
        );
        assert!(
            prompt.contains("provider"),
            "and what to pass to say so: {prompt}"
        );
    }

    #[test]
    fn a_session_keeps_the_skills_listing_it_started_with() {
        let dir = tempfile::TempDir::new().unwrap();
        let stored = dir.path().join("state").join("skills_prompt.md");
        let first = "## Skills\n- design — layouts\n";
        assert_eq!(
            session_skills_listing(&stored, first),
            (first.to_string(), None)
        );

        let later = "## Skills\n- design — layouts\n- rollout — new language\n";
        let (listing, note) = session_skills_listing(&stored, later);
        assert_eq!(listing, first, "the prompt head does not move");
        let note = note.expect("the new skill is announced at the tail");
        assert!(note.contains("- rollout — new language"));
        assert!(!note.contains("design"));
    }

    /// 11-12-2026 (13.4): the skills switch is decided once, at the
    /// conversation's first build. Flipping it under a running conversation
    /// must not rewrite the cached prefix; the model hears it at the tail, once
    /// per change, and a load is refused while it is off.
    #[test]
    fn the_skills_switch_is_frozen_at_the_conversations_first_build() {
        let dir = tempfile::TempDir::new().unwrap();
        let stored = dir.path().join("state").join("skills_switch");

        // The conversation begins with skills on.
        assert_eq!(session_skills_switch(&stored, true), (true, None));

        // Turned off mid-conversation: the prompt keeps the index and the
        // tools it was built with, and the model is told once.
        let (in_prompt, moved) = session_skills_switch(&stored, false);
        assert!(in_prompt, "the prefix does not move");
        assert_eq!(moved, Some(false), "turning them off is news");

        // Still off on the next turn: nothing new to say.
        assert_eq!(session_skills_switch(&stored, false), (true, None));

        // Back on: news again, and the prompt is still the one it began with.
        assert_eq!(session_skills_switch(&stored, true), (true, Some(true)));
        assert_eq!(session_skills_switch(&stored, true), (true, None));
    }

    /// A conversation that began with skills off keeps them out of its prompt
    /// even after the person turns them on: what it was built with is what it
    /// sends, and the switch is a note.
    #[test]
    fn a_conversation_that_began_without_skills_keeps_them_out_of_its_prompt() {
        let dir = tempfile::TempDir::new().unwrap();
        let stored = dir.path().join("state").join("skills_switch");

        assert_eq!(session_skills_switch(&stored, false), (false, None));
        assert_eq!(
            session_skills_switch(&stored, true),
            (false, Some(true)),
            "the index stays out and the model is told skills are on"
        );
    }

    /// An unreadable or hand-damaged file is not a reason to break a
    /// conversation: it reads as a first build.
    #[test]
    fn a_damaged_skills_switch_file_reads_as_the_first_build() {
        let dir = tempfile::TempDir::new().unwrap();
        let stored = dir.path().join("state").join("skills_switch");
        std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
        std::fs::write(&stored, "not a switch\nnor this\n").unwrap();

        assert_eq!(session_skills_switch(&stored, true), (true, None));
        assert_eq!(session_skills_switch(&stored, false), (true, Some(false)));
    }

    fn start_entry(ts: &str) -> SessionEntry {
        SessionEntry::SessionStart {
            session_id: "s".into(),
            project_dir: None,
            ts: ts.into(),
        }
    }

    /// The prompt states the day the session STARTED, so a conversation that
    /// crosses midnight keeps its cached prefix; the new day is a tail note.
    #[test]
    fn the_prompt_date_is_the_sessions_first_day() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 10, 8).unwrap();
        let started = start_entry(
            &chrono::NaiveDate::from_ymd_opt(2026, 10, 7)
                .unwrap()
                .and_hms_opt(12, 0, 0)
                .unwrap()
                .and_local_timezone(chrono::Local)
                .unwrap()
                .to_rfc3339(),
        );
        let (date, note) = session_prompt_date(&[started], today);
        assert_eq!(date, "2026-10-07");
        let note = note.expect("a session older than today hears the new date");
        assert!(note.contains("2026-10-08"), "{note}");

        let (date, note) = session_prompt_date(&[], today);
        assert_eq!(date, "2026-10-08", "a new session states today");
        assert!(note.is_none());

        let (date, _) = session_prompt_date(&[start_entry("not a date")], today);
        assert_eq!(
            date, "2026-10-08",
            "an unreadable start falls back to today"
        );
    }
    use crate::agent::goal_judge_test_support::FakeLlmProvider;

    /// An MCP manager stand-in: enough to answer what the prompt asks it.
    struct FakeMcpInstructions(Vec<(String, String)>);

    #[async_trait::async_trait]
    impl crate::agent::McpToolExecutor for FakeMcpInstructions {
        async fn call_mcp_tool(
            &self,
            _server: &str,
            _tool: &str,
            _arguments: serde_json::Value,
        ) -> anyhow::Result<String> {
            Ok(String::new())
        }

        fn live_mcp_instructions(&self) -> Option<Vec<(String, String)>> {
            Some(self.0.clone())
        }
    }

    /// An MCP estate with two connectors, enough to see which ones an agent
    /// was given.
    struct FakeMcpEstate;

    #[async_trait::async_trait]
    impl crate::agent::McpToolExecutor for FakeMcpEstate {
        async fn call_mcp_tool(
            &self,
            server: &str,
            tool: &str,
            _arguments: serde_json::Value,
        ) -> anyhow::Result<String> {
            Ok(format!("{server}/{tool}"))
        }

        fn live_mcp_tools(&self) -> Option<Vec<crate::tools::search::McpToolEntry>> {
            [("kicad", "open_board"), ("correo", "mail_read")]
                .into_iter()
                .map(|(server, tool)| crate::tools::search::McpToolEntry {
                    server_name: server.to_string(),
                    tool_name: tool.to_string(),
                    description: format!("{tool} of {server}"),
                    input_schema: serde_json::json!({"type": "object"}),
                    annotations: Default::default(),
                })
                .collect::<Vec<_>>()
                .into()
        }

        fn live_mcp_instructions(&self) -> Option<Vec<(String, String)>> {
            Some(vec![
                ("kicad".to_string(), "Mira primero la versión.".to_string()),
                ("correo".to_string(), "Busca la cuenta primero.".to_string()),
            ])
        }

        fn knows_mcp_server(&self, name: &str) -> bool {
            matches!(name, "kicad" | "correo")
        }
    }

    // A conversation that starts with a server connected carries that server's
    // `instructions` from the first turn, the way a native connector's guide
    // does.
    #[test]
    fn a_new_conversation_prompt_carries_the_servers_instructions() {
        let store = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(store.path().to_path_buf())
            .session_id("mcp-instructions".into())
            .mcp_executor(Arc::new(FakeMcpInstructions(vec![(
                "correo".to_string(),
                "Busca primero la cuenta; los ids son `acc-1`.".to_string(),
            )])))
            .build(event_tx)
            .expect("agent builds");
        let prompt = agent.combined_system_prompt();
        assert!(
            prompt.contains("<mcp_instructions server=\"correo\">"),
            "{prompt}"
        );
        assert!(prompt.contains("los ids son `acc-1`"), "{prompt}");
    }

    /// Lote 259: the surfaces rebuild the agent on every turn and re-read their
    /// connectors each time, so a connector that appears between two turns —
    /// one that finished connecting in the background, one the server just
    /// published — used to rewrite the system prompt and throw away the
    /// cached prefix. Now the head stays byte-identical and the news rides the
    /// tail.
    #[test]
    fn a_connector_that_appears_mid_session_is_tail_news_and_not_a_new_head() {
        let store = tempfile::TempDir::new().unwrap();
        let build = |guide: Option<&str>| {
            let (event_tx, _event_rx) = mpsc::channel(8);
            let mut builder = AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(store.path().to_path_buf())
                .session_id("mcp-freeze-appears".into());
            if let Some(guide) = guide {
                builder = builder.mcp_executor(Arc::new(FakeMcpInstructions(vec![(
                    "correo".to_string(),
                    guide.to_string(),
                )])));
            }
            builder.build(event_tx).expect("agent builds")
        };

        // Turn one: no connector with a guide yet. Turn two: it is up.
        let first = build(None);
        let second = build(Some("Busca la cuenta primero."));
        assert_eq!(
            first.combined_system_prompt(),
            second.combined_system_prompt(),
            "the head does not move when a connector appears mid-session"
        );
        assert!(
            !second.combined_system_prompt().contains("mcp_instructions"),
            "the new guide stays out of the head: {}",
            second.combined_system_prompt()
        );
        assert!(
            second
                .pending_system_reminders
                .iter()
                .any(|note| note.contains("Busca la cuenta primero.")),
            "the new guide is announced at the tail: {:?}",
            second.pending_system_reminders
        );

        // Turn three, nothing new: the note is not repeated.
        let third = build(Some("Busca la cuenta primero."));
        assert_eq!(first.combined_system_prompt(), third.combined_system_prompt());
        assert!(
            !third
                .pending_system_reminders
                .iter()
                .any(|note| note.contains("Busca la cuenta primero.")),
            "the same news is not told again: {:?}",
            third.pending_system_reminders
        );
    }

    /// A connector that changes its guide between two turns (edited on the
    /// server, a local server that reconnected) must not rewrite the head
    /// either: the conversation keeps the guide it started with and hears the
    /// change at the tail.
    #[test]
    fn a_connector_guide_that_changes_mid_session_keeps_the_head() {
        let store = tempfile::TempDir::new().unwrap();
        let build = |guide: &str| {
            let (event_tx, _event_rx) = mpsc::channel(8);
            AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(store.path().to_path_buf())
                .session_id("mcp-freeze-changes".into())
                .mcp_executor(Arc::new(FakeMcpInstructions(vec![(
                    "correo".to_string(),
                    guide.to_string(),
                )])))
                .build(event_tx)
                .expect("agent builds")
        };

        let first = build("Guía uno.");
        let second = build("Guía dos.");
        assert_eq!(
            first.combined_system_prompt(),
            second.combined_system_prompt(),
            "the head does not move when a guide changes mid-session"
        );
        assert!(
            second.combined_system_prompt().contains("Guía uno."),
            "the conversation keeps the guide it started with"
        );
        assert!(
            !second.combined_system_prompt().contains("Guía dos."),
            "the new guide stays out of the head"
        );
        assert!(
            second
                .pending_system_reminders
                .iter()
                .any(|note| note.contains("Guía dos.")),
            "the change is announced at the tail: {:?}",
            second.pending_system_reminders
        );
    }

    /// The hint's presence is part of the head too: a surface that rebuilds
    /// the agent every turn decides it from a fresh read of its connectors,
    /// and a read that fails once used to add or remove the hint — and the
    /// `mcp_call` tool it carries — under a running conversation.
    #[test]
    fn the_mcp_hint_is_frozen_at_the_conversations_first_build() {
        let store = tempfile::TempDir::new().unwrap();
        let build = |hint: Option<&str>, session: &str| {
            let (event_tx, _event_rx) = mpsc::channel(8);
            let mut builder = AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(store.path().to_path_buf())
                .session_id(session.into());
            if let Some(hint) = hint {
                builder = builder.mcp_summary_hint(hint.to_string());
            }
            builder.build(event_tx).expect("agent builds")
        };

        // Born with the hint, a later turn without it (a read that failed)
        // keeps it.
        let first = build(Some("## MCP Servers\nMCP servers are configured here."), "hint-born-with");
        let second = build(None, "hint-born-with");
        assert_eq!(first.combined_system_prompt(), second.combined_system_prompt());
        assert!(second.combined_system_prompt().contains("MCP servers are configured here."));

        // Born without it, a later turn with it (the server answered) does not
        // gain it mid-conversation.
        let first = build(None, "hint-born-without");
        let second = build(Some("## MCP Servers\nMCP servers are configured here."), "hint-born-without");
        assert_eq!(first.combined_system_prompt(), second.combined_system_prompt());
        assert!(!second.combined_system_prompt().contains("MCP servers are configured here."));
    }

    // Design of 01-12, lote 4 task 5: the `mcp` field of a profile decides
    // which connectors that agent sees, whichever way it asks. A profile that
    // names none is the agent of before, with everything the machine has.
    #[tokio::test]
    async fn a_profile_that_names_its_connectors_sees_only_those() {
        let dir = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let mut definition = crate::agent::builtin_agent_definition("explore").expect("builtin");
        definition.mcp = vec!["kicad".to_string()];
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id("mcp-profile-scope".into())
            .agent_definition(definition)
            .mcp_executor(Arc::new(FakeMcpEstate))
            .build(event_tx)
            .expect("agent builds");
        let executor = agent
            .mcp_executor
            .as_ref()
            .expect("the profile keeps its MCP executor");
        let servers: Vec<String> = executor
            .live_mcp_tools()
            .unwrap()
            .into_iter()
            .map(|entry| entry.server_name)
            .collect();
        assert_eq!(servers, vec!["kicad"], "only the named connector is seen");
        let refused = executor
            .call_mcp_tool("correo", "mail_read", serde_json::json!({}))
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("profile"), "{refused}");
        // The prompt only carries the guide of the connector the profile names.
        let prompt = agent.combined_system_prompt();
        assert!(prompt.contains("<mcp_instructions server=\"kicad\">"), "{prompt}");
        assert!(!prompt.contains("Busca la cuenta primero."), "{prompt}");
    }

    /// Build an agent whose session already has one plan on disk, and return
    /// the system prompt it was given.
    fn prompt_with_an_existing_plan(agent_name: &str) -> String {
        let dir = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let session_id = format!("plans-listing-{agent_name}");
        let plans_dir = crate::session::session_plans_dir(dir.path(), &session_id);
        std::fs::create_dir_all(&plans_dir).unwrap();
        std::fs::write(
            plans_dir.join("alternativas-a-molex-mega-fit.md"),
            "# Alternativas a Molex Mega-Fit\n\nleft behind by an earlier run\n",
        )
        .unwrap();
        let definition = AgentDefinition {
            name: agent_name.into(),
            description: "under test".into(),
            system_prompt: "You are under test.".into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: Some(10),
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        };
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id(session_id)
            .agent_definition(definition)
            .build(event_tx)
            .expect("agent builds");
        // Everything the model reads, not just the cacheable half: the plans
        // listing deliberately rides the turn's tail rather than the system
        // prompt, and the question this answers is "was it shown", not "where".
        let mut seen = agent.system_prompt.clone();
        for message in &agent.history {
            seen.push('\n');
            seen.push_str(&message.content);
        }
        seen
    }

    fn agent_named(agent_name: &str, dir: &std::path::Path) -> Agent {
        let (event_tx, _event_rx) = mpsc::channel(8);
        let definition = AgentDefinition {
            name: agent_name.into(),
            description: "under test".into(),
            system_prompt: "You are under test.".into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: Some(10),
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        };
        AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.to_path_buf())
            .session_id(format!("gate-{agent_name}"))
            .agent_definition(definition)
            .build(event_tx)
            .expect("agent builds")
    }

    /// The research order is plan → approval → search, and it is enforced
    /// where tools run rather than asked for in the prompt.
    ///
    /// Both the design spec and its implementation plan left this to the
    /// wording "then STOP and wait for the user's approval". A prompt line is
    /// not a gate: on 2026-08-23 a run searched without ever writing a plan or
    /// asking anyone, and no stage that waits on the plan ever ran.
    #[test]
    fn a_research_run_cannot_search_before_it_has_a_plan() {
        let dir = tempfile::TempDir::new().unwrap();
        let agent = agent_named("research", dir.path());
        let refusal = agent
            .research_step_out_of_order(ToolType::WebSearch)
            .expect("searching with no plan must be refused");
        assert!(
            refusal.contains("plan_write"),
            "the refusal must name the step that was missed: {refusal}"
        );
    }

    #[test]
    fn a_research_run_cannot_search_before_the_user_approves() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        let refusal = agent
            .research_step_out_of_order(ToolType::WebFetch)
            .expect("searching before approval must be refused");
        assert!(
            refusal.contains("`propose_plan`"),
            "the refusal must name the gate, by its real name: {refusal}"
        );
    }

    #[test]
    fn an_approved_plan_opens_the_network() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        agent.research_plan_approved = true;
        assert!(agent
            .research_step_out_of_order(ToolType::WebSearch)
            .is_none());
        // Writing the plan is never the step being gated.
        assert!(agent
            .research_step_out_of_order(ToolType::PlanWrite)
            .is_none());
    }

    /// Answering a clarification is not approving a plan.
    ///
    /// The run loop used to flip `research_plan_approved` on ANY answered
    /// `ask_user`, on the theory that "the first answered ask IS the gate".
    /// It was not: a legitimate clarification opened the network, and so did
    /// pressing Rechazar.
    #[test]
    fn answering_a_clarification_does_not_approve_the_plan() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        // A clarification was asked and answered — that is NOT the gate.
        agent.note_user_answer_for_test(ToolType::AskUser, "en español");
        assert!(
            agent
                .research_step_out_of_order(ToolType::WebSearch)
                .is_some(),
            "an answered clarification must not open the network"
        );
    }

    #[test]
    fn rejecting_the_plan_does_not_approve_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        agent.note_user_answer_for_test(ToolType::ProposePlan, "Rechazar");
        assert!(
            agent
                .research_step_out_of_order(ToolType::WebSearch)
                .is_some(),
            "Rechazar must leave the gate shut"
        );
    }

    #[test]
    fn approving_the_plan_opens_the_network() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        agent.note_user_answer_for_test(ToolType::ProposePlan, "Aceptar");
        assert!(agent
            .research_step_out_of_order(ToolType::WebSearch)
            .is_none());
    }

    #[test]
    fn the_refusal_points_at_propose_plan_not_ask_user() {
        let dir = tempfile::TempDir::new().unwrap();
        let agent = agent_named("research", dir.path());
        let refusal = agent
            .research_step_out_of_order(ToolType::WebSearch)
            .expect("no plan yet, so this must refuse");
        assert!(refusal.contains("plan_write"));

        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        let refusal = agent
            .research_step_out_of_order(ToolType::WebSearch)
            .expect("written but not approved, so this must refuse");
        assert!(
            refusal.contains("propose_plan"),
            "the refusal must name the tool that actually opens the gate, got: {refusal}"
        );
        assert!(
            !refusal.contains("ask_user"),
            "ask_user is for clarifications and must not be offered as the gate"
        );
    }

    /// A refusal that names a tool which does not exist is worse than no
    /// refusal: the model reaches for the name it was just given, gets
    /// "not a tool available in this turn", and has nowhere left to go.
    ///
    /// Both refusals said `ask_user_question`. The tool is called `ask_user`.
    /// A capable model worked it out on 2026-08-24; a smaller one would have
    /// looped against a name we invented.
    #[test]
    fn every_remedy_names_a_tool_that_exists() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        let mut remedies = vec![agent
            .research_step_out_of_order(ToolType::WebSearch)
            .expect("a plan-less search is refused")];
        agent.research_plan_written = true;
        remedies.push(
            agent
                .research_step_out_of_order(ToolType::WebSearch)
                .expect("an unapproved search is refused"),
        );

        let known: Vec<&str> = ToolType::all().iter().map(|tool| tool.name()).collect();
        for remedy in &remedies {
            for quoted in remedy.split('`').skip(1).step_by(2) {
                assert!(
                    known.contains(&quoted),
                    "the remedy names `{quoted}`, which is not a tool: {remedy}"
                );
            }
        }
    }

    #[test]
    fn the_order_is_only_imposed_on_research_turns() {
        let dir = tempfile::TempDir::new().unwrap();
        let agent = agent_named("build", dir.path());
        assert!(
            agent
                .research_step_out_of_order(ToolType::WebSearch)
                .is_none(),
            "an ordinary turn must still be able to search"
        );
    }

    /// A research run writes its own plan with `plan_write` in step one, so
    /// the scaffolding must not write a second one from the final response.
    ///
    /// Verified on 2026-08-26: `state/plans/20260826-154156_research-plan.md`,
    /// 7613 bytes, written the minute the run ended — the finished report,
    /// filed as a plan.
    #[test]
    fn a_research_run_does_not_get_a_plan_written_on_its_behalf() {
        let dir = tempfile::TempDir::new().unwrap();
        let agent = agent_named("research", dir.path());
        assert!(
            !agent.should_autowrite_plan(),
            "the research agent writes its own plan with plan_write; a second \
             one written from the final report is the report filed as a plan"
        );
    }

    #[test]
    fn an_ordinary_plan_mode_turn_still_gets_one() {
        let dir = tempfile::TempDir::new().unwrap();
        let agent = agent_named("build", dir.path());
        assert!(agent.should_autowrite_plan());
    }

    /// The original reason for the predicate, kept: a role forbidden to call
    /// `plan_write` must not get a plan written on its behalf either.
    #[test]
    fn a_role_that_may_not_write_plans_still_gets_none_written_for_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("investigate", dir.path());
        if let Some(definition) = agent.agent_definition.as_mut() {
            definition.tools_blocked = vec!["plan_write".to_string()];
        }
        assert!(!agent.should_autowrite_plan());
    }

    /// A research run that answers a sub-question and never closes it hears
    /// about it.
    ///
    /// Verified on 2026-08-26: all four sub-questions of `plan.md` still
    /// `- [ ]` when the run ended, after 20+ tool calls and 55 pieces of
    /// evidence, with `plan_edit` never called once. The prompt already asks
    /// for the tick ("tick it off with plan_edit"); asking is not enough.
    #[test]
    fn ticking_nothing_earns_a_reminder_eventually() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        agent.research_plan_approved = true;
        // The first few searches are just work.
        for _ in 0..4 {
            assert!(agent.research_tick_reminder(ToolType::WebSearch).is_none());
        }
        // By the fifth with nothing ticked, say something.
        let reminder = agent
            .research_tick_reminder(ToolType::WebSearch)
            .expect("five searches and not one sub-question closed");
        assert!(reminder.contains("plan_edit"), "{reminder}");
        assert!(reminder.contains("- [x]"), "{reminder}");
    }

    #[test]
    fn ticking_one_resets_the_count() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        agent.research_plan_approved = true;
        for _ in 0..4 {
            agent.research_tick_reminder(ToolType::WebSearch);
        }
        agent.research_tick_reminder(ToolType::PlanEdit);
        assert!(
            agent.research_tick_reminder(ToolType::WebSearch).is_none(),
            "closing a sub-question buys the run a fresh run of searches"
        );
    }

    /// The run this was written for made 20+ calls. A guard that says its
    /// piece at a fixed handful of counts and then goes quiet forever —
    /// which is the shape of `repeat_guard`'s escalating thresholds — would
    /// have been silent for most of it. So the reminder recurs for as long as
    /// the run keeps searching without closing anything, and the later ones
    /// name the count.
    #[test]
    fn a_run_that_keeps_ignoring_it_keeps_hearing_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        agent.research_plan_approved = true;
        let reminders: Vec<String> = (0..15)
            .filter_map(|_| agent.research_tick_reminder(ToolType::WebSearch))
            .collect();
        assert_eq!(reminders.len(), 3, "one every five searches: {reminders:?}");
        assert!(
            reminders[2].contains("15"),
            "a later reminder names the count it has reached: {}",
            reminders[2]
        );
    }

    /// Reading, writing and thinking are not searching. Only the calls that
    /// spend the run's budget on new evidence move the count.
    #[test]
    fn only_reaching_for_evidence_counts() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        agent.research_plan_approved = true;
        for _ in 0..10 {
            assert!(agent.research_tick_reminder(ToolType::ReadFile).is_none());
        }
        // …and the searches that follow start from zero, not from ten.
        for _ in 0..4 {
            assert!(agent.research_tick_reminder(ToolType::WebFetch).is_none());
        }
        assert!(agent.research_tick_reminder(ToolType::WebFetch).is_some());
    }

    /// Before the gate opens there is nothing that could have been answered,
    /// and the searches reaching this point were refused by
    /// `research_step_out_of_order` anyway. Reminding the run to tick a box
    /// there would be advice about the wrong problem.
    #[test]
    fn a_run_still_waiting_on_its_gate_is_not_nagged() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        for _ in 0..10 {
            assert!(agent.research_tick_reminder(ToolType::WebSearch).is_none());
        }
    }

    #[test]
    fn an_ordinary_turn_is_never_reminded() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("build", dir.path());
        for _ in 0..10 {
            assert!(agent.research_tick_reminder(ToolType::WebSearch).is_none());
        }
    }

    /// Same rule as every other remedy: a note that names a tool which does
    /// not exist sends the model somewhere it cannot go.
    #[test]
    fn the_reminder_names_only_tools_that_exist() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut agent = agent_named("research", dir.path());
        agent.research_plan_written = true;
        agent.research_plan_approved = true;
        let reminders: Vec<String> = (0..10)
            .filter_map(|_| agent.research_tick_reminder(ToolType::WebSearch))
            .collect();
        assert_eq!(reminders.len(), 2, "the soft one and the loud one");
        let known: Vec<&str> = ToolType::all().iter().map(|tool| tool.name()).collect();
        for reminder in &reminders {
            for quoted in reminder.split('`').skip(1).step_by(2) {
                assert!(
                    known.contains(&quoted) || quoted.contains("[ ]") || quoted.contains("[x]"),
                    "the reminder names `{quoted}`, which is not a tool: {reminder}"
                );
            }
        }
    }

    /// A research plan is pinned to its own session even when the workspace
    /// would otherwise share it — which is how eight plans from six sessions
    /// ended up in one pile for a new run to pick the wrong one out of.
    #[test]
    fn a_research_plan_is_private_to_its_session() {
        let dir = tempfile::TempDir::new().unwrap();
        let workspace = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let definition = AgentDefinition {
            name: "research".into(),
            description: "under test".into(),
            system_prompt: "You are under test.".into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: Some(10),
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        };
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id("private-plan".into())
            .workspace_root(workspace.path().to_path_buf())
            .agent_definition(definition)
            .build(event_tx)
            .expect("agent builds");
        assert!(
            !agent.plans_dir.starts_with(workspace.path()),
            "a research plan must not land in the shared workspace pile: {:?}",
            agent.plans_dir
        );
        assert!(
            agent.plans_dir.starts_with(dir.path()),
            "it belongs to the session: {:?}",
            agent.plans_dir
        );
    }

    /// One web chat as a server builds it: a shared workspace root for the file
    /// tools, and an explicit scope for where plans and todos live.
    fn web_agent(
        store: &std::path::Path,
        shared_workspace: &std::path::Path,
        session_id: &str,
        scope: PlansScope,
        agent_name: &str,
    ) -> Agent {
        let (event_tx, _event_rx) = mpsc::channel(8);
        let definition = AgentDefinition {
            name: agent_name.into(),
            description: "under test".into(),
            system_prompt: "You are under test.".into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: Some(10),
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        };
        AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(store.to_path_buf())
            .session_id(session_id.to_string())
            .workspace_root(shared_workspace.to_path_buf())
            .plans_scope(scope)
            .agent_definition(definition)
            .build(event_tx)
            .expect("agent builds")
    }

    fn everything_the_model_reads(agent: &Agent) -> String {
        let mut seen = agent.system_prompt.clone();
        for message in &agent.history {
            seen.push('\n');
            seen.push_str(&message.content);
        }
        seen
    }

    /// The bug of 2026-09-28: every web chat shared one workspace root, so a
    /// plan written for one project was offered to another. A plan belongs to
    /// the project; the other project neither lists it, reads it, nor is told
    /// about it in its prompt.
    #[test]
    fn a_project_plan_is_not_visible_to_another_project() {
        let store = tempfile::TempDir::new().unwrap();
        let shared = tempfile::TempDir::new().unwrap();
        let projects = tempfile::TempDir::new().unwrap();
        let stream_deck = projects.path().join("stream-deck");
        let cooking = projects.path().join("cooking");

        let writer = web_agent(
            store.path(),
            shared.path(),
            "chat-a",
            PlansScope::Dir(stream_deck.clone()),
            "build",
        );
        writer
            .execute_plan_tool(
                ToolType::PlanWrite,
                &serde_json::json!({"title": "Plan del stream deck", "content": "# Plan del stream deck\n"}),
            )
            .unwrap();

        // Same project, another chat: sees it.
        let sibling = web_agent(
            store.path(),
            shared.path(),
            "chat-b",
            PlansScope::Dir(stream_deck),
            "build",
        );
        assert!(everything_the_model_reads(&sibling).contains("plan-del-stream-deck"));

        // Another project: sees nothing.
        let other = web_agent(
            store.path(),
            shared.path(),
            "chat-c",
            PlansScope::Dir(cooking),
            "build",
        );
        let seen = everything_the_model_reads(&other);
        assert!(
            !seen.contains("stream-deck"),
            "leaked into the prompt: {seen}"
        );
        assert!(
            !seen.contains("stream deck"),
            "leaked into the prompt: {seen}"
        );
        let listed = other
            .execute_plan_tool(ToolType::PlanList, &serde_json::json!({}))
            .unwrap();
        assert!(!listed.contains("stream"), "plan_list leaked: {listed}");
        assert!(other
            .execute_plan_tool(
                ToolType::PlanRead,
                &serde_json::json!({"filename": "plan-del-stream-deck"}),
            )
            .is_err());
        // The shared workspace root is untouched: nothing landed there.
        assert!(!shared.path().join("plans").exists());
        assert!(!shared.path().join("todos.json").exists());
        assert!(other.todo_store.dir().starts_with(projects.path()));
        assert!(!sibling.todo_store.dir().starts_with(shared.path()));
    }

    /// A chat outside any project gets a plans dir of its own, and its todos.
    #[test]
    fn a_chat_without_a_project_keeps_its_plans_to_itself() {
        let store = tempfile::TempDir::new().unwrap();
        let shared = tempfile::TempDir::new().unwrap();
        let first = web_agent(
            store.path(),
            shared.path(),
            "loose-1",
            PlansScope::Session,
            "build",
        );
        let second = web_agent(
            store.path(),
            shared.path(),
            "loose-2",
            PlansScope::Session,
            "build",
        );
        assert_ne!(first.plans_dir, second.plans_dir);
        assert_ne!(first.todo_store.dir(), second.todo_store.dir());
        assert!(first.plans_dir.starts_with(store.path()));
        assert!(first.todo_store.dir().starts_with(store.path()));
        first
            .execute_plan_tool(
                ToolType::PlanWrite,
                &serde_json::json!({"title": "Solo mio", "content": "# Solo mio\n"}),
            )
            .unwrap();
        let listed = second
            .execute_plan_tool(ToolType::PlanList, &serde_json::json!({}))
            .unwrap();
        assert!(!listed.contains("solo-mio"), "{listed}");
    }

    /// Research stays private to its run whatever scope the host asks for.
    #[test]
    fn research_stays_per_session_under_a_project_scope() {
        let store = tempfile::TempDir::new().unwrap();
        let shared = tempfile::TempDir::new().unwrap();
        let project = tempfile::TempDir::new().unwrap();
        let agent = web_agent(
            store.path(),
            shared.path(),
            "research-1",
            PlansScope::Dir(project.path().to_path_buf()),
            "research",
        );
        assert!(
            agent.plans_dir.starts_with(store.path()),
            "{:?}",
            agent.plans_dir
        );
        assert!(!agent.plans_dir.starts_with(project.path()));
    }

    /// Without the option nothing changes: the local workspace keeps its plans.
    #[test]
    fn the_default_scope_is_still_the_local_workspace() {
        let store = tempfile::TempDir::new().unwrap();
        let workspace = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(store.path().to_path_buf())
            .session_id("tui".into())
            .workspace_root(workspace.path().to_path_buf())
            .build(event_tx)
            .expect("agent builds");
        assert!(agent.plans_dir.starts_with(workspace.path()));
        assert!(agent.todo_store.dir().starts_with(workspace.path()));
    }

    /// A research run must write its own plan, so it is never shown the plans
    /// an earlier run left behind.
    ///
    /// The listing lands last in the assembled prompt, and it closes with "use
    /// plan_read(filename) to view one before starting related work" — which
    /// contradicts the research methodology's opening line and, being the most
    /// recent instruction, wins. On 2026-08-23 a run opened by reading a stale
    /// plan on the same subject, never wrote one, and therefore never reached
    /// the approval gate or the query planner: both wait on plan_write.
    #[test]
    fn a_research_run_is_never_offered_an_earlier_runs_plan() {
        let prompt = prompt_with_an_existing_plan("research");
        assert!(
            !prompt.contains("Existing plans"),
            "a research turn must not be handed previous plans: {prompt}"
        );
        assert!(
            !prompt.contains("alternativas-a-molex-mega-fit.md"),
            "the stale plan leaked into the prompt: {prompt}"
        );
    }

    /// Writing a plan must not change one byte of the system prompt.
    ///
    /// The prompt is the provider's cache prefix. While the plans listing lived
    /// inside it, one plan written in one session re-paid prompt processing for
    /// every session sharing that workspace — a cost nobody could see and
    /// nothing measured.
    #[test]
    fn writing_a_plan_does_not_disturb_the_cache_prefix() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "cache-prefix";
        let plans_dir = crate::session::session_plans_dir(dir.path(), session_id);
        std::fs::create_dir_all(&plans_dir).unwrap();

        let build = || {
            let (event_tx, _event_rx) = mpsc::channel(8);
            AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(dir.path().to_path_buf())
                .session_id(session_id.to_string())
                .build(event_tx)
                .expect("agent builds")
                .system_prompt
                .clone()
        };

        let before = build();
        std::fs::write(plans_dir.join("nuevo.md"), "# Un plan nuevo\n").unwrap();
        let after = build();

        assert_eq!(
            before, after,
            "a plan written elsewhere must not invalidate this session's prefix"
        );
    }

    /// Every other agent still gets the listing — it exists so a coding turn
    /// does not re-plan work that is already written down.
    #[test]
    fn other_agents_still_see_the_plans_that_exist() {
        let prompt = prompt_with_an_existing_plan("build");
        assert!(
            prompt.contains("Existing plans"),
            "the listing must survive for ordinary agents: {prompt}"
        );
    }

    /// Decision of 13-12-2026 (tanda A2): the tool that loads a skill is in the
    /// list whatever the switch says. Off, it answers the model that the person
    /// has them off (`Agent::skills_refusal`); it does not vanish from the
    /// list, because the tool list is part of the cached prefix and a
    /// conversation that changes it pays for the whole prompt again.
    #[test]
    fn the_skill_tools_are_offered_with_the_switch_off_too() {
        let dir = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id("skills-off-tools".into())
            .skills_enabled(false)
            .skills_allowed(false)
            .build(event_tx)
            .expect("agent builds");

        for tool in [
            ToolType::SkillIndex,
            ToolType::SkillRead,
            ToolType::SkillWrite,
            ToolType::SkillRefine,
            ToolType::SkillDelete,
            ToolType::SkillProposals,
        ] {
            assert!(
                agent.prompt_tools.contains(&tool),
                "{tool:?} must be in the list with the switch off: {:?}",
                agent.prompt_tools
            );
        }
    }

    /// And switching them on under a running conversation gives them **then**:
    /// the next turn's list carries them and the model is told, while the
    /// system prompt — the head of the provider's cache — is not rewritten.
    #[test]
    fn switching_skills_on_under_a_conversation_offers_them_without_rewriting_the_prompt() {
        let dir = tempfile::TempDir::new().unwrap();
        let build = |skills: bool, session: &str| {
            let (event_tx, _event_rx) = mpsc::channel(8);
            AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(dir.path().to_path_buf())
                .session_id(session.to_string())
                .skills_enabled(skills)
                .skills_allowed(skills)
                .build(event_tx)
                .expect("agent builds")
        };

        // The conversation begins with them off: that is what its prompt and
        // its switch file say from now on.
        let off = build(false, "skills-mid-conversation");
        let prefix = off.system_prompt.clone();

        // The person switches them on. Same conversation, next turn.
        let on = build(true, "skills-mid-conversation");
        assert!(
            on.prompt_tools.contains(&ToolType::SkillRead),
            "the load works now, not in the next conversation: {:?}",
            on.prompt_tools
        );
        assert_eq!(
            on.system_prompt, prefix,
            "the prefix the provider cached is not rewritten for a switch"
        );
        assert!(
            on.pending_system_reminders
                .iter()
                .any(|note| note.contains("switched skills back on")),
            "the model is told at the tail: {:?}",
            on.pending_system_reminders
        );
    }

    /// `tools_blocked` on an `AgentDefinition` is the enforcement point for
    /// read-only reporter roles (investigate/explore/review): it must strip
    /// the named tool from `prompt_tools` — the actual runtime allowlist —
    /// while leaving unrelated tools untouched. RED until `build()` filters
    /// on it.
    #[test]
    fn tools_blocked_removes_matching_tool_but_keeps_others() {
        let dir = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let definition = AgentDefinition {
            name: "test-reporter".into(),
            description: "a test reporter role".into(),
            system_prompt: "You are a test reporter agent.".into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: Some(10),
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec!["plan_write".into()],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        };
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id("tools-blocked-test".into())
            .agent_definition(definition)
            .build(event_tx)
            .expect("agent builds");

        assert!(
            !agent.prompt_tools.contains(&ToolType::PlanWrite),
            "plan_write must be filtered out by tools_blocked, got: {:?}",
            agent.prompt_tools
        );
        assert!(
            agent.prompt_tools.contains(&ToolType::ReadFile),
            "unrelated tools must remain available, got: {:?}",
            agent.prompt_tools
        );
    }

    /// The first agent a fresh server builds carries the knowledge backend, so
    /// it must offer the knowledge tools like every later one. It did not: the
    /// list was filtered on the process flag before this agent's backend set
    /// it, so the first turn after every restart went out without them, the
    /// second with them, and the changed tool list threw away the whole
    /// prompt cache (live, 30-11: 20k tokens re-read on turn 2).
    #[test]
    fn the_first_agent_with_a_knowledge_backend_offers_the_knowledge_tools() {
        struct NoDocs;
        #[async_trait::async_trait]
        impl crate::KnowledgeSearch for NoDocs {
            async fn search(&self, _: &str, _: &str, _: usize) -> anyhow::Result<String> {
                Ok(String::new())
            }
        }
        // A process that has never injected a backend.
        let previous = crate::tools::set_knowledge_available_for_test(false);
        let dir = tempfile::TempDir::new().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id("first-agent-knowledge".into())
            // What the server hands a web chat turn.
            .host_capabilities_manifest(
                r#"{
                    "runtime": { "surface": "web", "workload": "chat" },
                    "tools": { "available": [
                        {"id": "read_file"}, {"id": "knowledge_search"},
                        {"id": "knowledge_read"}
                    ] }
                }"#
                .into(),
            )
            .knowledge_search(Arc::new(NoDocs))
            .build(event_tx)
            .expect("agent builds");
        crate::tools::set_knowledge_available_for_test(previous);

        assert!(
            agent.prompt_tools.contains(&ToolType::KnowledgeSearch),
            "the knowledge tools must be offered from the first agent, got: {:?}",
            agent.prompt_tools
        );
    }

    /// A turn read back from disk must be the same turn that was written.
    ///
    /// Reasoning is persisted beside the answer but the rebuild dropped it, so
    /// a resumed session carried strictly less than the live one it continued.
    /// Nothing serialises the field on the wire yet, which is exactly why this
    /// went unnoticed — and exactly why it has to be fixed before anything
    /// does: a prefix that is complete when live and short after a resume is
    /// the "sometimes" that costs every cached token.
    #[test]
    fn a_reloaded_assistant_turn_keeps_the_reasoning_it_was_saved_with() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "reload-keeps-thinking";
        let mut store = crate::session::SessionStore::new_in_dir(dir.path(), session_id).unwrap();
        store
            .append(&SessionEntry::User {
                content: "why is the build slow?".into(),
                ts: "1".into(),
                kind: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::Assistant {
                content: "Because the linker runs twice.".into(),
                thinking: Some("check the build graph first".into()),
                ts: "2".into(),
                input_tokens: Some(10),
                output_tokens: Some(5),
                model: Some("test-model".into()),
                provider: Some("test-provider".into()),
                kind: None,
            })
            .unwrap();

        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id(session_id.to_string())
            .workspace_dir(dir.path().to_path_buf())
            .build(event_tx)
            .expect("agent rebuilds from the stored session");

        let assistant = agent
            .history
            .iter()
            .find(|message| message.role == "assistant")
            .expect("the stored assistant turn is in the rebuilt history");
        assert_eq!(assistant.content, "Because the linker runs twice.");
        assert_eq!(
            assistant.thinking.as_deref(),
            Some("check the build graph first"),
            "the reasoning was written to disk and must come back with the turn"
        );
    }

    /// 03-12: la pareja solo se guardaba con `/model`. Una sesión que se quedó
    /// con el modelo por defecto —o que lo heredó de otra— no dejaba rastro, y
    /// al reabrirla volvía a la instalación en vez de a sí misma. El primer
    /// turno la escribe, que es cuando el agente ya sabe con qué va a hablar.
    #[test]
    fn the_first_turn_writes_the_pair_the_session_is_on() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "first-turn-pair";
        let (event_tx, _event_rx) = mpsc::channel(8);
        let _agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .model_name("gpt-6.2-sol".into())
            .provider_id("chatgpt".into())
            .session_store_dir(dir.path().to_path_buf())
            .session_id(session_id.to_string())
            .workspace_dir(dir.path().to_path_buf())
            .build(event_tx)
            .expect("agent builds");

        let pair = crate::session::load_session_model_pair_in_dir(dir.path(), session_id);
        assert_eq!(pair.model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(pair.provider_id.as_deref(), Some("chatgpt"));

        // Y una sesión que ya lo decía no recibe otra línea en cada turno.
        let (event_tx, _event_rx) = mpsc::channel(8);
        let _agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .model_name("gpt-6.2-sol".into())
            .provider_id("chatgpt".into())
            .session_store_dir(dir.path().to_path_buf())
            .session_id(session_id.to_string())
            .workspace_dir(dir.path().to_path_buf())
            .build(event_tx)
            .expect("agent rebuilds");
        let raw = std::fs::read_to_string(
            dir.path()
                .join(session_id)
                .join("conversation.jsonl"),
        )
        .expect("the transcript is there");
        assert_eq!(
            raw.matches("\"provider_id\":\"chatgpt\"").count(),
            1,
            "the pair is written once, not on every turn:\n{raw}"
        );
    }

    /// Lote 175 — `/rewind` cut the screen and left the file whole, so the
    /// agent, which is built anew on every turn and re-reads
    /// `conversation.jsonl`, kept receiving what had been «deleted»: a session
    /// the provider refused stayed refused after the person cut four turns.
    /// The marker the rewind appends is what the load obeys, and nothing is
    /// removed from the file.
    #[test]
    fn a_rewind_keeps_the_cut_turn_out_of_what_the_model_reads() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "rewound-session";
        let mut store = crate::session::SessionStore::new_in_dir(dir.path(), session_id).unwrap();
        for (question, answer) in [
            ("uno", "primera respuesta"),
            ("dos", "segunda respuesta"),
            ("tres", "tercera respuesta"),
        ] {
            store
                .append(&SessionEntry::User {
                    content: question.into(),
                    ts: format!("t-{question}"),
                    kind: None,
                })
                .unwrap();
            store
                .append(&SessionEntry::Assistant {
                    content: answer.into(),
                    thinking: None,
                    ts: format!("ta-{question}"),
                    input_tokens: None,
                    output_tokens: None,
                    model: None,
                    provider: None,
                    kind: None,
                })
                .unwrap();
        }
        // SessionStart is line 1, so the second turn's question is line 4:
        // the person asked to go back to «dos», which removes it and its
        // answer, and leaves the third turn in the file but out of the
        // conversation.
        let anchor = 4;
        drop(store);
        let file = dir.path().join(session_id).join("conversation.jsonl");
        let mut marker = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        use std::io::Write as _;
        writeln!(
            marker,
            "{}",
            serde_json::json!({"type": "rewind", "anchor": anchor, "ts": "t-rewind"})
        )
        .unwrap();
        drop(marker);

        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id(session_id.to_string())
            .workspace_dir(dir.path().to_path_buf())
            .build(event_tx)
            .expect("agent rebuilds from the stored session");

        let seen: Vec<&str> = agent
            .history
            .iter()
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(
            seen,
            vec!["uno", "primera respuesta"],
            "the cut turn is not part of what the model reads"
        );

        // And the file is untouched: a copy, a sync or a later build still
        // have every line.
        let raw = std::fs::read_to_string(&file).unwrap();
        assert!(
            raw.contains("tercera respuesta"),
            "nothing is deleted from the transcript:\n{raw}"
        );
    }

    /// Cutting *before* a compaction leaves it without effect: the summary was
    /// written after the point the person went back to, so it goes with the
    /// turns it had replaced, and the model reads what was there before it ran.
    #[test]
    fn a_rewind_before_a_compaction_leaves_it_without_effect() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "cut-before-compaction";
        let mut store = crate::session::SessionStore::new_in_dir(dir.path(), session_id).unwrap();
        for (question, answer) in [("uno", "primera"), ("dos", "segunda")] {
            store
                .append(&SessionEntry::User {
                    content: question.into(),
                    ts: format!("t-{question}"),
                    kind: None,
                })
                .unwrap();
            store
                .append(&SessionEntry::Assistant {
                    content: answer.into(),
                    thinking: None,
                    ts: format!("ta-{question}"),
                    input_tokens: None,
                    output_tokens: None,
                    model: None,
                    provider: None,
                    kind: None,
                })
                .unwrap();
        }
        // Line 6: everything above is replaced by this summary.
        store
            .append(&SessionEntry::Compaction {
                summary: "resumen de todo".into(),
                part: 1,
                ts: "t-compact".into(),
                rung: None,
                trigger: Some(crate::session::CompactionTrigger::Manual),
                report: None,
                replay_history: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::User {
                content: "tres".into(),
                ts: "t3".into(),
                kind: None,
            })
            .unwrap();
        // Back to «dos» (line 4), which is above the compaction.
        store.append_rewind(4).unwrap();

        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id(session_id.to_string())
            .workspace_dir(dir.path().to_path_buf())
            .build(event_tx)
            .expect("agent rebuilds");

        let seen: Vec<&str> = agent
            .history
            .iter()
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(seen, vec!["uno", "primera"]);
        assert!(
            !seen.iter().any(|line| line.contains("resumen")),
            "the summary left with the turns it replaced: {seen:?}"
        );
    }

    /// Cutting *after* a compaction respects it: the summary still stands in
    /// for everything above, and the model reads it and nothing of the turn
    /// that was cut.
    #[test]
    fn a_rewind_after_a_compaction_keeps_it_there() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "cut-after-compaction";
        let mut store = crate::session::SessionStore::new_in_dir(dir.path(), session_id).unwrap();
        for (question, answer) in [("uno", "primera"), ("dos", "segunda")] {
            store
                .append(&SessionEntry::User {
                    content: question.into(),
                    ts: format!("t-{question}"),
                    kind: None,
                })
                .unwrap();
            store
                .append(&SessionEntry::Assistant {
                    content: answer.into(),
                    thinking: None,
                    ts: format!("ta-{question}"),
                    input_tokens: None,
                    output_tokens: None,
                    model: None,
                    provider: None,
                    kind: None,
                })
                .unwrap();
        }
        store
            .append(&SessionEntry::Compaction {
                summary: "resumen de todo".into(),
                part: 1,
                ts: "t-compact".into(),
                rung: None,
                trigger: Some(crate::session::CompactionTrigger::Manual),
                report: None,
                replay_history: None,
            })
            .unwrap();
        // Line 7: the turn that goes, below the compaction.
        store
            .append(&SessionEntry::User {
                content: "tres".into(),
                ts: "t3".into(),
                kind: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::Assistant {
                content: "tercera".into(),
                thinking: None,
                ts: "ta3".into(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .unwrap();
        store.append_rewind(7).unwrap();

        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id(session_id.to_string())
            .workspace_dir(dir.path().to_path_buf())
            .build(event_tx)
            .expect("agent rebuilds");

        let seen: Vec<&str> = agent
            .history
            .iter()
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(
            seen[0].contains("resumen de todo"),
            "the summary is what the model reads from above the cut: {seen:?}"
        );
        assert!(
            !seen.iter().any(|line| line.contains("tercera")),
            "and not the turn that was cut: {seen:?}"
        );
    }

    /// Design point 5 (2026-09-28): before this, only Auto persisted anything
    /// — Micro and Emergency only mutated the in-memory `self.history`, so a
    /// reload saw everything again, overflowed, and emergency ran a second
    /// time on resume (the 2026-09-16 loop). A persisted Emergency entry now
    /// carries `replay_history`, the EXACT post-rung history, and the loader
    /// must install it verbatim instead of replaying the raw turns it
    /// discarded.
    #[test]
    fn resuming_after_an_emergency_compaction_replays_exactly_what_the_model_saw() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "resume-after-emergency";
        let mut store = crate::session::SessionStore::new_in_dir(dir.path(), session_id).unwrap();

        // Ten turns BEFORE the emergency ran — irrelevant to the model once
        // `replay_history` exists; only the persisted rung matters.
        for i in 0..5 {
            store
                .append(&SessionEntry::User {
                    content: format!("pregunta {i}"),
                    ts: format!("t{i}a"),
                    kind: None,
                })
                .unwrap();
            store
                .append(&SessionEntry::Assistant {
                    content: format!("respuesta {i}"),
                    thinking: None,
                    ts: format!("t{i}b"),
                    input_tokens: None,
                    output_tokens: None,
                    model: None,
                    provider: None,
                    kind: None,
                })
                .unwrap();
        }

        // Exactly what `emergency_compact_history` produced when it ran: a
        // header plus the last two messages.
        let post_emergency_history = vec![
            blazer_common::llm::ChatMessage::text(
                "user",
                "[emergency compaction: 8 messages discarded, keeping the 2 most recent. \
                 Full history is preserved on disk in the session JSONL file.]",
            ),
            blazer_common::llm::ChatMessage::text("user", "pregunta 4"),
            blazer_common::llm::ChatMessage::text("assistant", "respuesta 4"),
        ];
        store
            .append(&SessionEntry::Compaction {
                summary: String::new(),
                part: 1,
                ts: "t-emergency".into(),
                rung: Some(crate::context_metrics::CompactionLevel::Emergency),
                trigger: Some(crate::session::CompactionTrigger::Threshold),
                report: Some(crate::session::CompactionReport {
                    rung: crate::context_metrics::CompactionLevel::Emergency,
                    trigger: crate::session::CompactionTrigger::Threshold,
                    messages_before: 10,
                    messages_after: 3,
                    tokens_before: 500_000,
                    tokens_after: 40,
                    dropped: "8 mensajes descartados, quedan los 2 más recientes".into(),
                    error: None,
                }),
                replay_history: Some(post_emergency_history.clone()),
            })
            .unwrap();

        let (event_tx, _event_rx) = mpsc::channel(8);
        let agent = AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id(session_id.to_string())
            .workspace_dir(dir.path().to_path_buf())
            .build(event_tx)
            .expect("agent rebuilds from the stored session");

        assert_eq!(
            agent.history.len(),
            post_emergency_history.len(),
            "the ten pre-emergency turns must NOT be replayed"
        );
        for (got, want) in agent.history.iter().zip(post_emergency_history.iter()) {
            assert_eq!(got.role, want.role);
            assert_eq!(got.content, want.content);
        }

        let tokens = crate::estimate_conversation_tokens(
            &agent
                .history
                .iter()
                .map(|m| (m.role.clone(), m.content.clone()))
                .collect::<Vec<_>>(),
        );
        assert!(
            tokens < agent.compaction_config.max_context_tokens,
            "reloaded history must not be over the window: {tokens} tokens"
        );
    }

    /// F, 2026-11-11: the emergency threw the session away; the JSONL still
    /// has everything. `/compact undo` appends a marker and the next load
    /// starts above the undone emergencies again. Two consecutive emergencies
    /// (the real shape: the second one did not help) must both be undone by
    /// one command, or the reload would still start from the first one's
    /// truncated replay.
    #[test]
    fn undoing_the_emergencies_brings_back_the_267_messages() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "undo-emergency-267";
        let mut store = crate::session::SessionStore::new_in_dir(dir.path(), session_id).unwrap();

        for index in 0..267 {
            store
                .append(&SessionEntry::User {
                    content: format!("mensaje {index}"),
                    ts: format!("t{index}"),
                    kind: None,
                })
                .unwrap();
        }
        let post_emergency: Vec<blazer_common::llm::ChatMessage> = (257..267)
            .map(|index| blazer_common::llm::ChatMessage::text("user", format!("mensaje {index}")))
            .collect();
        for part in 1..=2 {
            store
                .append(&SessionEntry::Compaction {
                    summary: String::new(),
                    part,
                    ts: format!("compaction-{part}"),
                    rung: Some(crate::context_metrics::CompactionLevel::Emergency),
                    trigger: Some(crate::session::CompactionTrigger::Overflow),
                    report: Some(crate::session::CompactionReport {
                        rung: crate::context_metrics::CompactionLevel::Emergency,
                        trigger: crate::session::CompactionTrigger::Overflow,
                        messages_before: if part == 1 { 267 } else { 609 },
                        messages_after: 11,
                        tokens_before: 134_298,
                        tokens_after: 604,
                        dropped: "emergencia".into(),
                        error: None,
                    }),
                    replay_history: Some(post_emergency.clone()),
                })
                .unwrap();
        }

        let build = || {
            let (event_tx, _event_rx) = mpsc::channel(8);
            AgentBuilder::new()
                .main_provider(Arc::new(FakeLlmProvider {
                    response: "ok".into(),
                }))
                .session_store_dir(dir.path().to_path_buf())
                .session_id(session_id.to_string())
                .workspace_dir(dir.path().to_path_buf())
                .build(event_tx)
                .expect("agent rebuilds from the stored session")
        };

        let before = build();
        assert_eq!(
            before.history.len(),
            post_emergency.len(),
            "without undo the reload starts at the last emergency"
        );

        let report = crate::session::undo_last_emergency_compaction(dir.path(), session_id)
            .unwrap()
            .expect("there is an emergency to undo");
        assert_eq!(report.parts, vec![1, 2]);

        let after = build();
        assert_eq!(
            after.history.len(),
            267,
            "the original conversation is back"
        );
        assert_eq!(after.history[0].content, "mensaje 0");
        assert_eq!(after.history[266].content, "mensaje 266");

        // And a second undo has nothing left to do.
        assert!(
            crate::session::undo_last_emergency_compaction(dir.path(), session_id)
                .unwrap()
                .is_none()
        );
    }
}
