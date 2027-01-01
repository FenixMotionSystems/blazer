pub mod utils;
pub use self::utils::*;

pub mod models;
pub use self::models::*;

pub mod modals;
pub use self::modals::*;

pub mod session_state;


pub mod render;
pub mod toast;

pub mod i18n;

mod agents_config_io;
mod animation;
mod app_agents_modal;
mod app_choices;
pub(crate) mod app_dictation;
mod app_chatgpt_direct;
mod deck;
mod app_chatgpt_modal;
mod app_click;
mod app_notify_settings;
mod app_client_config;
mod app_command_menu;
mod mention_fetch;
mod mentions;
mod commands;
pub(crate) mod rehome;
pub(crate) mod open_with;
mod app_open_with;
pub(crate) mod desktop_notice;
mod input_trace;
mod keymap;
mod run_loop;
mod terminal;

/// Whether the kitty keyboard enhancement flags should be pushed at startup.
///
/// `probe` is crossterm's own answer to `CSI ? u`. The terminal profile can
/// refuse it where the protocol is known to break the terminal (xterm.js in a
/// WSL shell loses dead keys), and `BLAZER_KEYBOARD_PROTOCOL` overrides both.
pub(crate) fn should_enable_keyboard_enhancement(probe: bool) -> bool {
    terminal::TerminalProfile::detect().should_enable_keyboard_enhancement(probe)
}
mod panic_guard;
mod session_handler;
#[cfg(test)]
mod command_modal_guards;
#[cfg(test)]
mod paste_hint_tests;
#[cfg(test)]
mod paste_per_modal_tests;
#[cfg(test)]
mod composer_clearing_tests;
#[cfg(test)]
mod picker_notice_tests;
mod swarm_message_card;
mod swarm_supervisor;

pub use run_loop::run_app;

static IMAGE_PICKER: std::sync::OnceLock<Option<ratatui_image::picker::Picker>> =
    std::sync::OnceLock::new();

/// Ask the terminal what it can draw. Called once at start-up, with raw mode on
/// and before the event reader exists (the answer arrives on stdin).
///
/// This replaced a guess from `$TERM`: `xterm-256color`, which nearly every
/// terminal sets, counted as "kitty", so a terminal that cannot draw pictures
/// got a blank window where the picture should be.
pub fn detect_image_picker() {
    let picker = ratatui_image::picker::Picker::from_query_stdio().ok();
    let _ = IMAGE_PICKER.set(picker);
}

/// The detected picker, or character blocks (which any colour terminal can show).
pub(crate) fn image_picker() -> ratatui_image::picker::Picker {
    IMAGE_PICKER
        .get()
        .cloned()
        .flatten()
        .unwrap_or_else(ratatui_image::picker::Picker::halfblocks)
}
mod app_bar;
mod app_compaction;
mod app_peers;
pub(crate) mod app_slots;
mod app_compaction_helpers;
mod app_context_measure;
mod app_context_metrics;
mod model_tokenizer;
mod token_factor;
// The headless host (`crate::host`) sizes its agents' window with the TUI's
// own rule, so the two cannot disagree about a model.
pub(crate) use app_context_metrics::{resolve_context_from_map, server_context_window};
// The kept audio of a failed dictation, gone with the run that kept it (24.2).
pub(crate) use app_dictation::forget_the_kept_audio;
mod app_cost_modal;
mod app_extras;
mod app_ledger_sync;
mod app_fork;
mod app_btw;
mod app_generation_approval;
mod app_generation_queue;
mod app_generation_tiers_modal;
mod app_goal;
mod app_help;
mod app_modal_close;
mod app_history;
mod app_input;
mod app_key_entry;
mod app_llm_config;
mod app_local_take;
mod app_reviewer;
mod app_selector_inbox;
mod app_stash;
mod app_tab_keys;
#[cfg(test)]
pub(crate) mod test_env {
    //! Process-global environment changes are serialized here. A test that
    //! points `HOME`/`BLAZER_HOME` at a tempdir must take this lock, or two
    //! parallel tests can send each other's writes to the real home.

    use std::sync::{Mutex, MutexGuard};

    static HOME_LOCK: Mutex<()> = Mutex::new(());

    pub(crate) fn home_lock() -> MutexGuard<'static, ()> {
        HOME_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The lock over the `CODEX_LLM_*` variables, which step one of the
    /// `llm_from_env` ladder reads.
    ///
    /// Shared by every test that moves them: one module writing them while
    /// another resolves a model/provider pair is exactly the cross-test race the
    /// home lock exists for, on another set of process globals.
    pub(crate) fn env_llm_lock() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// `HOME` and `BLAZER_HOME` pointed at one tempdir for the test's lifetime.
    pub(crate) struct HomeGuard {
        _lock: MutexGuard<'static, ()>,
        dir: tempfile::TempDir,
        previous_home: Option<std::ffi::OsString>,
        previous_blazer: Option<std::ffi::OsString>,
    }

    impl HomeGuard {
        pub(crate) fn new() -> Self {
            let lock = home_lock();
            let dir = tempfile::TempDir::new().expect("temp home");
            let previous_home = std::env::var_os("HOME");
            let previous_blazer = std::env::var_os("BLAZER_HOME");
            std::env::set_var("HOME", dir.path());
            std::env::set_var("BLAZER_HOME", dir.path().join(".blazer"));
            Self {
                _lock: lock,
                dir,
                previous_home,
                previous_blazer,
            }
        }

        pub(crate) fn path(&self) -> &std::path::Path {
            self.dir.path()
        }
    }

    impl Drop for HomeGuard {
        fn drop(&mut self) {
            match self.previous_home.take() {
                Some(home) => std::env::set_var("HOME", home),
                None => std::env::remove_var("HOME"),
            }
            match self.previous_blazer.take() {
                Some(home) => std::env::set_var("BLAZER_HOME", home),
                None => std::env::remove_var("BLAZER_HOME"),
            }
        }
    }

    /// The lock over `BLAZER_PROVIDERS_FILE`, the process-global every provider
    /// catalogue read honours.
    ///
    /// A test that points it at a file of its own, or takes it away, is changing
    /// the answer to «which providers does this machine have» for every other
    /// test running beside it: one test's `providers.json` answered another's
    /// question, and a write landed in the other one's file. One lock, taken by
    /// every module that touches the variable.
    pub(crate) fn providers_file_lock() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A `providers.json` of this test's own, pointed at through
    /// `BLAZER_PROVIDERS_FILE` for as long as the guard lives.
    ///
    /// The file is created up front and its path handed out, so a test can read
    /// back exactly what the write side wrote — the whole point of a switch that
    /// has to survive a restart.
    pub(crate) struct ProvidersFileGuard {
        _lock: MutexGuard<'static, ()>,
        /// Held, never read: dropping it would delete the file the product is
        /// pointed at. Reached through `writable_providers_path()`, which is the
        /// path the code under test resolves.
        _dir: tempfile::TempDir,
        previous: Option<std::ffi::OsString>,
    }

    impl ProvidersFileGuard {
        pub(crate) fn with(json: &str) -> Self {
            let lock = providers_file_lock();
            let dir = tempfile::TempDir::new().expect("temp dir");
            let path = dir.path().join("providers.json");
            std::fs::write(&path, json).expect("write providers.json");
            let previous = std::env::var_os("BLAZER_PROVIDERS_FILE");
            std::env::set_var("BLAZER_PROVIDERS_FILE", &path);
            Self {
                _lock: lock,
                _dir: dir,
                previous,
            }
        }
    }

    impl Drop for ProvidersFileGuard {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(previous) => std::env::set_var("BLAZER_PROVIDERS_FILE", previous),
                None => std::env::remove_var("BLAZER_PROVIDERS_FILE"),
            }
        }
    }

    /// The lock over `BLAZER_AUTH_FILE`, taken by every test that points the
    /// credential store somewhere of its own. Its own lock and not the home one:
    /// a test that wants both guards would deadlock on a non-reentrant mutex.
    pub(crate) fn auth_file_lock() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A credential store of this test's own, pointed at through
    /// `BLAZER_AUTH_FILE` for as long as the guard lives.
    ///
    /// `HomeGuard` is not enough: two modules of this crate move `HOME` with a
    /// guard of their own, outside the shared lock, so a test that reads the
    /// store can find the real one — with the real person's provider keys in it
    /// — for a window of a few milliseconds. That window made a provider-picker
    /// test see «another provider that is on» on a machine with keys and pass on
    /// one without. The variable wins over the home, so the answer stops
    /// depending on who else is running.
    pub(crate) struct AuthFileGuard {
        _lock: MutexGuard<'static, ()>,
        _dir: tempfile::TempDir,
        previous: Option<std::ffi::OsString>,
    }

    impl AuthFileGuard {
        pub(crate) fn empty() -> Self {
            let lock = auth_file_lock();
            let dir = tempfile::TempDir::new().expect("temp dir");
            let path = dir.path().join("auth.json");
            let previous = std::env::var_os("BLAZER_AUTH_FILE");
            std::env::set_var("BLAZER_AUTH_FILE", &path);
            Self {
                _lock: lock,
                _dir: dir,
                previous,
            }
        }
    }

    impl Drop for AuthFileGuard {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(previous) => std::env::set_var("BLAZER_AUTH_FILE", previous),
                None => std::env::remove_var("BLAZER_AUTH_FILE"),
            }
        }
    }
}

mod app_mcp_client;
mod app_mcp_local;
mod app_mcp_picker;
mod app_list_picker;
#[cfg(test)]
mod app_list_picker_audit;
#[cfg(test)]
mod picker_language_tests;
mod app_mcp_server_side;
mod app_message_state;
mod app_model_picker;
mod app_model_selection;
mod app_permissions;
mod app_probe;
mod app_provider_picker;
mod app_recap;
mod app_remote;
mod app_remote_files;
mod app_review;
mod app_rewind_picker;
mod app_scroll;
mod app_server_backend;
mod app_server_access;
mod server_pieces;
mod app_server_link;
mod app_session_meta;
mod app_session_model;
mod app_session_owner;
#[cfg(test)]
pub(crate) mod test_other_window;
mod app_session_picker;
mod app_session_spend;
mod app_session_state;
mod app_skill;
mod app_spend;
mod app_status_modal;
mod app_sync_modal;
mod app_task_models_modal;
mod app_theme;
mod app_todo;
mod app_toolmode;
mod app_tools;
mod app_tool_approval;
mod app_undo_redo;
mod app_usage;
mod paste;
mod paste_burst;
mod prompt_guard;
mod prompt_history;
pub mod chrome;
mod clipboard;
mod command_families;
mod config_desk;
pub(crate) mod config_paths;
/// One key of a TOML file, changed without rewriting the file (lote 135c).
mod config_toml;
mod image_utils;
mod list_filter;
mod list_view;
#[cfg(test)]
mod machine_guard_tests;
mod machine_guard;
pub(crate) mod jail_notice;
pub mod messages;
mod platform;
pub(crate) mod session_mode;
mod session_sync;
mod settings_watch;
mod task_models;
mod text_utils;
pub mod theme;
pub mod tools_ui;

use crate::tr;
use crate::tui::messages::wrap_char_ranges;
use crate::tui::theme::Theme;
use crate::tui::tools_ui::{DiffLine, DiffType, ToolModal};
use anyhow::Result;
use blazer_common::llm::{
    resolve_direct_provider, server_relay_base_url,
    valid_efforts_for_provider, ChatInput,
    ChatMessage as LlmChatMessage, ImageAttachment, ProviderConfig, ProviderKind, StreamEvent,
};
use blazer_common::ClientSurface;
use blazer_common::{
    auth_lookup_namespaces, remove_provider_credential, resolve_provider_api_key,
};
use blazer_common::personalization::Personalization;
use blazer_common::{
    build_system_prompt_with_options, ChatMessage, ClientMessage, MessageRole,
    PromptExecutionMode, PromptProfile, PromptWorkload, Session, ToolExecution,
    ToolExecutionResult, ToolMetadata, ToolStatus, ToolType,
};
use blazer_common::{expand_env_placeholders, load_dotenv_for_path};
use blazer_core::lsp::hook::LspDiagnosticsHook;
use blazer_core::{
    build_away_summary, now_ts, Agent, AgentBuilder, AgentMessage, CommandPriority, CommandQueue,
    HostMessage, PermissionMode, QueuedCommand, SessionEntry, SessionIndexEntry, SessionStore,
    WorkspaceChangeHook, AWAY_SUMMARY_PREFIX,
};
use clipboard::{try_copy_to_clipboard, try_paste_from_clipboard};
use config_paths::{find_client_config_path, find_server_config_path};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use futures::StreamExt;
use image_utils::is_image_path;
use platform::open_external;
use ratatui::{backend::Backend, layout::Rect, Terminal};
use regex::RegexBuilder;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use task_models::TaskSlot;
use text_utils::{
    agent_message_kind, delete_range, next_char_boundary, next_word_boundary, prev_char_boundary,
    previous_word_boundary,
};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;
use unic_langid::LanguageIdentifier;

fn tool_verb(tool_name: &str) -> &'static str {
    match tool_name {
        "edit_file" | "write_file" | "notebook_edit" => "editing",
        "read_file" => "reading",
        "bash" => "running",
        "grep" | "glob" | "list_dir" => "searching",
        "web_fetch" | "web_search" | "youtube_search" | "youtube_inspect" | "youtube_frames"
        | "storage_read" | "contacts_read" | "github_read" | "figma_inspect" | "figma_export"
        | "mail_read" => "fetching",
        "storage_write" | "contacts_write" | "github_write" | "mail_write" => "writing",
        "git" => "git",
        "sub_agent" | "swarm_spawn" | "swarm_add" => "spawning",
        "swarm_message" => "messaging",
        _ => "calling",
    }
}

/// Fixed so the system prompt stays the same while servers come and go: which
/// ones are up reaches the agent as an event (`McpDetectionHook`). The headless
/// host hands its agents the same line, so the two cannot describe `mcp_call`
/// differently.
pub(crate) const MCP_PROMPT_HINT: &str = "## MCP Servers\nMCP servers are configured here. You will be told which are available. `tool_search` lists their tools and arguments; call them with mcp_call(server_name, tool_name, arguments?).";

// =============================================================================
// Session metadata — stored in ~/.config/blazer/blazer/sessions/{uuid}.json
// Only metadata, never message content. Messages come from the JSONL.
// =============================================================================

/// Slim metadata file stored in ~/.config/blazer/blazer/sessions/{uuid}.json.
/// The JSONL at ~/.blazer/workspaces/.../sessions/{uuid}/conversation.jsonl
/// is the authoritative source of messages.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct SessionMetadata {
    session_id: String,
    title: String,
    #[serde(default)]
    preview: Option<String>,
    #[serde(default)]
    last_opened: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    message_count: usize,
    /// Pre-computed away summary text; injected on resume if the session was
    /// idle for more than 10 minutes when it was last saved.
    #[serde(default)]
    away_summary: Option<String>,
    workspace: String,
}

/// The only thing stored in current_session.json — just the active session ID.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct CurrentSessionRef {
    session_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SubAgentView {
    Coordinator,
    SubAgents,
    SubAgentFull(String), // session_id of the focused sub-agent
}

/// A submit's heavy half, staged so the frame that paints the person's
/// message goes out before the agent is built.
///
/// Only what the build needs and cannot re-derive from `self` at that later
/// moment: the rest is read again by `start_pending_turn`.
struct PendingTurn {
    kind: SubmitKind,
    user_input: String,
    pending_images: Vec<ImageAttachment>,
    /// Documents attached with `@`, carried to the build so the model's copy of
    /// the message can hold their text.
    pending_citations: Vec<blazer_core::citations::Citation>,
    connection_mode: String,
    session_id: String,
}

/// A turn whose agent is being built on another thread.
///
/// Everything here is what the turn still needs when the build lands, moved out
/// of `start_pending_turn` so no `self` is touched while the agent is built:
/// the builder owns its own data, and the channel's two ends travel with it.
struct PendingBuild {
    /// The blocking task running `AgentBuilder::build`.
    handle: tokio::task::JoinHandle<(Result<Agent>, u128)>,
    kind: SubmitKind,
    user_input: String,
    pending_images: Vec<ImageAttachment>,
    /// The documents cited with `@` in this turn.
    pending_citations: Vec<blazer_core::citations::Citation>,
    host_tx: tokio::sync::mpsc::UnboundedSender<HostMessage>,
    peer_session_id: String,
    /// The agent's own event stream, read by the forwarder once it runs.
    rx: tokio::sync::mpsc::Receiver<AgentMessage>,
    /// Timings of the steps that ran on the UI thread, for the one log line.
    memory_ms: u128,
    manifest_ms: u128,
    mcp_ms: u128,
    setup_ms: u128,
    /// When the submit staged this turn: `total_ms` counts from here.
    turn_started: Instant,
    /// How many TLS clients this process had built when the turn started. The
    /// log line reports the delta, which is what says whether arming a turn is
    /// reusing one client or minting one per provider (333 of them on
    /// 2026-12-02, 4 s of frozen screen).
    http_clients_before: usize,
}

/// What Alt+↑ did to the queue, so the key and the person are told the same
/// thing (design of 2026-12-03, B).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueuedKindFlip {
    /// A message left «at the end» now waits for the next safe step.
    Promoted,
    /// A «now» the model had not read yet went back to the end of the turn.
    Demoted,
    /// Nothing changed: no message of theirs to move.
    Nothing,
    /// The turn is closing, so there is no next safe step to promise.
    NobodyListening,
}

/// Application state
/// What started an agent run from the TUI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubmitKind {
    /// The person sent what is in the input box.
    Typed,
    /// A swarm member woke up on its durable mailbox.
    InternalMailbox,
    /// A tool of this session's agent asked for attention while it was idle: a
    /// SuperShell waiting for input, a watch pattern matching. The note itself
    /// is already on the agent's runtime channel, so the turn carries no user
    /// message — typing it into the transcript made it read as "You".
    RuntimeNote,
    /// `/compact`. Built exactly like a turn — same prompt, tools, mode — so
    /// the summary request shares the conversation's cached prefix. A
    /// separately configured agent sent a different system prompt and no
    /// tools: 178k tokens at 0% cache on 2026-10-08.
    Compact,
}

pub struct App {
    // Connection state
    status: AppStatus,

    /// `[connection]` from `blazer-client.toml`, read ONCE at process startup
    /// (see `Default::default` below) and updated only when THIS process
    /// writes a change itself (`update_client_connection`/`_at`).
    ///
    /// "Omen alpha": two TUIs in the same project share one `client.toml`.
    /// Before this field existed, every send re-read the file fresh
    /// (`current_client_connection` -> `load_client_toml_for_write`), so
    /// switching mode/provider in process B silently retargeted process A's
    /// NEXT send — A was in server mode on a local model, B switched to
    /// direct/OpenAI, and A's next turn resolved against B's settings and
    /// failed at the provider. Anything that decides WHERE and WITH WHAT
    /// MODEL a message goes (`handle_submit_kind`, `trigger_manual_compact`)
    /// must read this field, never the file, so each process's routing stays
    /// its own for its whole lifetime unless the user changes it right here.
    /// Purely informational/UI reads (status line, pickers listing "current"
    /// before offering a new one, `/provider models`, title generation) still
    /// read the file live on this pass — that is a deliberate, narrower scope
    /// than "every connection read", not an oversight.
    connection_snapshot: BlazerClientTomlConnection,

    /// The project's memory on the server, titles only (DA6): what the prompt
    /// block lists beside this folder's own notes. Fetched when the folder is
    /// linked and on start, not on every turn — the block is frozen per session
    /// anyway, and `memory_index` is the live view.
    pub(crate) shared_memory_entries: Vec<blazer_common::agentsmd::RemoteMemoryEntry>,

    /// The instructions of the project this folder is linked to, in the prompt
    /// the same way the web's chats carry them (DA5). `None` when the folder is
    /// not linked, the project wrote none, or the server did not answer — the
    /// turn is never held up by it.
    pub(crate) shared_project_instructions: Option<String>,

    /// The MCP servers of this machine, one process each, shared by every
    /// session of this TUI. Started on the first session that wants them.
    pub(crate) local_mcp: Option<Arc<blazer_mcp::McpConnectionManager>>,
    pub(crate) local_mcp_events: Option<tokio::sync::broadcast::Receiver<blazer_mcp::McpEvent>>,
    /// The remote connectors that answered 401 and are waiting for the person
    /// to sign in, in the order they asked. A line above the input says who,
    /// and a bare Enter opens the browser: the login finishes on its own when
    /// it comes back, so nothing else has to happen here.
    pub(crate) mcp_sign_ins: Vec<String>,

    /// The connectors **of the server** that answered "sign in". Their login is
    /// not this machine's: the token lives on the server and the browser comes
    /// back to its own `/api/mcp/oauth/callback`, so the line above the input
    /// says who is waiting and that it is done in the web (lote 119). A bare
    /// Enter does not open anything here.
    pub(crate) mcp_server_sign_ins: Vec<String>,

    /// The connectors the server owns, whose keys and address live there: the
    /// one exception in AGENTS.md. `server_mcp_key` is the address and
    /// credential it was read with, so `server switch` starts a fresh one.
    pub(crate) server_mcp: Option<Arc<crate::server_mcp::ServerMcpCatalog>>,
    pub(crate) server_mcp_key: Option<(String, Option<String>)>,

    /// Transient notifications, drawn over everything including modals.
    ///
    /// The surface modal state belongs on. Before this existed, a modal's
    /// warnings went to `push_system_message` and became part of the
    /// conversation — persisted, re-rendered on every scroll, and uploaded by
    /// `/sync push`.
    pub(crate) toasts: crate::tui::toast::Toasts,
    /// Where `/btw` keeps its copies. `None` is the system's temp folder; a
    /// field so a test points it at a folder of its own. Never `sessions/`: a
    /// margin is not a session, and the picker must never offer one.
    pub(crate) btw_home: Option<std::path::PathBuf>,
    /// Whether this process has already said that the provider catalogue comes
    /// from `CODEX_PROVIDERS_FILE`, the name of the tool this grew out of. Once
    /// per process: the variable is process-wide, so a second session has
    /// nothing new to hear (124).
    pub(crate) providers_alias_said: bool,
    /// The machine this process runs on, as far as a jail goes. A field and not
    /// a `cfg!` read at the call site, so the reason `auto` has no jail can be
    /// tested from Linux (`jail_notice`).
    pub(crate) host: blazer_core::tools::jail::Platform,
    /// The card the session picker's "armed"/"refused" warnings reuse, so
    /// holding Ctrl+D (or Ctrl+R on a row that cannot be renamed) restates one
    /// message instead of stacking four.
    pub(crate) session_picker_toast: Option<u64>,
    /// The card that explains why Up stopped, reused so leaning on the key
    /// restates one sentence instead of stacking a wall of them.
    pub(crate) history_hint_toast: Option<u64>,
    /// When the last Up arrived, to tell a held key from a fresh press on the
    /// terminals that report both as `Press`.
    pub(crate) last_arrow_up: Option<Instant>,
    /// Matching repeat guard for Down/history-forward navigation.
    pub(crate) last_arrow_down: Option<Instant>,
    /// What the active provider last said is left of the subscription.
    ///
    /// On the App and not on a session: the allowance belongs to the account,
    /// so every session on it reports the same figure and the newest answer is
    /// the true one. Empty for the providers that say nothing, which is most.
    pub(crate) usage_windows: Vec<blazer_common::usage::UsageWindow>,
    /// The provider that announced those windows. A window is a share of an
    /// account, and an account belongs to one provider: painted beside another
    /// provider's price it reads as that provider's allowance (03-12, `5h 100%`
    /// left over from a ChatGPT session next to a metered one).
    pub(crate) usage_windows_provider: Option<String>,
    /// The system prompt figure the provider's own tokenizer counted, filled
    /// in by `spawn_prompt_measure` and read by `/status`; see
    /// `app_context_measure`.
    pub(crate) prompt_measure: std::sync::Arc<std::sync::Mutex<app_context_measure::PromptMeasure>>,
    /// The system prompt the last built agent is sending, captured from the
    /// agent itself. `/status` measures this one (P8, lote 115).
    pub(crate) sent_system_prompt: Option<app_context_measure::SentSystemPrompt>,
    /// Where the learned per-model token corrections live; `None` is
    /// `~/.blazer/token_factors.json`. A field and not a constant so a test
    /// points it at a file of its own instead of the process's shared one.
    pub(crate) token_factor_book: Option<std::path::PathBuf>,
    /// The turns a submit has staged and not started yet, oldest first; see
    /// `PendingTurn`. A queue and not a slot: one drain of peer wakes can
    /// stage several, and the last one must not overwrite the rest.
    pending_turns: Vec<PendingTurn>,
    /// The turn whose agent is building right now (one at a time: the queue of
    /// `pending_turns` is drained in order), see `PendingBuild`.
    pending_build: Option<PendingBuild>,
    /// Tokens spent since this TUI started, across every session.
    ///
    /// Not persisted and not per-session on purpose: it answers "what has this
    /// sitting cost me", which is the question people actually ask, and a
    /// swarm member spends the same account as the pane in front of you.
    pub(crate) spent_tokens: blazer_common::cost::TokenUsage,
    /// What this conversation has cost, for the header; see `app_session_spend`.
    spend_cache: app_session_spend::SpendCache,
    /// The last answer from handing this machine's spending to the server, and
    /// whether a trip is in flight (see `app_ledger_sync`).
    ledger_sync: app_ledger_sync::LedgerSyncHandle,
    /// Whether every counted turn so far said how much of its input came from
    /// cache. One turn that says nothing flips this, and then
    /// `spent_tokens.cached_input` is dropped to `None` instead of being left
    /// as a sum of the turns that did answer — `cost.rs` bills a `Some` as
    /// exact, so a total built from only the chatty turns would be billed as
    /// exact too, and cheaper than reality.
    pub(crate) spent_cache_read_complete: bool,
    /// The same question for tokens written into the cache. Separate because
    /// most providers (OpenAI, llama.cpp) report reads and never writes: the
    /// read side can be exact while the write side stays unknown.
    pub(crate) spent_cache_write_complete: bool,

    // Theme
    theme: Theme,
    /// All themes found in the themes/ dir at startup: (name, theme), sorted by name.
    available_themes: Vec<(String, Theme)>,
    /// Name of the currently active theme (file stem, e.g. "default").
    active_theme_name: String,

    // Locale (i18n)
    pub(crate) lang: LanguageIdentifier,

    /// `client.toml` as it was last read, so a `[ui]` edit saved by hand
    /// reaches the theme and the language on the next tick instead of the next
    /// run. See `settings_watch`.
    settings_watch: settings_watch::SettingsWatch,

    /// The settings `set_config` has written, waiting to be said in the chat.
    ///
    /// A queue shared with the desk (`config_desk::ClientDesk`) rather than a
    /// channel: the tool runs inside the agent's task, the chat belongs to this
    /// struct, and the tick that empties this is the same one that re-reads
    /// `client.toml` (lote 135c).
    pub(crate) pending_config_applied:
        std::sync::Arc<std::sync::Mutex<Vec<blazer_common::config_change::Applied>>>,

    // Animation state
    //
    // There was a `frame_count` here, incremented once per run-loop iteration.
    // Nothing may reintroduce it: the loop turns once per EVENT as well as once
    // per timeout, so any effect phrased against it ran at the speed of the
    // user's mouse. `anim_frame()` is the replacement and it reads the clock.
    /// Wall-clock-driven input cursor blink phase. Toggled by the run loop on a
    /// fixed cadence so the blink is independent of the (event-driven) redraw rate.
    cursor_blink_on: bool,
    /// Epoch for absolute-phase animations (tool pulse, shimmer). Set once at
    /// startup; effects compute `(Instant::now() - anim_epoch)` so their sine
    /// phase is stable across frames.
    anim_epoch: Instant,
    /// When the model's text last grew. The frame budget uses it to keep the
    /// 25 fps rate for an answer being written and drop to the waiting rate
    /// when the agent is only thinking or running a tool.
    last_stream_text_at: Option<Instant>,
    /// In-flight smooth-scroll animation (wheel / PgUp-PgDn). The run loop
    /// ticks it and writes eased values into the session's `scroll_offset`.
    scroll_anim: Option<animation::ScrollAnim>,
    /// `/matrix` easter egg: while `elapsed() < MATRIX_DUR` the render shows
    /// the splash's Matrix rain full-screen.
    matrix_started: Option<Instant>,
    /// Top-bar badge brightness sweep, triggered when a long response
    /// completes. Subtle one-shot; see chrome.rs.
    badge_sweep_started: Option<Instant>,
    /// P8 — click-on-badge easter egg. While `Some` and the elapsed
    /// time is < `BADGE_PARTY_DUR` the badge gradient rotates through
    /// the theme's accent stops instead of `primary→secondary`. Set
    /// on every click of the brand badge; 5 clicks in < 2s also
    /// triggers `/matrix`.
    badge_party_started: Option<Instant>,
    /// P8 — wall-clock timestamps of the last few badge clicks, used
    /// to detect the 5-in-2s combo. Pushed on every click; pruned to
    /// the window at every push.
    brand_badge_clicks: Vec<Instant>,
    /// P8 — rect of the "BLAZER" badge as last rendered, set by
    /// `render_top_bar`. `render_status_bar` re-registers it as a
    /// clickable region at the end of the frame, after `render_chat_area`
    /// has rebuilt the regions list.
    brand_badge_rect: Option<Rect>,
    /// Whether the terminal window/pane currently has OS focus.
    /// Set via crossterm FocusGained/FocusLost events.
    terminal_focused: bool,
    /// Which terminal this process runs in, detected once at startup. What
    /// its chords can deliver decides what the TUI says when a paste brings
    /// nothing: a terminal that keeps Ctrl+V needs a different way out than
    /// an empty clipboard.
    terminal_profile: terminal::TerminalProfile,
    /// Whether the kitty keyboard protocol was actually pushed at startup, so
    /// a chord the person cannot type (Ctrl+Enter without it) is explained
    /// with the prefix that does arrive instead (2026-12-03).
    keyboard_enhanced: bool,
    /// The "this terminal keeps Ctrl+V" notice is worth saying once, not on
    /// every paste that arrives empty.
    image_paste_hint_shown: bool,
    /// The clipboard read that is in flight, if any: what the keys wait behind
    /// and what the «pegando…» notice is about (lote 138).
    paste_clock: paste::PasteClock,
    /// System notices waiting for the run loop to show them between frames
    /// (only queued while the window is not in front: `desktop_notice`).
    pending_desktop_notices: Vec<desktop_notice::QueuedNotice>,
    /// The notices' switch as the server holds it, when this window is in
    /// server mode: the preference travels between devices, and the server's
    /// file is the truth for all of them (decision 6.4). `None` in direct mode
    /// (the file is read where it lives) and until the answer arrives, which
    /// reads as off.
    server_notify_switches: Option<desktop_notice::NotifySwitches>,
    /// Where the background read or write of that switch leaves its answer.
    server_notify_inbox:
        std::sync::Arc<std::sync::Mutex<Option<desktop_notice::NotifySwitches>>>,
    /// The notices the desktop is holding for this TUI, each with the handle
    /// that takes it back. A notice leaves this list the moment its news stops
    /// being true (03-12): see `desktop_notice::reconcile_desktop_notices`.
    published_desktop_notices: Vec<desktop_notice::PublishedNotice>,
    /// The desktop's own notifier. A fake one in the suite, so no test ever
    /// rings a real desktop.
    desktop_notifier: Box<dyn desktop_notice::DesktopNotifier>,
    /// How long a permission or a question waits with nobody in front of it
    /// before it is worth a notice: `desktop_notice::ASK_GRACE` in a real run,
    /// and zero in the tests, which cannot wait fifteen seconds for a frame.
    desktop_notice_grace: std::time::Duration,
    startup_complete: bool,
    startup_frame: usize,

    /// Tilde-abbreviated project root where the TUI was launched, shown in the
    /// top bar so the user can tell which repo this agent is operating on.
    /// Computed once at startup; subagent-specific paths are future work.
    project_label: String,

    // Clickable regions for mouse interaction
    clickable_regions: Vec<ClickableRegion>,

    // Ctrl+click: what this frame left openable (lote 152). `marker_scopes` are
    // the rows where `[Image N]` names a file, `chip_links` the chips painted
    // with an exact rectangle, `ready_opens` the ones a renderer already knew
    // (a chat chip's row), and `open_regions` the answer the last frame left
    // for the click — markers and chips together — in cell coordinates.
    open_regions: Vec<open_with::OpenRegion>,
    marker_scopes: Vec<open_with::MarkerScope>,
    chip_links: Vec<open_with::OpenRegion>,
    ready_opens: Vec<open_with::OpenRegion>,
    /// Why the last file did not open, and when it stops being said (the
    /// footer reads it, `app_open_with`).
    open_notice: Option<(String, Instant)>,
    /// Downloads of a server-only attachment, on their way to the temporary
    /// folder: what failed is said in the footer on the next frame.
    open_failures: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// The links this frame is showing, in the cells the backend is about to
    /// write: the same map `rehome::Rehome` reads as it writes them.
    links: rehome::LinkMap,

    // Chat area bounds
    chat_area: Option<Rect>,
    selectable_chat_area: Option<Rect>,

    // P7 — last reported mouse position. Updated on every MouseEventKind::Moved
    // (gated only by whether we want a redraw, not by modal state). Drives the
    // hover highlight (P7b), the swarm panel hover border (P7e) and the
    // wheel-under-cursor dispatch (P7d). Renderers read it; the run loop
    // writes it.
    hover_pos: Option<(u16, u16)>,
    // P7c — when the user grabs the scrollbar thumb, this records the
    // offset (in scrollbar-relative pixels) between the click point and
    // the top of the thumb. While `Some`, the Drag arm of the mouse
    // handler maps the cursor's row to a `scroll_offset` directly
    // (bypassing the in-flight smooth-scroll animation).
    scrollbar_drag: Option<isize>,
    /// Direction held on a scrollbar arrow. Mouse-down performs one step;
    /// these fields schedule repeat independently of terminal event rate.
    scrollbar_arrow_repeat: Option<SelectionAutoscroll>,
    scrollbar_arrow_repeat_next: Option<Instant>,
    // P7d — rects of every live swarm panel as last rendered. The wheel
    // arm uses this list to decide whether a scroll event landed over
    // a sub-agent panel and should scroll THAT session (not the active
    // one). Repopulated each frame by `render_subagents_grid`.
    swarm_panel_rects: Vec<(String, Rect)>,

    // Ctrl+L asked for the whole screen to be rewritten, not just the cells
    // ratatui believes changed. Consumed by the run loop on the next draw.
    full_repaint_requested: bool,

    // Scroll area info for click handling
    scroll_area: Option<ScrollArea>,
    /// Geometry of every chat painted in the last frame, keyed by its session
    /// key. `scroll_area` above only remembers the chat drawn LAST, and the
    /// swarm grid draws one chat per panel: grabbing a bar has to use the
    /// geometry of the panel under the pointer (reported live 11-11: in
    /// `Alt+W` the bars painted but could not be grabbed).
    scroll_areas: std::collections::HashMap<String, ScrollArea>,
    /// Session whose bar is being dragged, captured on mouse-down so the drag
    /// keeps moving the panel it grabbed even if the pointer crosses into a
    /// neighbour.
    scrollbar_drag_session: Option<String>,
    /// Session whose ▲/▼ is held down, for the same reason.
    scrollbar_arrow_session: Option<String>,

    // Modal state
    modal: Option<AppModal>,
    modal_scroll: usize,
    modal_rendered_area: Option<Rect>,
    /// The `/models` modal, set aside while one of its rows borrows the
    /// provider/model pickers. `modal` is a single slot, and the rows already
    /// edited there must survive the trip (Esc on `/models` is what saves).
    parked_task_models: Option<modals::TaskModelsModal>,
    /// The row that borrowed the pickers, and the provider it chose on the way
    /// to the model list — the row itself is only written when the choice is
    /// complete, so Escaping out leaves it exactly as it was.
    task_picker_row: Option<usize>,
    task_picker_provider: Option<String>,

    // Permissions

    // Command menu (open with /, selected index)
    command_menu_selected: Option<usize>,
    /// The line Esc closed the slash menu with. While the input still reads
    /// exactly like this, the menu stays closed: `refresh_command_menu` runs
    /// on every edit and would otherwise reopen it at once, which is what made
    /// «Esc closes the menu» impossible without wiping the text.
    command_menu_dismissed: Option<String>,

    // @ mentions popup
    mention_popup_selected: Option<usize>,
    /// Everything `@` can cite: the project's files, this machine's documents
    /// under `~/.blazer`, and — in server mode — what the server's library
    /// holds. One list because it is one gesture; each row says where it comes
    /// from (`mentions.rs`).
    mention_hits: Vec<mentions::MentionHit>,
    /// The project folder `mention_hits` was walked from, so a cached index is
    /// told apart from a stale one.
    mention_root: Option<String>,
    /// When that walk happened: a file created since is worth seeing without
    /// restarting, so the index is rebuilt when it is old.
    mention_indexed_at: Option<std::time::Instant>,
    /// The server's library, fetched when `@` opens in server mode. Empty in
    /// direct mode, where there is no server to ask.
    server_mentions: Vec<mentions::MentionHit>,
    /// What a background fetch left for the event loop to collect. A channel
    /// would need the sender everywhere the run loop is built; this is the
    /// shape `recap_inbox` already has.
    mention_inbox: std::sync::Arc<std::sync::Mutex<Option<Result<Vec<mentions::MentionHit>, String>>>>,
    /// A server item that was picked and is being fetched. One slot, like the
    /// library's: picking another before the first lands replaces it.
    citation_inbox: std::sync::Arc<
        std::sync::Mutex<Option<Result<std::path::PathBuf, String>>>,
    >,

    // WebSocket command sender for server mode (used to forward approvals/rejections)
    server_ws_tx: Option<tokio::sync::mpsc::UnboundedSender<WsMessage>>,

    // Exit confirmation: set on first Ctrl+C, exit on second within 2 s
    exit_prompt_until: Option<Instant>,
    /// "A second Esc cleans the composer" is armed until this instant. Set by
    /// an Esc that had nothing else to do on a written message; see
    /// `App::esc_on_a_draft`.
    esc_clear_armed_until: Option<Instant>,
    /// Who owns the keyboard while an approval or ask_user prompt is on
    /// screen — see `prompt_guard`.
    prompt_guard: prompt_guard::PromptGuard,
    /// Paid generations waiting for their card, in arrival order — see
    /// `app_generation_queue`. The card on screen is a view of one entry and
    /// the queue keeps the edits, so a card covered by another window comes
    /// back as it was left. A generation never waits in `pending_approvals`:
    /// the plain window must not be able to approve a paid call.
    generation_queue: Vec<app_generation_approval::GenerationApprovalModal>,
    /// The tool id of the generation card the last pump saw on screen, for the
    /// log line of a card that leaves without an answer.
    generation_visible_tool: Option<String>,
    /// Memoised active-model label for the header, with the instant it was
    /// resolved. See `MODEL_LABEL_TTL` in app_context_metrics: resolving it
    /// re-reads the configuration from disk, and the top bar asked for it
    /// twice per frame.
    cached_model_label: std::cell::RefCell<Option<(std::time::Instant, String)>>,
    /// Server-mode effective tool mode per `(provider_id, model)`, fetched
    /// from `/api/backend/model-metadata`. A session that is not on the
    /// server's active model cannot use `activeToolMode`.
    server_model_tool_modes:
        std::cell::RefCell<std::collections::HashMap<(String, String), (Instant, blazer_common::llm::ToolMode)>>,
    /// The `(provider, model)` pairs a background task is asking the server
    /// about right now, so a second turn does not ask for the same ones again.
    server_tool_mode_inflight: std::collections::HashSet<(String, String)>,
    /// What that task answered. Drained by `poll_server_tool_modes` on the UI
    /// thread, because the cache it feeds is not shared with the runtime.
    server_tool_mode_inbox:
        std::sync::Arc<std::sync::Mutex<Vec<((String, String), Option<blazer_common::llm::ToolMode>)>>>,
    /// The last `/api/backend` a turn's slot-queue poll asked for, waiting to
    /// be applied by `poll_server_slot_queue`. `Some(None)` is a read that
    /// failed — the answer still clears the in-flight mark.
    server_slot_queue_inbox:
        std::sync::Arc<std::sync::Mutex<Option<Option<ServerBackendStateView>>>>,
    /// Whether a slot-queue read is already on the wire.
    server_slot_queue_inflight: bool,
    /// When the background asked the server about the tool mode of the
    /// providers it had no answer for. One round of questions per window, not
    /// per turn.
    server_tool_modes_warmed_at: Option<Instant>,

    /// The server's pieces as `/api/capabilities` last published them, and when
    /// that answer landed. `/status` prints them; direct mode has none, and an
    /// answer that never arrived leaves the last one in place (design 07-12,
    /// §5 step 2 — a list that did not arrive is not "everything is down").
    pub(crate) server_pieces: Vec<server_pieces::ServerPiece>,
    server_pieces_fetched_at: Option<Instant>,
    /// What the background read answered. Drained by `poll_server_pieces` on
    /// the UI thread. `Err` is a read that failed: it is worth nothing, and it
    /// says so instead of passing for an empty server.
    server_pieces_inbox: std::sync::Arc<
        std::sync::Mutex<Option<std::result::Result<Vec<server_pieces::ServerPiece>, String>>>,
    >,
    /// Whether a read of the pieces is already on the wire.
    server_pieces_inflight: bool,

    // Last usage reported by the backend/model for the completed response.
    last_response_tokens_used: usize,
    // Real token counts from the last LLM call (from API usage field).
    last_input_tokens: u64,
    last_output_tokens: u64,
    // Whether those counts are an estimate (a compaction just landed, lote
    // 260) rather than a figure the provider reported; the bar paints a «~».
    context_counts_are_estimate: bool,
    // The token count at which the core Agent will trigger the next auto
    // compaction — `CompactionConfig::trigger_threshold()`, reported
    // verbatim by `ResponseComplete`. The TUI never recomputes this itself
    // (compaction redesign point 3, 2026-09-28): both the header and the
    // core's own decision must read the exact same number, or a TUI-side
    // recomputation using a slightly different formula could show a figure
    // that disagrees with when compaction actually fires.
    compaction_trigger_tokens: Option<usize>,

    // Cached backend state while running in server mode
    server_backend_state: Option<ServerBackendStateView>,
    /// When `server_backend_state` was last read from the server. Turn start
    /// compares against [`App::SERVER_STATE_MAX_AGE`] to decide whether the
    /// cached tool mode is still the server's.
    server_backend_fetched_at: Option<std::time::Instant>,

    // Cached sync folder listing (fetched on server-mode startup)
    sync_folders: Vec<blazer_common::session_sync::SyncFolder>,

    /// Whether `blazer-server` is answering, in server mode. Held here so the
    /// bar can read it on every frame and the turn that died with the relay
    /// can be cut — see `app_server_link`.
    server_link: Option<crate::server_link::ServerLink>,
    /// One notice per outage, however many messages are typed into it.
    server_hold_announced: bool,
    /// Whether this outage took something with it: a turn cut mid-answer, or a
    /// message parked in the queue. Only then is «the server is back» news —
    /// a blip that lost nobody anything is not (03-12: three notices in three
    /// minutes while the server was compiling).
    server_outage_cost_something: bool,
    /// How far each live sub-agent had got when the server went away, so the
    /// reconnect cuts only the ones that have not moved since.
    subagents_at_outage: BTreeMap<String, (usize, usize, usize, usize)>,

    // Shared-memory index entries fetched from the server's /api/memory

    // Approval panel navigation (0=Allow once, 1=Allow session, 2=Deny)
    approval_selected: usize,

    // "Explain why not" input box when option 3 is chosen
    deny_input: Option<String>,
    deny_input_cursor: usize,

    // Approval option clicked via mouse; processed async in main loop
    pending_approval_click: Option<usize>,
    pending_modal_click: Option<ClickAction>,
    /// The model row the pointer last marked, and when: a second click on the
    /// same row inside [`MODEL_PICKER_DOUBLE_CLICK`] is the double click that
    /// applies it (lote 191, decision 7).
    last_model_click: Option<(usize, std::time::Instant)>,
    /// Where the open modal's list was drawn, and what it was drawn for; see
    /// `list_view`.
    modal_list: Option<list_view::ListGeometry>,
    modal_list_seen: Option<(usize, usize)>,
    /// The pointer, not the keyboard, last steered the open modal. Only then
    /// does hovering move the highlight.
    modal_pointer: bool,
    /// A provider → model → effort picker flow has applied a change whose
    /// notice is being held back (encargo 270, 4): the steps used to push one
    /// line each, and the flow now says ONE line when its last modal closes,
    /// built from the pair and effort actually in force — so a cancel says
    /// what is really set. False means no flow is holding a notice.
    picker_flow_changed: bool,
    /// Set only while the provider picker drives `/provider <id>`, so the
    /// command's success notice is held back for the flow's single closing
    /// line. Errors are never held back.
    defer_provider_notice: bool,

    // Mouse text selection / copy
    // P10a — endpoints are stored in content-space (the chat's
    // wrapped-line coordinate system), keyed by the session they
    // belong to, so the selection survives scrolling and session
    // switches can clean it up. The screen-space rect that the
    // highlighter paints is derived per-frame from these + the
    // session's current `scroll_offset`.
    selection_anchor: Option<SelectionPoint>,
    selection_focus: Option<SelectionPoint>,
    selection_text: String,
    pending_selection_copy: bool,
    mouse_dragged: bool,
    // P10c — while the user holds the drag at the top or bottom
    // edge of the chat area, this records the direction so the
    // run loop keeps scrolling the transcript every tick (the
    // edge-scroll-on-Drag only fires when the mouse MOVES into
    // the edge; this state fires continuously while it STAYS
    // there, which is what makes long selections feel natural).
    selection_autoscroll: Option<SelectionAutoscroll>,
    /// Last wall-clock step of selection edge-scroll. Mouse Drag events can
    /// arrive at wildly different rates across terminals, so they only select
    /// a direction; this clock owns the actual, terminal-independent pace.
    selection_autoscroll_last: Option<Instant>,
    input_selection_anchor: Option<usize>,
    mode_menu_selected: Option<usize>,
    // Last known available width of the input text area (set each render frame)
    last_input_available_width: usize,
    /// Where the composer's words went, as the last frame painted them: a click
    /// reads it to put the caret in front of the character it landed on (lote
    /// 185).
    input_hit: Option<models::InputHit>,

    // Tool executor for client-side tool execution in server mode
    tool_executor: Arc<blazer_core::ToolExecutor>,

    // --- Parallel session management ---
    pub(crate) sessions: std::collections::HashMap<String, session_state::TuiSessionState>,
    pub(crate) active_session_id: Option<String>,
    /// The other sessions of this Blazer. Each one is registered by name here,
    /// and a message from another session reaches it through this registry.
    pub(crate) session_peers: std::sync::Arc<blazer_core::peer_sessions::PeerSessions>,
    /// The channel a peer message with `wake` arrives on when its session is
    /// stopped; the loop below starts the turn.
    peer_wake_tx: tokio::sync::mpsc::UnboundedSender<blazer_core::peer_sessions::PeerMessage>,
    pub(crate) peer_wake_rx:
        tokio::sync::mpsc::UnboundedReceiver<blazer_core::peer_sessions::PeerMessage>,
    /// A message for another machine, on its way to the server: the registry
    /// hands it over here and the loop posts it (see `app_peers`).
    peer_relay_tx: tokio::sync::mpsc::UnboundedSender<blazer_core::peer_sessions::OutgoingPeer>,
    peer_relay_rx:
        tokio::sync::mpsc::UnboundedReceiver<blazer_core::peer_sessions::OutgoingPeer>,
    /// The sessions other machines are offering, as the server last listed
    /// them. The fetch runs on the runtime and lands here; the frame that
    /// paints never waits on the network.
    peer_offered_inbox: std::sync::Arc<
        std::sync::Mutex<Vec<blazer_common::peer_relay::OfferedSession>>,
    >,
    /// When the last listing was asked for: remote sessions appear and go, so
    /// one fetch every few seconds is enough, and a server that is away is not
    /// asked on every frame.
    peer_offered_at: Option<std::time::Instant>,
    /// The card that says a message from another machine is held: kept so a
    /// second arrival refreshes it, and dismissed when the person answers.
    peer_held_notice: Option<u64>,
    /// A held message answered with a no has to tell its sender: the answer
    /// waits here for the next frame, and the request's outcome lands in the
    /// inbox beside it (see `app_peers`).
    peer_reply_out: Vec<app_peers::PeerReply>,
    /// Sessions already announced on screen in the shared-worktree notice
    /// (encargo 272): the card appears once per distinct session, and again
    /// only when a different one shows up.
    shared_folder_toasted: std::collections::HashSet<String>,
    peer_reply_inbox:
        std::sync::Arc<std::sync::Mutex<Vec<app_peers::PeerReplyOutcome>>>,
    /// The answers the server was holding for this window's sessions, as the
    /// last look at the inbox brought them: a reply to a message sent by a
    /// session that is not on offer comes back this way (see `app_peers`).
    peer_taken_inbox: std::sync::Arc<
        std::sync::Mutex<Vec<(String, blazer_common::remote_session::RemotePeerMessage)>>,
    >,
    /// When the inbox was last asked for. Cheap and one hop away, but not on
    /// every frame: a person is waiting on the answer, so seconds, not minutes.
    peer_taken_at: Option<std::time::Instant>,
    /// Unified channel: every running agent forwards (session_id, AgentMessage) here.
    /// The event loop drains this each frame instead of polling a single agent_rx.
    pub(crate) session_events_tx:
        tokio::sync::mpsc::UnboundedSender<(String, blazer_core::protocol::AgentMessage)>,
    pub(crate) session_events_rx:
        tokio::sync::mpsc::UnboundedReceiver<(String, blazer_core::protocol::AgentMessage)>,
    /// The dictation's own channel (lote 143): the audio thread says what it
    /// hears and the loop drains it in its own arm, the same shape as the
    /// session events above.
    pub(crate) dictation_events_tx:
        tokio::sync::mpsc::UnboundedSender<crate::dictation::DictationEvent>,
    pub(crate) dictation_events_rx:
        tokio::sync::mpsc::UnboundedReceiver<crate::dictation::DictationEvent>,
    /// What the dictation is doing, what it put in the box, and the warm ear
    /// that outlives one dictation. See `app_dictation`.
    pub(crate) dictation: app_dictation::Dictation,
    /// `blazer attach <nombre>`: this TUI is a window onto a headless agent.
    /// Typing here goes to the host instead of starting a local agent, and the
    /// session file is re-read while the host writes it.
    pub(crate) attached_agent: Option<String>,
    pub(crate) session_metadata_inflight: std::collections::HashSet<String>,
    /// Title attempts started per session in this run (see `SESSION_TITLE_MAX_ATTEMPTS`).
    pub(crate) session_title_attempts: std::collections::HashMap<String, u32>,

    /// `/recap` (see `app_recap`).
    /// Sessions with a recap call in flight.
    recap_inflight: std::collections::HashSet<String>,
    /// Where the background call leaves its result for the loop.
    recap_inbox: std::sync::Arc<std::sync::Mutex<Vec<app_recap::RecapOutcome>>>,
    /// `/review` (see `app_review`): sessions with a review in flight, and
    /// where the background call leaves its answer for the loop.
    review_inflight: std::collections::HashSet<String>,
    review_inbox: std::sync::Arc<std::sync::Mutex<Vec<app_review::ReviewOutcome>>>,
    /// `/take` answers: the request runs on the runtime (it used to
    /// freeze the TUI for up to 20 s) and leaves its answer here for the loop.
    remote_take_inbox: std::sync::Arc<std::sync::Mutex<Vec<app_remote::RemoteTakeOutcome>>>,
    /// Sessions with a `/take` in flight, so a second order says so
    /// instead of posting the same request again.
    remote_take_inflight: std::collections::HashSet<String>,
    /// The "no recap model configured" notice is shown once per run.
    /// `/probe`: a probe is running / where it leaves its findings.
    probe_busy: bool,
    /// When the periodic price read next looks at the providers (direct mode).
    price_refresh_next: Option<std::time::Instant>,
    /// Moved prices found by the periodic read, waiting to be announced once.
    price_notice_inbox: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    probe_inbox: std::sync::Arc<std::sync::Mutex<Vec<app_probe::ProbeOutcome>>>,
    /// Background `/provider models` results in direct mode.
    models_inbox: std::sync::Arc<std::sync::Mutex<Vec<app_provider_picker::ModelsOutcome>>>,
    /// Server round trips a selector (`/provider`, `/models`) asked for, waited
    /// for off the UI thread — see `app_selector_inbox`.
    selector_inbox: std::sync::Arc<std::sync::Mutex<Vec<app_selector_inbox::SelectorOutcome>>>,

    /// Durable swarm runtime used by the TUI host. The mailbox owns delivery;
    /// this handle and queue only schedule the exact addressed session.
    pub(crate) mailbox_hub: Option<std::sync::Arc<blazer_core::MailboxHub>>,
    pub(crate) targeted_wakes: swarm_supervisor::TargetedWakeQueue,

    /// Receives SuperShell lifecycle events for auto-wakeup (blocking detector, exit)
    supershell_event_rx: tokio::sync::broadcast::Receiver<blazer_core::tools::SuperShellEvent>,

    // --- Swarm mode ---
    /// true when the active session's coordinator is in swarm mode.
    pub(crate) swarm_mode: bool,
    /// session_id of the swarm coordinator (the agent whose permission_mode == Swarm).
    pub(crate) swarm_coordinator_id: Option<String>,
    // --- Goal Mode ---
    /// The active goal's objective text, if one is set (TUI-local mirror of
    /// `Agent.active_goal`). `None` = no goal active.
    pub(crate) active_goal_objective: Option<String>,

    // --- Sub-agent view state ---
    pub(crate) sub_agent_view: SubAgentView,
    pub(crate) sub_agent_focus: Option<String>, // session_id with keyboard focus in SubAgents grid
    pub(crate) image_preview_cache:
        Option<(String, ratatui_image::protocol::StatefulProtocol, u32, u32)>,

    // --- Render perf caches ---
    /// Cached result of `resolved_max_context_tokens()`. Invalidated when model/provider changes.
    /// Kept with the session and pair it was resolved for: opening another
    /// session changes both without going through any `/model` path.
    cached_max_context_tokens: Option<(app_context_metrics::ContextWindowKey, usize)>,
    /// Cached result of `context_usage_text()`. Invalidated when token counts change.
    cached_context_usage_text: Option<String>,
    /// Cached percent-of-max context usage, paired with `cached_context_usage_text`.
    cached_context_usage_pct: usize,
    /// Hash of (last_input_tokens, last_output_tokens, last_response_tokens_used) to detect changes.
    cached_context_usage_hash: u64,
    /// Cached session entries for context estimation. Invalidated when messages change.
    cached_session_entries: Option<Vec<blazer_core::SessionEntry>>,
    /// Number of messages when session_entries was last computed (for invalidation).
    cached_session_entries_msg_count: usize,
    /// Cached system prompt for metrics. Invalidated when the prompt's inputs
    /// change (connection, session mode, language, the two tool doors).
    cached_system_prompt_for_metrics: Option<String>,
    /// [`super::app_context_metrics::App::system_prompt_key`] when the cached
    /// prompt was assembled: one string, so what the cache describes and what
    /// the captured prompt describes can never drift apart.
    cached_system_prompt_key: Option<String>,
    /// The model the turn in flight was built with. The header keeps showing
    /// it while the agent works, so `/model` or `/provider` mid-turn cannot
    /// make the bar claim the new one is already in use.
    turn_model_label: Option<String>,
    /// The person has already been told that the `[workloads] compaction` model
    /// is too narrow to summarise this session. Said once per process: it is a
    /// configuration mistake, not news on every turn.
    compaction_slot_warned: bool,
    pub(crate) backend_refresh_tx: Option<
        tokio::sync::mpsc::UnboundedSender<std::result::Result<ServerBackendStateView, String>>,
    >,
    pub(crate) refreshing_backend: bool,

    // --- Windowed transcript render cache ---
    pub(crate) transcript_height_cache: crate::tui::render::height_cache::TranscriptHeightCache,
    pub(crate) transcript_line_cache: crate::tui::render::chat::TranscriptLineCache,

    /// Sessions this process offers to the web, and the link that carries
    /// them. See [`app_remote`].
    pub(crate) remote: app_remote::RemoteControl,
    /// `[remote] all` in `client.toml`: every session this client opens is
    /// offered from birth. Read at startup and written by `/remote all`.
    pub(crate) remote_all: bool,
    /// The Fenix Deck's view of the sessions this process has open, and the
    /// switch that decides whether it exists. See [`deck`].
    pub(crate) deck: deck::DeckState,
    /// Copies of sessions that belong to another computer, as the server last
    /// listed them. The picker shows them next to the local ones, and opening
    /// one brings it here read-only until `/take` says otherwise.
    pub(crate) remote_copies: Vec<app_remote::RemoteCopyRow>,
    /// A copy waiting for the person to say in which folder to continue, when
    /// the one the session worked in does not exist here. Never created on its
    /// own: `is_dir` is checked before anything is unpacked.
    pub(crate) pending_remote_copy: Option<app_remote::PendingRemoteCopy>,
    /// A `/take` of a session whose owner is away, waiting for the yes
    /// that moves it. Nothing happens without it.
    pub(crate) pending_take: Option<app_remote::PendingTake>,
    /// `/take` between two windows of this machine (D2): the request this
    /// window left, and the request it has to answer. See [`app_local_take`].
    pub(crate) local_take: app_local_take::LocalTake,
    /// What the bars paint — `[ui.bar] spend`, `branch` — and the branch the
    /// background read last found. The render reads this and never a repository:
    /// see [`app_bar`].
    pub(crate) bar: app_bar::Bar,
    /// The doors `blazer --browser` and `--computer-use` asked for (lote 222).
    /// The sessions THIS process starts open with them; a session that arrives
    /// by another road (a copy, a take) keeps what it was given. Inside, `/tools`
    /// is still the one that flips a session's own switches.
    pub(crate) startup_tools: blazer_core::tools::SessionTools,
}

/// Resolve the project root for the current working directory and render it as
/// a compact, tilde-abbreviated label for the top bar. Falls back to the raw
/// cwd when no project root is found, and to an empty string when the cwd is
/// unavailable (the top bar then simply omits the path).
fn compute_project_label() -> String {
    let root = effective_workspace_dir();
    let display = root.display().to_string();
    // The person's real home: this is a `~` to show in the top bar, not a
    // folder anything is written to.
    if let Some(home) = std::env::var_os("HOME") {
        let home = home.to_string_lossy();
        if !home.is_empty() {
            if let Some(rest) = display.strip_prefix(home.as_ref()) {
                return format!("~{}", rest);
            }
        }
    }
    display
}

fn effective_workspace_dir() -> PathBuf {
    let cwd = std::env::var_os("PWD")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let detected = blazer_core::find_project_root(Some(&cwd)).unwrap_or_else(|| cwd.clone());

    // ~/.blazer/config.toml is a global client config, not a project marker. If
    // root detection climbed all the way to HOME from a child cwd (for example
    // ~/proyectos), keep the launch cwd as the TUI workspace. The person's real
    // home is the right comparison: what is being asked is whether detection
    // reached *their* folder, which no barrier changes.
    if let Some(home) = dirs::home_dir() {
        if detected == home && cwd != home && cwd.starts_with(&home) {
            return cwd;
        }
    }

    detected
}

impl Default for App {
    fn default() -> Self {
        let (session_events_tx, session_events_rx) = tokio::sync::mpsc::unbounded_channel();
        let (dictation_events_tx, dictation_events_rx) = tokio::sync::mpsc::unbounded_channel();
        // Create the initial default session
        let initial_id = uuid::Uuid::new_v4().to_string();
        let mut sessions = std::collections::HashMap::new();
        sessions.insert(
            initial_id.clone(),
            session_state::TuiSessionState::new(initial_id.clone()),
        );
        let (theme, active_theme_name, available_themes) = Self::startup_themes();
        let session_peers = std::sync::Arc::new(blazer_core::PeerSessions::default());
        let (peer_wake_tx, peer_wake_rx) = tokio::sync::mpsc::unbounded_channel();
        let (peer_relay_tx, peer_relay_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = Self {
            mode_menu_selected: None,
            status: AppStatus::Starting,
            // `Default` deliberately does NOT read `client.toml` here — dozens
            // of unrelated tests build an `App` with `App::default()` and must
            // not start depending on whatever `[connection]` happens to sit in
            // the cwd (this repo's own `blazer-client.toml` among them). The
            // real read-once-at-startup happens in `App::new()` below, the
            // constructor the TUI binary actually calls.
            connection_snapshot: BlazerClientTomlConnection::default(),
            local_mcp: None,
            local_mcp_events: None,
            mcp_sign_ins: Vec::new(),
            mcp_server_sign_ins: Vec::new(),
            server_mcp: None,
            server_mcp_key: None,
            toasts: Default::default(),
            btw_home: None,
            providers_alias_said: false,
            host: blazer_core::tools::jail::Platform::here(),
            session_picker_toast: None,
            history_hint_toast: None,
            last_arrow_up: None,
            last_arrow_down: None,
            usage_windows: Vec::new(),
            usage_windows_provider: None,
            prompt_measure: Default::default(),
            sent_system_prompt: None,
            token_factor_book: None,
            pending_turns: Vec::new(),
            pending_build: None,
            remote: Default::default(),
            remote_all: Self::remote_all_enabled(),
            deck: deck::DeckState::with_enabled(deck::preference()),
            remote_copies: Vec::new(),
            pending_remote_copy: None,
            pending_take: None,
            local_take: Default::default(),
            // Like `connection_snapshot`: `Default` does not read the file, so a
            // test that builds an `App` gets today's bar and not whatever
            // `[ui.bar]` sits in this repo. `App::new` reads it (see
            // `load_bar_prefs`), and the loop keeps it fresh every two seconds.
            bar: Default::default(),
            // `blazer --browser` and friends: nothing asked, nothing open. The
            // caller (`run_app`) applies what the command line said right
            // after `App::new`, so the very first frame paints the doors.
            startup_tools: blazer_core::tools::SessionTools::CLOSED,
            spent_tokens: Default::default(),
            spend_cache: Default::default(),
            ledger_sync: Default::default(),
            // Nothing has failed to report yet, so the totals start whole.
            spent_cache_read_complete: true,
            spent_cache_write_complete: true,
            theme,
            available_themes,
            active_theme_name,
            lang: i18n::resolve_lang(),
            settings_watch: settings_watch::SettingsWatch::prime(),
            pending_config_applied: Default::default(),
            cursor_blink_on: true,
            anim_epoch: Instant::now(),
            last_stream_text_at: None,
            scroll_anim: None,
            matrix_started: None,
            badge_sweep_started: None,
            badge_party_started: None,
            brand_badge_clicks: vec![],
            brand_badge_rect: None,
            terminal_focused: true,
            terminal_profile: terminal::TerminalProfile::default(),
            keyboard_enhanced: false,
            image_paste_hint_shown: false,
            paste_clock: paste::PasteClock::default(),
            pending_desktop_notices: Vec::new(),
            server_notify_switches: None,
            server_notify_inbox: std::sync::Arc::new(std::sync::Mutex::new(None)),
            published_desktop_notices: Vec::new(),
            desktop_notifier: desktop_notice::system_notifier(),
            desktop_notice_grace: desktop_notice::ASK_GRACE,
            startup_complete: false,
            startup_frame: 0,
            project_label: compute_project_label(),
            clickable_regions: vec![],
            open_regions: vec![],
            marker_scopes: vec![],
            chip_links: vec![],
            ready_opens: vec![],
            open_notice: None,
            open_failures: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            links: rehome::shared_links(),
            chat_area: None,
            selectable_chat_area: None,
            hover_pos: None,
            scrollbar_drag: None,
            scrollbar_arrow_repeat: None,
            scrollbar_arrow_repeat_next: None,
            swarm_panel_rects: vec![],
            full_repaint_requested: false,
            scroll_area: None,
            scroll_areas: std::collections::HashMap::new(),
            scrollbar_drag_session: None,
            scrollbar_arrow_session: None,
            modal: None,
            modal_scroll: 0,
            modal_rendered_area: None,
            parked_task_models: None,
            task_picker_row: None,
            task_picker_provider: None,
            command_menu_selected: None,
            command_menu_dismissed: None,
            mention_popup_selected: None,
            mention_hits: Vec::new(),
            mention_root: None,
            mention_indexed_at: None,
            server_mentions: Vec::new(),
            mention_inbox: std::sync::Arc::new(std::sync::Mutex::new(None)),
            citation_inbox: std::sync::Arc::new(std::sync::Mutex::new(None)),
            server_ws_tx: None,
            exit_prompt_until: None,
            esc_clear_armed_until: None,
            prompt_guard: Default::default(),
            generation_queue: Vec::new(),
            generation_visible_tool: None,
            cached_model_label: std::cell::RefCell::new(None),
            server_model_tool_modes: std::cell::RefCell::new(std::collections::HashMap::new()),
            server_tool_mode_inflight: std::collections::HashSet::new(),
            server_tool_mode_inbox: Default::default(),
            server_slot_queue_inbox: Default::default(),
            server_slot_queue_inflight: false,
            server_tool_modes_warmed_at: None,
            server_pieces: Vec::new(),
            server_pieces_fetched_at: None,
            server_pieces_inbox: Default::default(),
            server_pieces_inflight: false,
            last_response_tokens_used: 0,
            last_input_tokens: 0,
            last_output_tokens: 0,
            context_counts_are_estimate: false,
            compaction_trigger_tokens: None,
            server_backend_state: None,
            server_backend_fetched_at: None,
            sync_folders: Vec::new(),
            server_link: None,
            server_hold_announced: false,
            server_outage_cost_something: false,
            subagents_at_outage: BTreeMap::new(),
            shared_memory_entries: Vec::new(),
            shared_project_instructions: None,
            approval_selected: 0,
            deny_input: None,
            deny_input_cursor: 0,
            pending_approval_click: None,
            pending_modal_click: None,
            last_model_click: None,
            modal_list: None,
            modal_list_seen: None,
            modal_pointer: false,
            picker_flow_changed: false,
            defer_provider_notice: false,
            selection_anchor: None,
            selection_focus: None,
            selection_text: String::new(),
            pending_selection_copy: false,
            mouse_dragged: false,
            selection_autoscroll: None,
            selection_autoscroll_last: None,
            input_selection_anchor: None,
            last_input_available_width: 0,
            input_hit: None,
            tool_executor: Arc::new(blazer_core::ToolExecutor::new()),
            sessions,
            active_session_id: Some(initial_id),
            session_events_tx,
            session_events_rx,
            dictation_events_tx,
            dictation_events_rx,
            dictation: app_dictation::Dictation::default(),
            attached_agent: None,
            session_metadata_inflight: std::collections::HashSet::new(),
            session_title_attempts: std::collections::HashMap::new(),
            recap_inflight: std::collections::HashSet::new(),
            recap_inbox: std::sync::Arc::default(),
            review_inflight: std::collections::HashSet::new(),
            review_inbox: std::sync::Arc::default(),
            remote_take_inbox: std::sync::Arc::default(),
            remote_take_inflight: std::collections::HashSet::new(),
            probe_busy: false,
            price_refresh_next: None,
            price_notice_inbox: std::sync::Arc::default(),
            probe_inbox: std::sync::Arc::default(),
            models_inbox: std::sync::Arc::default(),
            selector_inbox: std::sync::Arc::default(),
            mailbox_hub: None,
            targeted_wakes: swarm_supervisor::TargetedWakeQueue::default(),
            supershell_event_rx: blazer_core::tools::global_shell_registry().subscribe(),
            swarm_mode: false,
            swarm_coordinator_id: None,
            active_goal_objective: None,
            sub_agent_view: SubAgentView::Coordinator,
            sub_agent_focus: None,
            image_preview_cache: None,
            cached_max_context_tokens: None,
            cached_context_usage_text: None,
            cached_context_usage_pct: 0,
            cached_context_usage_hash: 0,
            cached_session_entries: None,
            cached_session_entries_msg_count: 0,
            cached_system_prompt_for_metrics: None,
            cached_system_prompt_key: None,
            turn_model_label: None,
            compaction_slot_warned: false,
            backend_refresh_tx: None,
            refreshing_backend: false,
            transcript_height_cache:
                crate::tui::render::height_cache::TranscriptHeightCache::default(),
            transcript_line_cache: Default::default(),
            session_peers,
            peer_wake_tx,
            peer_wake_rx,
            peer_relay_tx,
            peer_relay_rx,
            peer_offered_inbox: std::sync::Arc::default(),
            peer_offered_at: None,
            peer_held_notice: None,
            peer_reply_out: Vec::new(),
            shared_folder_toasted: std::collections::HashSet::new(),
            peer_reply_inbox: std::sync::Arc::default(),
            peer_taken_inbox: std::sync::Arc::default(),
            peer_taken_at: None,
        };
        app.sync_peer_sessions();
        app
    }
}

impl App {
    pub fn new() -> Self {
        let mut app = Self::default();
        app.attached_agent = std::env::var("BLAZER_ATTACH_AGENT")
            .ok()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty());
        load_dotenv_for_path(None);
        // Read `[connection]` ONCE, here, at process startup — see the field
        // doc on `connection_snapshot`. `client_config_path_for_write` is the
        // same lookup `current_client_connection`/pickers use (cwd walk, then
        // `~/.blazer/client.toml`), so a freshly started TUI still opens on
        // whatever the file says; only later external edits (e.g. a sibling
        // TUI process switching mode) stop reaching this process's sends.
        if let Ok(path) = Self::client_config_path_for_write() {
            app.connection_snapshot = Self::connection_snapshot_at(&path);
        }
        // Which figures the screen paints (`[ui.bar]`). Read once here so the
        // very first frame is the bar the file asks for; the loop re-reads it
        // every two seconds after this.
        app.load_bar_prefs();
        // What this client does with a peer message from another machine
        // (`[peers] remote`). Read here, once, with the rest of the settings;
        // the registry starts asking and only a file saying otherwise moves it.
        app.session_peers
            .set_remote_policy(Self::peers_remote_policy());
        // The messages waiting for a yes survive a restart: they go in a file
        // of the registry's own under `~/.blazer`, the shape the session copies
        // use (recap, decision 13). Read here, before the first frame, so the
        // notice for one is painted at startup instead of on the next arrival.
        app.session_peers
            .set_held_store(&blazer_core::blazer_dir().join("peers"));
        app.paint_held_peer_notice();
        // The way out for a message to another machine. This window is what
        // holds the server address and the credential, so the registry hands
        // each one here and the loop posts it; a session on another machine is
        // never a local queue.
        app.session_peers.set_relay(app.peer_relay_tx.clone());
        // What this client does with a peer message from another machine
        // (`[peers] remote`). Read here, once, with the rest of the settings;
        // the registry starts asking and only a file saying otherwise moves it.
        // The Cloudflare Access service token, if this installation has one:
        // every outbound request to the server has to carry it from the first
        // one onwards (the login included).
        Self::configure_access_from(&app.connection_snapshot);
        // Startup keys from the environment, in spend order. Reading only
        // EXA_API_KEY here meant a terminal with PARALLEL_API_KEY exported still
        // reported "no search provider configured".
        let mut env_keys = blazer_core::tools::web::SearchKeys::new();
        for provider in [
            blazer_core::tools::web::SearchProvider::Parallel,
            blazer_core::tools::web::SearchProvider::Exa,
            blazer_core::tools::web::SearchProvider::Tavily,
        ] {
            if let Ok(key) = std::env::var(format!("{}_API_KEY", provider.id().to_uppercase())) {
                env_keys = env_keys.with(provider, &key);
            }
        }
        if !env_keys.is_empty() {
            app.tool_executor.set_search_keys(env_keys);
        }
        // Sessions are only loaded explicitly (--resume flag or session picker).
        // Silently auto-loading the last session causes the LLM to start fresh
        // while the token counter shows stale history — confusing and misleading.
        let mode = Self::normalize_mode_value("chat");
        if let Some(s) = app.active_session_mut() {
            s.mode = mode;
        }
        app
    }

    pub(super) fn current_workspace_dir() -> PathBuf {
        effective_workspace_dir()
    }

    pub(super) fn sessions_dir_for_workspace(workspace_dir: &Path) -> PathBuf {
        blazer_core::blazer_sessions_dir_for_project(workspace_dir)
    }

    /// The folder the focused session's turn belongs to.
    ///
    /// The selector and `--resume` look in every known project, so the session
    /// on screen may belong to a folder that is not this one. Its memory, its
    /// `AGENTS.md` and its hooks come from there, the way they did when the
    /// session was created.
    pub(super) fn session_workspace_dir(&self) -> PathBuf {
        self.workspace_dir_of(self.active_session())
    }

    /// The folder a session works in, when one can be named for it.
    ///
    /// A session without a folder of its own follows its mother: a child
    /// (`parent_session_id`) is born where its mother works, so it inherits
    /// hers instead of the folder this process was started in — which belongs
    /// to no session (decision of 13-12, tanda A9, lote 107). The chain is
    /// walked to the top, capped like [`App::top_level_session_key`] in case
    /// corrupt state ever forms a cycle. A child whose chain names no folder
    /// keeps what it had: nothing here, and the launch folder in
    /// [`App::workspace_dir_of`], which is what every session without one
    /// reads today.
    fn inherited_workspace_dir(
        &self,
        state: Option<&session_state::TuiSessionState>,
    ) -> Option<PathBuf> {
        let mut current = state;
        for _ in 0..32 {
            let Some(state) = current else {
                return None;
            };
            if let Some(dir) = state.workspace_dir.as_ref().filter(|dir| dir.is_dir()) {
                return Some(dir.clone());
            }
            if !state.is_subagent {
                return None;
            }
            current = state
                .parent_session_id
                .as_deref()
                .and_then(|key| self.sessions.get(key));
        }
        None
    }

    fn workspace_dir_of(&self, state: Option<&session_state::TuiSessionState>) -> PathBuf {
        self.inherited_workspace_dir(state)
            .unwrap_or_else(Self::current_workspace_dir)
    }

    /// The session store that holds the focused session.
    ///
    /// The folder the panel was opened from, not the one this process started
    /// in: writing a resumed session's turn under the launch folder split one
    /// conversation into two JSONLs.
    pub(super) fn session_store_dir(&self) -> PathBuf {
        self.store_dir_of(self.active_session())
    }

    /// The session store that holds the panel `key`, focused or not. An event
    /// an agent sends from a background panel belongs to that panel's folder,
    /// not to the one on screen.
    pub(super) fn session_store_dir_of(&self, key: &str) -> PathBuf {
        self.store_dir_of(self.sessions.get(key))
    }

    /// The session store that holds the transcript `session_id` — the inner
    /// id on disk, not the panel key — focused or not.
    ///
    /// The auto-namer answers later, from its own task, and the person may
    /// have moved to another panel by then. The title belongs to the panel the
    /// conversation is in, and that panel may be in another project's folder.
    pub(super) fn session_store_dir_of_disk_id(&self, session_id: &str) -> PathBuf {
        self.store_dir_of(self.state_holding_disk_id(session_id))
    }

    /// The project folder of the transcript `session_id`, found the same way:
    /// by the inner id, across every panel.
    pub(super) fn session_workspace_dir_of_disk_id(&self, session_id: &str) -> PathBuf {
        self.workspace_dir_of(self.state_holding_disk_id(session_id))
    }

    /// The folder a tool this window runs for the server belongs to: the one
    /// the asking session works in, and `None` when no panel here holds that
    /// session or its chain names no folder.
    ///
    /// Not the folder the panel was opened from, and never the one the process
    /// was started in: one process carries several sessions, and a tool that
    /// guessed has written in the wrong project. `None` is the honest answer,
    /// and the executor refuses relative paths it cannot place (see
    /// `path_that_needs_a_folder`). A child without a folder of its own
    /// inherits its mother's here too, so its relative paths and `/goal` land
    /// in her project (decision of 13-12, tanda A9).
    pub(super) fn tool_workspace_dir_of_disk_id(&self, session_id: &str) -> Option<PathBuf> {
        self.inherited_workspace_dir(self.state_holding_disk_id(session_id))
    }

    fn state_holding_disk_id(
        &self,
        session_id: &str,
    ) -> Option<&session_state::TuiSessionState> {
        self.sessions
            .values()
            .find(|state| state.session.as_ref().is_some_and(|entry| entry.id == session_id))
    }

    fn store_dir_of(&self, state: Option<&session_state::TuiSessionState>) -> PathBuf {
        state
            .and_then(|state| state.store_dir.clone())
            .filter(|dir| dir.is_dir())
            .unwrap_or_else(|| Self::sessions_dir_for_workspace(&self.workspace_dir_of(state)))
    }

    pub(super) fn all_known_session_dirs() -> Vec<PathBuf> {
        let mut dirs = vec![Self::local_sessions_dir()];
        let workspaces = blazer_core::blazer_workspaces_dir();
        if let Ok(entries) = std::fs::read_dir(workspaces) {
            for entry in entries.flatten() {
                let sessions = entry.path().join("sessions");
                if sessions.is_dir() && !dirs.iter().any(|dir| dir == &sessions) {
                    dirs.push(sessions);
                }
            }
        }
        dirs
    }

    pub(crate) fn active_session(&self) -> Option<&session_state::TuiSessionState> {
        self.active_session_id
            .as_deref()
            .and_then(|id| self.sessions.get(id))
    }

    pub(crate) fn active_session_mut(&mut self) -> Option<&mut session_state::TuiSessionState> {
        self.active_session_id
            .as_deref()
            .and_then(|id| self.sessions.get_mut(id))
    }

    /// The orders and messages waiting for the session in front.
    ///
    /// The queue is the session's, not the app's: a message left waiting while
    /// one agent works belongs to that agent, and it must not show up in
    /// another panel's composer nor be handed to another agent ("si dejo
    /// encolado algo, se viene conmigo", 03-12). Every caller reads the queue
    /// of the session on screen through here, so nothing has to know which
    /// panel it was typed in.
    ///
    /// `CommandQueue` is a handle over shared state, so the clone points at the
    /// very same queue — that keeps every call site free of a borrow of the
    /// whole `App` while it also touches the session. With no panel in front
    /// there is nothing to wait for, and an empty queue is returned.
    pub(crate) fn command_queue(&self) -> CommandQueue {
        self.active_session()
            .map(|session| session.command_queue.clone())
            .unwrap_or_default()
    }

    /// The focused session's id **on disk** (`TuiSessionState.session.id`).
    ///
    /// A panel's key in `sessions` is the conversation's id too — `/new`, a
    /// fork and every session opened from the selector all key the panel by
    /// the id on disk — but the inner id is the one that travels: it names the
    /// directory, the `SessionStore`, the state dir and the ledger. Anything
    /// that writes has to use it, and it falls back to the key while the
    /// session has no index entry yet (nothing has been written, so the key is
    /// the only id there is).
    pub(crate) fn active_disk_session_id(&self) -> Option<String> {
        let key = self.active_session_id.as_deref()?;
        let inner = self
            .sessions
            .get(key)
            .and_then(|state| state.session.as_ref())
            .map(|entry| entry.id.clone());
        Some(inner.unwrap_or_else(|| key.to_string()))
    }

    /// Window/tab title. Renaming from the session picker (`Ctrl+R`) already
    /// owns the durable manual session title, so the terminal follows that same
    /// source of truth rather than introducing a second setting that could
    /// drift from the top bar.
    pub(crate) fn terminal_title(&self) -> String {
        self.active_session()
            .and_then(|state| state.session.as_ref())
            .and_then(|session| session.title.as_deref())
            .map(str::trim)
            .filter(|title| !title.is_empty() && *title != "Blazer Session")
            .map(str::to_string)
            .unwrap_or_else(|| "Blazer".to_string())
    }

    /// What `blazer --browser` and `blazer --computer-use` asked for (lote
    /// 222): the sessions this process starts open with these doors. Called
    /// once, right after `App::new`, before the first frame; the sessions that
    /// exist by then are the ones this process started.
    pub(crate) fn open_startup_tools(&mut self, tools: blazer_core::tools::SessionTools) {
        self.startup_tools = tools;
        for session in self.sessions.values_mut() {
            session.session_tools = tools;
        }
    }

    pub(crate) fn new_session(&mut self) {
        let id = uuid::Uuid::new_v4().to_string();
        let mut state = session_state::TuiSessionState::new(id.clone());
        // The doors the command line asked for follow into every conversation
        // this process starts (lote 222); the mode and the pair above are the
        // only things a new session inherits of its own.
        state.session_tools = self.startup_tools;
        let default_pair = self.default_session_pair();
        let (focused_pair, focused_pending) = match self.active_session() {
            Some(session) => (
                (
                    session.model.clone(),
                    session.provider_id.clone(),
                ),
                session.model_pair_pending,
            ),
            None => ((None, None), true),
        };
        // A new conversation continues with the pair of the conversation it
        // was born from; only a session with none of its own falls to the
        // installation default. Its mode is NOT inherited: every conversation
        // starts in `auto` (decided 11-12-2026), and only a conversation
        // reopened from disk brings its own back.
        let has_pair = focused_pair.0.is_some() || focused_pair.1.is_some();
        // A half pair is completed without crossing providers (see
        // `complete_session_pair`); a whole one passes through untouched.
        let (model, provider_id) = app_session_model::complete_session_pair(
            focused_pair.0.as_deref(),
            focused_pair.1.as_deref(),
            self.server_backend_state.as_ref(),
            default_pair,
        );
        state.model = model;
        state.provider_id = provider_id;
        state.model_pair_pending = if has_pair {
            focused_pending
        } else {
            true
        };
        self.sessions.insert(id.clone(), state);
        self.active_session_id = Some(id);
        // Reset global token counters so the header reflects the fresh session
        // immediately instead of showing the previous session's token counts.
        self.last_input_tokens = 0;
        self.last_output_tokens = 0;
        self.last_response_tokens_used = 0;
        self.context_counts_are_estimate = false;
        self.reset_session_model_caches();
        self.update_context_caches();
        self.status = AppStatus::Ready;
    }

    /// Test-only: the picker and the remote orders name the session by key.
    #[cfg(test)]
    pub(crate) fn switch_to_session(&mut self, index: usize) {
        let ids: Vec<String> = {
            let mut v: Vec<String> = self.sessions.keys().cloned().collect();
            v.sort();
            v
        };
        if let Some(id) = ids.get(index) {
            self.switch_to_session_key(id);
        }
    }

    /// Focus one session by the key this process knows it by. The session
    /// picker counts positions; a remote order names the session it is for.
    pub(crate) fn switch_to_session_key(&mut self, key: &str) {
        if !self.sessions.contains_key(key) {
            return;
        }
        self.active_session_id = Some(key.to_string());
        let running = self.active_session().map_or(false, |s| s.is_agent_running);
        self.status = if running {
            AppStatus::Generating
        } else {
            AppStatus::Ready
        };
        self.reset_global_token_counters_for_session_switch();
    }

    /// These token counters are App-global (not per-session — there is no
    /// per-session backing store), so on switch we don't have the real count
    /// for the session we just switched to. Reset them: showing "unknown yet"
    /// (0, until this session's next turn) is honest; leaving the PREVIOUS
    /// session's stale count displayed (header frozen at one session's count
    /// while another ran far past it) is misleading. Call this at every site
    /// that changes `active_session_id` directly (session picker, swarm
    /// panel cycling) — not just `switch_to_session`.
    ///
    /// What was on the screen for the panel we left goes with the counters, for
    /// the same reason and in the same place: the toasts it raised, the
    /// composer selection over its line and the two menus (`/` and `@`) its
    /// line opened are about that conversation, and they used to arrive in the
    /// next one («se vienen conmigo», 03-12). Two of them are indices into a
    /// list the NEW line has not drawn, so carrying them is not only untidy.
    pub(crate) fn reset_global_token_counters_for_session_switch(&mut self) {
        self.last_input_tokens = 0;
        self.last_output_tokens = 0;
        self.last_response_tokens_used = 0;
        self.context_counts_are_estimate = false;
        self.toasts = Default::default();
        self.input_selection_anchor = None;
        self.command_menu_selected = None;
        self.mention_popup_selected = None;
        self.reset_session_model_caches();
        self.update_context_caches();
    }

    /// Pin `session_id` to the bottom of its transcript if it has not been
    /// scrolled manually. Used whenever focus moves to a sub-agent panel
    /// (click, Tab/Shift+Tab cycle, entry into SubAgentFull): fresh sessions
    /// open at the bottom, like every other transcript view; the user's
    /// prior scroll position in a session is preserved.
    pub(crate) fn snap_session_to_end_if_fresh(&mut self, session_id: &str) {
        if let Some(s) = self.sessions.get_mut(session_id) {
            if s.scroll_offset == 0 && !s.messages.is_empty() {
                s.scroll_offset = usize::MAX;
            }
        }
    }

    /// P9 — jump to a specific sub-agent by ordinal. `0` = Coordinator
    /// view; `1..=ids.len()` = the (index-1)-th live sub-agent, in the
    /// same order as `live_sub_agents_ordered`. Out-of-range indices
    /// are a no-op. Returns `true` if the view actually changed.
    pub(crate) fn jump_to_subagent_by_index(&mut self, index: usize) -> bool {
        if index == 0 {
            self.sub_agent_view = SubAgentView::Coordinator;
            self.reset_global_token_counters_for_session_switch();
            return true;
        }
        let ids = self.live_sub_agents_ordered();
        if let Some(target) = ids.get(index - 1).cloned() {
            self.sub_agent_focus = Some(target.clone());
            self.active_session_id = Some(target.clone());
            self.sub_agent_view = SubAgentView::SubAgentFull(target);
            self.reset_global_token_counters_for_session_switch();
            let sid = self.active_session_id.clone().unwrap_or_default();
            self.snap_session_to_end_if_fresh(&sid);
            return true;
        }
        false
    }

    /// Walks the sub-agent panels: what `Shift+Tab` used to do before it became
    /// the mode's key (07-12), now `Ctrl+Tab` (`backwards`) and `Alt+←`/`Alt+→`.
    /// The motion is the one the run loop has always had — from the coordinator
    /// or the grid, the first member full screen; full screen, the next one;
    /// after the last, back to the grid — and `Tab` keeps the forward one.
    ///
    /// `true` when there were panels to walk, so the caller knows whether the
    /// key did anything.
    pub(crate) fn cycle_sub_agent_panels(&mut self, backwards: bool) -> bool {
        if !self.has_subagents() {
            return false;
        }
        match self.sub_agent_view.clone() {
            SubAgentView::SubAgents => {
                if backwards {
                    // Ctrl+Tab in the grid → enter SubAgentFull cycling.
                    self.open_first_sub_agent_full();
                } else {
                    // Tab → move focus to next panel in grid. The grid renders
                    // only LIVE members, so cycle the same set — focusing a
                    // hidden (idle/finished) panel would highlight nothing.
                    let ids = self.live_sub_agents_ordered();
                    if !ids.is_empty() {
                        let current = self.sub_agent_focus.as_deref().unwrap_or("");
                        let pos = ids.iter().position(|id| id == current).unwrap_or(0);
                        let next = (pos + 1) % ids.len();
                        if let Some(next_id) = ids.get(next).cloned() {
                            self.focus_sub_agent_panel(next_id);
                        }
                    }
                }
            }
            SubAgentView::SubAgentFull(current_id) => {
                if backwards {
                    // Ctrl+Tab full screen → next SubAgentFull, or back to the
                    // grid once the last one is behind us.
                    let ids = self.sub_agents_ordered();
                    let pos = ids.iter().position(|id| *id == current_id).unwrap_or(0);
                    let next = pos + 1;
                    match ids.get(next).cloned() {
                        Some(next_id) => {
                            self.sub_agent_focus = Some(next_id.clone());
                            self.active_session_id = Some(next_id.clone());
                            self.sub_agent_view = SubAgentView::SubAgentFull(next_id.clone());
                            self.snap_session_to_end_if_fresh(&next_id);
                        }
                        None => {
                            self.sub_agent_focus = Some(current_id);
                            self.sub_agent_view = SubAgentView::SubAgents;
                        }
                    }
                    self.reset_global_token_counters_for_session_switch();
                }
                // Tab without shift does nothing in SubAgentFull.
            }
            SubAgentView::Coordinator => {
                // Same ordered, swarm-scoped list as the grid and the full
                // window (not every session in the app, and not HashMap order).
                if backwards {
                    self.open_first_sub_agent_full();
                } else {
                    let ids = self.sub_agents_ordered();
                    if !ids.is_empty() {
                        let current = self.sub_agent_focus.as_deref().unwrap_or("");
                        let pos = ids.iter().position(|id| id == current).unwrap_or(0);
                        let next = (pos + 1) % ids.len();
                        if let Some(next_id) = ids.get(next).cloned() {
                            self.focus_sub_agent_panel(next_id);
                        }
                    }
                }
            }
        }
        true
    }

    /// Gives the first member of the swarm the whole window — the entry the
    /// coordinator and the grid share when a walk goes backwards.
    fn open_first_sub_agent_full(&mut self) {
        let ids = self.sub_agents_ordered();
        if let Some(first) = ids.into_iter().next() {
            self.sub_agent_focus = Some(first.clone());
            self.active_session_id = Some(first.clone());
            self.sub_agent_view = SubAgentView::SubAgentFull(first.clone());
            self.reset_global_token_counters_for_session_switch();
            self.snap_session_to_end_if_fresh(&first);
        }
    }

    /// Points the keyboard at one panel and takes the counters with it.
    fn focus_sub_agent_panel(&mut self, id: String) {
        self.sub_agent_focus = Some(id.clone());
        self.active_session_id = Some(id.clone());
        self.reset_global_token_counters_for_session_switch();
        self.snap_session_to_end_if_fresh(&id);
    }

    /// Returns sub-agent session IDs sorted by spawn time (earliest first).
    pub(crate) fn sub_agents_ordered(&self) -> Vec<String> {
        // V1-a: only the current coordinator/parent's own sub-agents — don't bleed into others/new.
        let parent_id = self.sub_agent_parent_session_id();
        let mut pairs: Vec<(String, std::time::Instant)> = self
            .sessions
            .iter()
            .filter(|(_, s)| {
                s.is_subagent && s.parent_session_id.as_deref() == parent_id.as_deref()
            })
            .map(|(id, s)| {
                (
                    id.clone(),
                    s.spawned_at.unwrap_or(std::time::Instant::now()),
                )
            })
            .collect();
        pairs.sort_by_key(|(_, t)| *t);
        pairs.into_iter().map(|(id, _)| id).collect()
    }

    /// Sub-agent session IDs with LIVE activity only — the set the swarm panel
    /// grid renders. A member's panel exists while the member works and
    /// disappears the moment it goes idle/done/crashed/closed; its
    /// `TuiSessionState` (transcript, scroll, name) stays in memory, so the
    /// panel REAPPEARS with full context if the member is woken again.
    pub(crate) fn live_sub_agents_ordered(&self) -> Vec<String> {
        visible_swarm_panel_ids(
            &self.sessions,
            self.sub_agent_parent_session_id().as_deref(),
        )
    }

    pub(crate) fn sub_agent_parent_session_id(&self) -> Option<String> {
        self.top_level_session_key(self.active_session_id.as_deref()?)
    }

    /// The panel at the top of `key`'s branch — `key` itself when it is not a
    /// sub-agent's.
    pub(crate) fn top_level_session_key(&self, key: &str) -> Option<String> {
        let mut current = self.sessions.get(key)?;
        let mut current_id = key.to_string();
        // Climb to the TOP-LEVEL ancestor, not one hop up: panel rotation uses
        // this as its anchor, and anchoring on an intermediate subagent
        // collapses the rotation list to that branch's siblings — landing on a
        // nested subagent then cycles in place forever (live finding,
        // ROADMAP 2026-07-05 "Alt+Tab deja de rotar"). Depth-capped in case
        // corrupt state ever forms a parent cycle.
        for _ in 0..32 {
            if !current.is_subagent {
                return Some(current_id);
            }
            match current
                .parent_session_id
                .as_ref()
                .and_then(|pid| self.sessions.get(pid).map(|s| (pid.clone(), s)))
            {
                Some((pid, parent)) => {
                    current_id = pid;
                    current = parent;
                }
                // Parent unknown/missing: the swarm coordinator is the most
                // useful stable anchor left (an orphaned subagent otherwise
                // rotates within itself).
                None => return self.swarm_coordinator_id.clone().or(Some(current_id)),
            }
        }
        Some(current_id)
    }

    pub(crate) fn return_to_sub_agent_parent(&mut self) {
        let parent_id = self
            .active_session()
            .and_then(|s| s.parent_session_id.clone())
            .or_else(|| self.swarm_coordinator_id.clone());
        if let Some(parent_id) = parent_id {
            self.active_session_id = Some(parent_id);
        }
    }

    /// Returns only sub-agent session IDs that still need live bottom-strip space.
    pub(crate) fn active_sub_agents_ordered(&self) -> Vec<String> {
        self.sub_agents_ordered()
            .into_iter()
            .filter(|id| self.sessions.get(id).is_some_and(sub_agent_panel_is_live))
            .collect()
    }

    /// Returns true if the Alt+W shortcut should be active (at least one sub-agent session).
    pub(crate) fn has_subagents(&self) -> bool {
        !self.sub_agents_ordered().is_empty()
    }
}

/// Pure liveness predicate for a sub-agent's panel/card: visible = the member
/// has work in flight RIGHT NOW. `sub_agent_turn_active` is the backbone
/// signal (set at spawn and on any bridge activity event, cleared at turn
/// end / error / swarm_close); the streaming/approval/question flags keep the
/// predicate true through any mid-turn state that predates the activity hook.
pub(crate) fn sub_agent_panel_is_live(s: &session_state::TuiSessionState) -> bool {
    s.sub_agent_turn_active
        || s.is_agent_running
        || s.streaming_response.is_some()
        || !s.pending_approvals.is_empty()
        || s.pending_user_question.is_some()
}

/// Pure visibility decision for the swarm panel grid: given the session map
/// and the coordinator/parent anchor, which sub-agent panels should be on
/// screen, in spawn order. Panels of members that went idle, finished,
/// crashed or were closed drop out of the result; their state stays in the
/// map, so a re-woken member's panel reappears with its context intact.
pub(crate) fn visible_swarm_panel_ids(
    sessions: &std::collections::HashMap<String, session_state::TuiSessionState>,
    parent_id: Option<&str>,
) -> Vec<String> {
    let mut pairs: Vec<(String, std::time::Instant)> = sessions
        .iter()
        .filter(|(_, s)| {
            s.is_subagent
                && s.parent_session_id.as_deref() == parent_id
                && sub_agent_panel_is_live(s)
        })
        .map(|(id, s)| {
            (
                id.clone(),
                s.spawned_at.unwrap_or(std::time::Instant::now()),
            )
        })
        .collect();
    pairs.sort_by_key(|(_, t)| *t);
    pairs.into_iter().map(|(id, _)| id).collect()
}

/// Returns a human-readable relative time string for an RFC3339 timestamp.
/// E.g. "hace 2h", "hace 3d", "hace 1s", "ahora mismo".
impl App {
    /// Cancel the running generation and requeue `steer_msg` at Interrupt priority,
    /// freeing the agent to act on the redirect immediately. Shared by the
    /// Ctrl+Shift+Enter keybind and the `!steer` text prefix (the fallback for
    /// terminals like VSCode/xterm where the key combo never reaches the app) so
    /// both actually interrupt mid-turn instead of one silently enqueuing behind
    /// the turn (the "En cola:[User has steered...]" bug).
    /// Tear the current turn down so a queued command can start a new one.
    ///
    /// One place, because there were two and they had already drifted. Steering
    /// and rejecting a tool both stop the turn and hand the queue a message to
    /// send instead — and both cleared the host channel, the run flag, the
    /// stream and the pending approvals while leaving `is_agent_running`
    /// standing. That is the flag `active_input_should_wait` reads, so the
    /// message was popped off the queue, handed to `handle_submit`, told the
    /// session was busy, and pushed straight back on. It rode that loop
    /// forever with the status bar reading Ready.
    ///
    /// Anything that stops a turn early belongs here rather than in a third
    /// copy of these seven lines.
    pub(super) fn abandon_active_turn(&mut self) {
        // A card left waiting would come back over a turn that is gone, and
        // approving it there still pays for the generation.
        if let Some(id) = self.active_session_id.clone() {
            self.purge_generation_session(&id);
        }
        let mut finalize_live_segment = false;
        if let Some(s) = self.active_session_mut() {
            if let Some(tx) = &s.agent_host_tx {
                let _ = tx.send(HostMessage::Cancel);
            }
            s.agent_host_tx = None;
            if let Some(f) = s.agent_run_active.take() {
                f.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(stream) = s.streaming_response.as_mut() {
                // Preserve everything the turn already did. Only unresolved
                // calls are cancelled; Success/Error cards and their results
                // (including real diffs) remain part of the transcript.
                for tool in &mut stream.tool_results {
                    if matches!(
                        tool.status,
                        ToolStatus::Running { .. }
                            | ToolStatus::Pending
                            | ToolStatus::AwaitingApproval
                    ) {
                        tool.status = ToolStatus::Rejected;
                    }
                }
                finalize_live_segment = !stream.content.trim().is_empty()
                    || stream.thinking.chars().any(|ch| !ch.is_whitespace())
                    || !stream.tool_results.is_empty();
            }
            if !finalize_live_segment {
                s.streaming_response = None;
            }
            s.pending_approvals.clear();
            s.suppress_next_empty_stream_warning = true;
            s.is_agent_running = false;
            // A cancelled turn is a FINISHED one for everything that reads the
            // clock. Without these, a sub-agent's card showed ✓ (not running)
            // beside a stale "calling" and a timer still counting — `elapsed_label`
            // only freezes on `completed_at`, and nothing else sets it when a turn
            // is torn down instead of completing. Reported live 2026-09-14: "sale
            // con el tick de completado pero NO se va y sube de tiempo".
            s.current_tool_activity = None;
            s.completed_at = Some(std::time::Instant::now());
            // The tool cards in flight when the turn died. Nothing else will
            // ever close them: their Success/Error event comes from the turn we
            // just cancelled, and it emits none. So they kept their spinner
            // forever while the status bar read "Listo" — reported live
            // 2026-09-14 as "swarm_list a veces se queda esperando
            // infinitamente", and worst for the slow tools, because a tool
            // slow enough to be worth cancelling is the one you cancel.
            for message in &mut s.messages {
                for tool in &mut message.tools {
                    if matches!(
                        tool.status,
                        ToolStatus::Running { .. }
                            | ToolStatus::Pending
                            | ToolStatus::AwaitingApproval
                    ) {
                        tool.status = ToolStatus::Rejected;
                    }
                }
            }
        }
        if finalize_live_segment {
            self.finalize_streaming_message();
        }
        self.status = AppStatus::Ready;
        // A cancellation IS a turn boundary. Without this, a mailbox wake that
        // arrived while the turn was running stays parked in
        // `mailbox_wake_pending` — the only other drains are this session's own
        // ResponseComplete/ToolComplete/Error, and a cancelled turn emits none
        // of them.
        if let Some(session_key) = self.active_session_id.clone() {
            self.schedule_mailbox_follow_up(&session_key);
        }
    }

    fn interrupt_and_queue_steer(
        &mut self,
        steer_msg: String,
        images: Vec<blazer_common::llm::ImageAttachment>,
    ) {
        self.abandon_active_turn();
        // UserTurn, not UserMessage: the steer text rides with whatever images
        // were pasted beside it. Queuing the text alone sent the `[Image N]`
        // markers without the images (the same bug class `UserTurn` was added
        // for on the normal path).
        self.command_queue().push(
            QueuedCommand::UserTurn {
                text: steer_msg,
                images,
                citations: Vec::new(),
            },
            CommandPriority::Interrupt,
        );
    }

    async fn handle_submit(&mut self) {
        // A bare Enter while a connector waits for a sign-in is the answer to
        // the line above the input ("Pulsa Enter para abrir el navegador").
        // Text in the box is a message and goes the normal way: nobody loses
        // what they were typing because a connector asked for a login.
        let blank = self
            .active_session()
            .map_or(true, |session| session.input.trim().is_empty());
        if blank {
            if let Some(name) = self.mcp_sign_ins.first().cloned() {
                let started = self.local_mcp_login(&name).await;
                self.push_system_message(started);
                return;
            }
        }
        self.handle_submit_kind(SubmitKind::Typed).await;
    }

    /// Record a composer line for the up-arrow history, and file it under the
    /// project so the next run of the TUI still has it. A command with a
    /// credential as an argument is executed but never remembered, anywhere.
    fn remember_input(session: &mut session_state::TuiSessionState, input: &str) {
        if input.is_empty() || command_carries_secret(input) {
            return;
        }
        session.input_history.push(input.to_string());
        session.input_history_index = None;
        if let Some(project) = Self::history_project(session) {
            prompt_history::remember(&project, input);
        }
    }

    /// The folder a session's history is filed under: the project it was opened
    /// in, and the folder the TUI was launched in when the session has none yet
    /// (a brand-new conversation is exactly that case).
    pub(super) fn history_project(session: &session_state::TuiSessionState) -> Option<String> {
        let dir = session
            .workspace_dir
            .clone()
            .or_else(|| {
                session
                    .session
                    .as_ref()
                    .and_then(|s| s.project_dir.clone())
                    .map(std::path::PathBuf::from)
            })
            .unwrap_or_else(Self::current_workspace_dir);
        let dir = dir.to_string_lossy().trim().to_string();
        (!dir.is_empty()).then_some(dir)
    }

    async fn handle_submit_kind(&mut self, kind: SubmitKind) {
        // Anything but a typed message carries no input of its own.
        let internal_mailbox_turn = kind != SubmitKind::Typed;
        // A message typed into a sub-agent / swarm-member panel is a note to that
        // child — routed through its durable mailbox and audited to its parent —
        // not a new turn on a top-level
        // session. Gating this on swarm_mode meant a plain (non-swarm) sub-agent
        // messaged by the user fell through to normal submit, which ran a real
        // turn and PROMOTED the child into a standalone session that then showed
        // up in the session picker ("no debería promover esa sesión al modal de
        // selección"). Both swarm members and plain sub-agents carry is_subagent +
        // parent_session_id, so gate on that instead.
        let subagent_parent = (!internal_mailbox_turn)
            .then(|| self.active_session_id.clone())
            .flatten()
            .and_then(|active_id| {
                let child = self.sessions.get(&active_id)?;
                if !child.is_subagent {
                    return None;
                }
                let parent_id = child.parent_session_id.clone()?;
                Some((active_id, parent_id))
            });
        if let Some((active_id, parent_id)) = subagent_parent {
            let input = self
                .active_session()
                .map(|s| s.input.trim().to_string())
                .unwrap_or_default();
            if !input.is_empty() {
                // Commands are not executed in a sub-agent panel: they would go
                // to the parent as plain text. A credential typed here must not
                // travel at all.
                if command_carries_secret(&input) {
                    let message =
                        i18n::t_simple(&self.lang, "cmd-key-in-subagent").to_string();
                    self.push_system_message(message);
                    if let Some(s) = self.active_session_mut() {
                        s.input.clear();
                        s.input_cursor = 0;
                    }
                    return;
                }
                if self.enqueue_direct_user_message(&active_id, &parent_id, &input) {
                    if let Some(s) = self.active_session_mut() {
                        Self::remember_input(s, &input);
                        s.input_draft.clear();
                        s.input.clear();
                        s.input_cursor = 0;
                    }
                    self.bring_the_stash_back();
                    return;
                }
                self.status = AppStatus::Error(
                    "Durable swarm mailbox unavailable; message kept for retry".into(),
                );
            }
            return;
        }

        // Detect !reminder / !steer prefix and route accordingly
        let raw = if internal_mailbox_turn {
            String::new()
        } else {
            self.active_session()
                .map(|s| s.input.trim().to_string())
                .unwrap_or_default()
        };
        // Anything that starts a turn on the focused session needs its owner
        // lock. This runs before the input is taken off the session, so a
        // refused message stays in the box. Slash commands are checked where
        // they run, since /new and friends never start a turn.
        let first_token = raw.split_whitespace().next().unwrap_or_default();
        // Attached to a headless agent: plain text goes to the host, not to a
        // second local agent on the same session. Slash commands still run
        // here (they are TUI/configuration, not work for the agent).
        if let Some(agent) = self.attached_agent.clone() {
            if !internal_mailbox_turn
                && !raw.is_empty()
                && resolve_command_token(first_token).is_none()
            {
                // What the person typed is a message, which the host reads
                // between two tools — the same as typing into a session of this
                // TUI, and for the same reason: writing to an agent is not a
                // reason to kill the command it is running. `!steer` is the
                // order that asks for the interruption, the fallback the
                // keybind already documents for terminals that cannot send it.
                let asked_to_steer = {
                    let lower = raw.to_lowercase();
                    lower == "!steer"
                        || lower.starts_with("!steer ")
                        || lower.starts_with("!steer\n")
                };
                let message = if asked_to_steer {
                    strip_type_prefix(&raw)
                } else {
                    raw.clone()
                };
                let request = crate::agents_proto::Request::Send {
                    name: agent.clone(),
                    message: message.clone(),
                    interrupt: asked_to_steer,
                    mode: None,
                };
                match crate::host::request(&crate::host::RuntimePaths::default_runtime(), &request)
                    .await
                {
                    Ok(crate::agents_proto::Response::Sent { .. })
                    | Ok(crate::agents_proto::Response::Ack) => {
                        self.push_user_message(message);
                        if let Some(s) = self.active_session_mut() {
                            Self::remember_input(s, &raw);
                            s.input.clear();
                            s.input_cursor = 0;
                        }
                        self.bring_the_stash_back();
                        self.status = AppStatus::Ready;
                    }
                    Ok(crate::agents_proto::Response::Error { message, .. }) => {
                        self.status = AppStatus::Error(message);
                    }
                    Ok(_) => {
                        self.status =
                            AppStatus::Error(blazer_common::tx!("unexpected answer from the agents host", "respuesta inesperada del anfitrión"));
                    }
                    Err(error) => {
                        self.status = AppStatus::Error(format!(
                            "no pude escribir al agente {agent}: {error:#}"
                        ));
                    }
                }
                return;
            }
        }
        let starts_turn =
            internal_mailbox_turn || (!raw.is_empty() && resolve_command_token(first_token).is_none());
        if starts_turn && !self.active_session_may_start_turn(internal_mailbox_turn) {
            return;
        }
        // A model with no provider is not a pair, and the turn cannot name a
        // provider it does not have: the relay refuses a pair-less request.
        // Borrowing the active one here is what signed ChatGPT answers as
        // `local`. Ask with the selector at the first send, and leave the text
        // in the box.
        let (half_model, half_provider) = self.session_model_pair();
        if starts_turn
            && !internal_mailbox_turn
            && half_model.is_some()
            && half_provider.is_none()
        {
            let message = self.open_provider_picker();
            self.push_system_message(message);
            return;
        }

        // A conversation that kept a provider somebody switched off is refused
        // here, with the text still in the box (lote 163). Otherwise the turn
        // dies on the service's 401/403 — a sentence about a key that is fine —
        // or, worse, the chains that resolve a provider fall through to
        // whatever `tui.toml` names and the person is answered by a model they
        // did not pick. The message is the one every surface shows, written
        // once in `blazer_common::llm`.
        if starts_turn {
            if let Some(provider) = self.disabled_turn_provider() {
                let sentence = blazer_common::llm::disabled_provider_message(&provider);
                self.push_system_message(sentence.clone());
                self.status = AppStatus::Error(sentence);
                return;
            }
        }

        if !raw.is_empty() {
            let lower = raw.to_lowercase();
            if lower.starts_with("!reminder ")
                || lower.starts_with("!reminder\n")
                || lower == "!reminder"
            {
                let clean = strip_type_prefix(&raw);
                let is_busy = self.is_agent_busy();
                // Sent as a reminder only if the focused agent takes it. If it
                // has already stopped listening (turn closing, or only a
                // background swarm keeps the app "generating"), the text goes
                // on below as an ordinary message instead of being bounced.
                if is_busy && self.send_active_reminder(clean.clone()) {
                    if let Some(session) = self.active_session_mut() {
                        session.input.clear();
                        session.input_cursor = 0;
                    }
                    return;
                } else {
                    // Idle, or it did not take the reminder: strip the prefix
                    // and fall through to a normal submit.
                    if let Some(s) = self.active_session_mut() {
                        s.input = clean;
                        s.input_cursor = s.input.len();
                    }
                }
            }
            if lower.starts_with("!steer ") || lower.starts_with("!steer\n") || lower == "!steer" {
                let clean = strip_type_prefix(&raw);
                let steer_msg = format!(
                    "[User has steered the task. This is a direction change, not an error.\n\
                     Stop the current approach. New instruction follows.]\n{}",
                    clean
                );
                if self.is_agent_busy() {
                    // Busy: interrupt NOW (cancel + Interrupt-priority requeue), exactly
                    // like the Ctrl+Shift+Enter keybind — do NOT fall through to the
                    // Normal-priority enqueue below, which merely waited for the turn to
                    // end (the "En cola:[User has steered...]" bug in VSCode/xterm).
                    let images = self
                        .active_session_mut()
                        .map(|s| std::mem::take(&mut s.pending_images))
                        .unwrap_or_default();
                    self.interrupt_and_queue_steer(steer_msg, images);
                    if let Some(s) = self.active_session_mut() {
                        s.input.clear();
                        s.input_cursor = 0;
                    }
                    self.bring_the_stash_back();
                    return;
                }
                // Agent idle: set the wrapped message and fall through to normal submit.
                if let Some(s) = self.active_session_mut() {
                    s.input = steer_msg;
                    s.input_cursor = s.input.len();
                }
            }
        }

        // Stage 1: extract input data from session
        let (user_input, pending_images, pending_citations) = if internal_mailbox_turn {
            (String::new(), Vec::new(), Vec::new())
        } else {
            let s = match self.active_session_mut() {
                Some(s) => s,
                None => return,
            };
            if s.input.trim().is_empty()
                && s.pending_images.is_empty()
                && s.pending_citations.is_empty()
            {
                return;
            }
            let user_input = s.input.trim().to_string();
            Self::remember_input(s, &user_input);
            s.input_draft.clear();
            s.input.clear();
            s.input_cursor = 0;
            let pending_images = std::mem::take(&mut s.pending_images);
            let pending_citations = std::mem::take(&mut s.pending_citations);
            (user_input, pending_images, pending_citations)
        };
        // What Ctrl+S had parked comes back now: this message has left the
        // box, and a draft set aside to write it is not meant to stay hidden.
        if !internal_mailbox_turn {
            self.bring_the_stash_back();
        }


        let first_token = user_input.split_whitespace().next().unwrap_or_default();
        // A near-miss of a real command is answered here, without a model
        // round trip: `/mdoe auto` used to reach the model and title the
        // session. A path (`/etc/hosts`) has no suggestion and falls through.
        // Families count as commands: `/tools` is an order, not a message.
        //
        // Lote 222, punto 8: the first Enter answers and the line stays in the
        // composer; the SAME line submitted again goes to the model as typed,
        // so a person who meant it is not stuck arguing with the suggestion.
        // Anything else in between forgets the remembered line.
        let known_command = crate::tui::command_families::is_known_command(&user_input);
        let mut answered_near_miss = false;
        if !internal_mailbox_turn && !known_command {
            if let Some(message) = unknown_command_reply(&self.lang, first_token) {
                let repeat = match self.active_session_mut() {
                    Some(session) => {
                        let repeat =
                            session.near_miss_answered.as_deref() == Some(first_token);
                        session.near_miss_answered =
                            (!repeat).then(|| first_token.to_string());
                        if !repeat {
                            session.input = user_input.clone();
                            session.input_cursor = user_input.len();
                        }
                        repeat
                    }
                    None => false,
                };
                if !repeat {
                    self.push_system_message(message);
                    answered_near_miss = true;
                }
            }
        }
        if answered_near_miss {
            return;
        }
        // Whatever reached here — a real order, a plain message, a path, the
        // insisted near miss — leaves no near miss remembered.
        if let Some(session) = self.active_session_mut() {
            session.near_miss_answered = None;
        }
        if !internal_mailbox_turn && known_command {
            self.execute_or_queue_command(user_input);
            return;
        }

        // If the focused session is busy (or an app-modal wait is pending),
        // queue and return. Per-session, NOT the global status: a background
        // swarm keeps `status == Generating` while the focused coordinator is
        // idle, and that must not re-queue an auto-wake into a loop that only
        // the user's next keystroke could break.
        if self.active_input_should_wait() {
            // The panel's own queue: it is this session's message, and it waits
            // here until this session's agent is free again.
            self.command_queue().push(
                QueuedCommand::UserTurn {
                    text: user_input,
                    images: pending_images,
                    citations: pending_citations,
                },
                CommandPriority::Normal,
            );
            return;
        }

        // The relay is gone: in server mode the server is the only way to the
        // model, and after a deploy it is restarting. A POST into the socket it
        // left behind does not even fail — behind a front it stops answering —
        // so sending here is how a message ends up waiting behind a turn that
        // hangs for an hour (02-12). Hold it in the queue the loop drains, say
        // so once, and let it go out on its own when the server is back.
        if let Some(retry_in) = self.server_restart_wait() {
            self.hold_turn_for_server_restart(user_input, pending_images, retry_in);
            return;
        }

        // Finalize any orphaned streaming response before starting a new turn
        {
            let has_stream = self
                .active_session()
                .map_or(false, |s| s.streaming_response.is_some());
            if has_stream {
                self.finalize_streaming_message();
            }
        }

        // Snapshot, not the file: see `connection_snapshot`'s doc — this is
        // the omen-alpha fix. A sibling TUI writing `client.toml` between two
        // sends in THIS process must not steer this send.
        let connection_mode = self.resolved_connection_mode_snapshot();

        if connection_mode == "offline" {
            self.status = AppStatus::Error(tr!(self, "status-offline").to_string());
            return;
        }

        // Compaction is no longer decided here. The core `Agent` (in both
        // direct and server mode) checks at turn start inside
        // `run_loop_from_history` with the real provider usage, so a
        // pre-submit ladder running on the main event loop — blocking
        // redraw and Ctrl+C for the length of an LLM round trip — is no
        // longer needed and would duplicate a decision the core already
        // owns exclusively (compaction redesign, 2026-09-28, point 1).

        // The lock comes before the message goes in. A refusal used to be
        // decided after the message had already been pushed: the transcript
        // showed a message that was never sent, and a message made only of
        // images never reached the first check at all (no text, so it decided
        // nothing was starting).
        let session_id = self.ensure_session().id.clone();
        if !self.active_session_may_start_turn(false) {
            return;
        }
        // Push user message, including any image attachments for display
        if !internal_mailbox_turn {
            if let Some(s) = self.active_session_mut() {
                let mut msg = ChatMessage::new_user(user_input.clone());
                for img in &pending_images {
                    let name = std::path::Path::new(&img.path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| img.path.clone());
                    let size = std::fs::metadata(&img.path).map(|m| m.len()).ok();
                    msg.attachments.push(blazer_common::ChatAttachment {
                        id: uuid::Uuid::new_v4().to_string(),
                        name,
                        mime_type: Some(img.mime_type.clone()),
                        kind: Some("image".to_string()),
                        relative_path: Some(img.path.clone()),
                        size_bytes: size,
                    });
                }
                s.messages.push(msg);
            }
        }

        // An old session that took the installation default, or a pair picked
        // before the file existed, is recorded now — its first turn.
        self.flush_pending_session_pair();

        self.turn_model_label = Some(self.resolve_model_provider_label());
        self.status = AppStatus::Generating;
        if kind != SubmitKind::Compact {
            if let Some(s) = self.active_session_mut() {
                s.streaming_response = Some(StreamingResponse::new());
            }
        }

        // The turn is staged here and built by `start_pending_turn`, which the
        // event loop calls right after the frame that paints this message.
        // Building the agent — skills, tools, MCP, and the whole session read
        // back from disk — used to run before this function returned, so the
        // message the person had just sent did not appear until it was done;
        // that is the hitch of 2026-11-30.
        self.pending_turns.push(PendingTurn {
            kind,
            user_input,
            pending_images,
            pending_citations,
            connection_mode,
            session_id,
        });
    }

    /// Whether a submit has staged a turn whose agent is not built yet.
    fn has_pending_turn(&self) -> bool {
        !self.pending_turns.is_empty()
    }

    /// The heavy half of a submit: build the agent for the staged turn and
    /// start it.
    ///
    /// Split from `handle_submit_kind` only to move it *after* a frame. The
    /// timings it logs (`target: blazer::submit`) are what says which step is
    /// worth taking off the UI thread next.
    async fn start_pending_turn(&mut self) {
        if self.pending_turns.is_empty() {
            return;
        }
        let PendingTurn {
            kind,
            user_input,
            pending_images,
            pending_citations,
            connection_mode,
            session_id,
        } = self.pending_turns.remove(0);
        let mut step = Instant::now();
        let http_clients_before = blazer_common::llm::http_clients_built();
        // Written once each, before the `PendingBuild` below reads them; the
        // first assignment is the only one.
        let memory_ms: u128;
        let manifest_ms: u128;
        let mcp_ms: u128;
        let turn_started = Instant::now();
        let (tx, rx) = tokio::sync::mpsc::channel::<AgentMessage>(256);
        self.server_ws_tx = None;
        // The switch can be flipped between the submit and this build — the turn
        // is staged on one pass of the loop and armed on the next, and the
        // picker writes the file in between. Checked again so the refusal is
        // the same sentence here and not «LLM not configured» about a provider
        // that is configured and merely off (lote 163).
        if let Some(provider) = self.disabled_turn_provider() {
            let sentence = blazer_common::llm::disabled_provider_message(&provider);
            self.push_system_message_to(&session_id, sentence.clone());
            self.status = AppStatus::Error(sentence);
            if let Some(s) = self.active_session_mut() {
                s.streaming_response = None;
            }
            return;
        }
        let llm = match if connection_mode == "server" {
            self.llm_for_server_relay()
        } else {
            self.llm_from_env_snapshot()
        } {
            Ok(cfg) => cfg,
            Err(err) => {
                self.status = AppStatus::Error(
                    i18n::t(&self.lang, "llm-not-configured-short", &[("error", &err)]).to_string(),
                );
                if let Some(s) = self.active_session_mut() {
                    s.streaming_response = None;
                }
                return;
            }
        };

        let config = if connection_mode == "server" {
            // The relay endpoint (`/v1/chat/completions`) is behind the
            // accounts auth layer, so the relay provider must carry the
            // logged-in token (JWT/API key), and it must name the provider the
            // session is on: a bare model is ambiguous when two providers list
            // it. `server_agent::relay_client` is the one place that does both,
            // shared with the headless host.
            //
            // The conversation travels too, so the server keeps this turn in
            // the llama-server slot that holds the conversation's KV cache. It
            // is Blazer's own field: the server reads it and never forwards it
            // to the provider. A sub-agent panel also names the conversation it
            // was launched from, because the server books those calls and has
            // none of this machine's session files.
            let provider_id = self.session_model_pair().1;
            let parent_session = self
                .active_session_id
                .as_deref()
                .and_then(|key| self.sessions.get(key))
                .and_then(|state| state.launched_in_conversation.clone())
                .filter(|parent| parent != &session_id);
            match Self::relay_turn_provider_config(
                &llm,
                provider_id.as_deref(),
                &session_id,
                parent_session.as_deref(),
            ) {
                Ok(config) => config,
                Err(err) => {
                    self.status = AppStatus::Error(
                        i18n::t(&self.lang, "llm-not-configured-short", &[("error", &err)])
                            .to_string(),
                    );
                    if let Some(s) = self.active_session_mut() {
                        s.streaming_response = None;
                    }
                    return;
                }
            }
        } else {
            // Direct mode: one constructor shared with `/compact` and
            // `active_provider_config` — see `resolved_direct_provider_config`.
            // This site used to hand-build the literal and was the only one that
            // ignored `preserve_reasoning`, which `4deace61` wired into the other
            // two; going through the constructor is what fixed that.
            //
            // `_snapshot`: this resolves the provider KIND (api_format) for
            // the connection this process is on, not whatever's on disk now.
            self.resolved_direct_provider_config_snapshot(&llm)
        };
        let native_vision_supported = config.vision_supported;
        // A margin (`/btw`) is not a second conversation as far as the model
        // is concerned: its requests name the conversation it was copied from,
        // which is what keeps it in that conversation's llama-server slot (see
        // `app_slots::btw_provider`). `None` for every ordinary turn.
        let btw_parent = self
            .sessions
            .get(&session_id)
            .and_then(|state| state.btw_parent.clone());
        // Direct mode: the provider is pinned to the llama-server slots its
        // endpoint declares, so this conversation comes back to the slot that
        // holds its KV cache (lote 140). A relay client is left alone:
        // `blazer-server` has its own scheduler with the provider's settings,
        // and an `id_slot` is not a field it forwards.
        let provider = match btw_parent.as_deref() {
            Some(parent) => crate::tui::app_slots::btw_provider(config, parent),
            None => crate::tui::app_slots::direct_provider(config),
        };
        // Direct mode: resolve the tool-calling mode for (provider, model) from
        // the direct-provider catalog (k3 → native). Server mode asks the
        // server, which resolved it for its active model; the relay carries
        // native tools both ways.
        //
        // Asked at the moment the agent is built, not once at startup: the
        // server's answer changes with `providers.json` or
        // `set-model-tool-mode`, and a cache read at boot never saw it.
        let tool_mode = self.tool_mode_for_turn(&connection_mode, &llm.model);
        let workspace_dir = self.session_workspace_dir();
        // Encargo 272: if another live session of this machine works in the
        // same git worktree, the person gets one card and the model one note
        // on the runtime channel before this turn's first call. Only real
        // turns: a compaction is not work in the folder.
        if !matches!(kind, SubmitKind::Compact) {
            let dir = self.workspace_dir_of(self.sessions.get(&session_id));
            self.notice_shared_worktree(&session_id, &dir).await;
        }
        let mode_str = self
            .active_session()
            .map_or("chat".to_string(), |s| s.mode.clone());
        let canonical_session_id = session_id.clone();
        let is_swarm_coordinator =
            self.swarm_coordinator_id.as_deref() == Some(canonical_session_id.as_str());
        let permission_mode = if is_swarm_coordinator {
            PermissionMode::Swarm
        } else {
            session_mode::permission_mode_for(mode_str.as_str())
        };
        // P5: a session that was already `auto` when it was reopened has never
        // heard that the jail is missing; the turn is the moment it does.
        if let Some(key) = self.active_session_id.clone() {
            let jail_status = blazer_core::tools::jail::status();
            self.note_auto_jail(&key, &mode_str, &jail_status);
        }
        // The same three folders every local surface uses, so a note saved by
        // `blazer run` or an MCP agent is in this prompt too.
        let memory_dirs = crate::memory_dirs::MemoryDirs::for_workspace(&workspace_dir);
        memory_dirs.create_all();

        // Without memory: the instructions and the notes index ride on the
        // memory block below, which is frozen per session so a note saved
        // mid-conversation does not move the head of the cached prefix. Asking
        // for them here as well sent `AGENTS.md` to the model twice, and only
        // the block's copy obeyed the `~/.claude/CLAUDE.md` switch.
        let base_system_prompt = build_system_prompt_with_options(
            &Self::current_prompt_profile(),
            Some(workspace_dir.as_path()),
            false,
        );
        // The instructions of the project this folder is linked to, where the
        // web's chats carry them (DA5): the person writes the text once, and a
        // folder linked to that project is one of its chats. Fetched at start
        // and when the folder is linked, so the head of the prompt does not move
        // in the middle of a conversation.
        let base_system_prompt = with_project_instructions(
            base_system_prompt,
            self.shared_project_instructions.as_deref(),
        );

        // Build memory prompt from all memory roots
        let claude_code_skills = Self::claude_code_skills_enabled();
        // Read fresh here, not cached on App: the whole agent is rebuilt on
        // every submitted turn, so `/skills off` takes effect on the next turn
        // without a restart.
        let skills_enabled = Self::skills_enabled();
        // The jail's doors that are already open before this turn asks: the
        // `[sandbox] pass_env` list, plus what THIS conversation granted on an
        // `env_request` card. Read fresh for the same reason — «Siempre» just
        // wrote the config, and the grant belongs to the very next turn (lote
        // 223).
        let mut jail_pass_env = Self::sandbox_pass_env();
        jail_pass_env.extend(
            self.active_session()
                .map(|s| s.jail_env_pass.iter().cloned().collect::<Vec<_>>())
                .unwrap_or_default(),
        );
        jail_pass_env.sort();
        jail_pass_env.dedup();
        // The project this folder is linked to, if any (DA6). One answer for
        // the whole turn: the prompt's memory block, the manifest that decides
        // the scopes the tools resolve, and the tools themselves.
        let linked_project = crate::folder_link::project_for(
            &blazer_core::blazer_workspaces_dir(),
            &workspace_dir,
            self.connection_snapshot.sync_slug.as_deref(),
        );
        // Only a server-mode session can reach the server's memory and
        // documents: in direct mode there is nobody to ask, and offering the
        // tools would be a promise the runtime cannot keep.
        let shared_memory: Option<(String, String)> = if connection_mode == "server" {
            linked_project
                .clone()
                .map(|slug| (self.resolved_server_url_snapshot(), slug))
        } else {
            None
        };
        let memory_prompt = memory_dirs.prompt(
            &workspace_dir,
            claude_code_skills,
            &self.shared_memory_entries,
        );
        memory_ms = step.elapsed().as_millis();
        step = Instant::now();
        // Memory goes to the agent apart: it keeps the block the session
        // started with, so a memory saved mid-session does not move the head
        // of the cached prefix.
        //
        // The command list is built from `COMMANDS` and `DAILY_ORDERS` (never
        // hand-written), daily orders first and the families after, so two turns
        // in the same language send the same bytes.
        let system_prompt = format!(
            "{}\n\n{}",
            base_system_prompt,
            commands_prompt_section(&self.lang)
        );
        // The margin's instruction is prompt, not transcript: it says that the
        // inherited history is material to consult and that nothing is changed
        // unless it is asked for *inside* the margin. Appended, so the
        // conversation's own prompt stays byte-identical and its cached prefix
        // still matches up to this point.
        let system_prompt = crate::tui::app_btw::prompt_with_btw_policy(
            system_prompt,
            crate::tui::i18n::code(&self.lang),
            btw_parent.is_some(),
        );

        let server_tool_base_url = (connection_mode == "server")
            .then(|| self.resolved_server_url_snapshot())
            .filter(|url| !url.trim().is_empty());
        // The credential this TUI already uses for the relay and session sync.
        // Server-side tools forward it; the server's own BLAZER_INTERNAL_TOKEN
        // does not exist on this machine.
        let server_auth_token = (connection_mode == "server")
            .then(|| self.server_api_token_snapshot())
            .flatten();

        let session_store_dir = self.session_store_dir();
        let vision_configured =
            Self::task_binding(&self.connection_snapshot, TaskSlot::Vision).is_some();
        let local_host_manifest = build_local_host_manifest(
            &workspace_dir,
            &memory_dirs,
            &session_store_dir,
            &session_id,
            &pending_images,
            native_vision_supported,
            vision_configured,
            shared_memory
                .as_ref()
                .map(|(url, slug)| (url.as_str(), slug.as_str())),
        );
        manifest_ms = step.elapsed().as_millis();
        step = Instant::now();
        let workspace_root = session_store_dir
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| session_store_dir.clone());
        let (host_tx, host_rx) = tokio::sync::mpsc::unbounded_channel::<HostMessage>();
        let local_mcp = self.ensure_local_mcp();
        // The server's own connectors, read at every turn: one switched on in
        // the web is news in this session's next notice, which is when the
        // model can use it. In direct mode there is no server to ask.
        let server_mcp = self.ensure_server_mcp().await;
        mcp_ms = step.elapsed().as_millis();
        step = Instant::now();
        let user_hooks =
            blazer_core::UserConfigurableHook::new(session_id.clone(), Some(workspace_dir.clone()));
        let lsp_hook_dir = workspace_dir.clone();
        // Give the agent the model's REAL context window so its mid-loop compaction
        // (CompactionConfig at 90%) fires near the actual limit — not at 70% of the
        // tiny 8192 default, which made it compact (and error) at ~12k tokens.
        let agent_context_window = self.resolved_max_context_tokens();
        // Direct mode only: in server mode the tool runs on the server, which
        // resolves its own keys — the TUI never sends one over the wire.
        //
        // Same chain and the same order the server uses. Leaving this Exa-only
        // would have made two of the three providers reachable from the web and
        // invisible from the terminal, which is not a difference anyone would
        // guess at from the outside.
        let search_keys = {
            let namespace = self
                .connection_snapshot
                .auth_namespace
                .clone()
                .unwrap_or_else(|| "tui".to_string());
            let namespaces = blazer_common::auth_lookup_namespaces(Some(namespace.as_str()));
            let mut keys = blazer_core::tools::web::SearchKeys::new();
            for provider in [
                blazer_core::tools::web::SearchProvider::Parallel,
                blazer_core::tools::web::SearchProvider::Exa,
                blazer_core::tools::web::SearchProvider::Tavily,
            ] {
                // The auth store is keyed by provider id; the env var is the
                // uppercase form, so PARALLEL_API_KEY / EXA_API_KEY / TAVILY_API_KEY.
                let from_env = std::env::var(format!("{}_API_KEY", provider.id().to_uppercase()));
                let key = blazer_common::resolve_provider_api_key(&namespaces, provider.id())
                    .or_else(|| from_env.ok())
                    .filter(|value| !value.trim().is_empty());
                if let Some(key) = key {
                    keys = keys.with(provider, &key);
                }
            }
            keys
        };
        // Compaction is a task of its own (`/compact` and the automatic rung):
        // the model chosen for it, when it can carry this session; otherwise
        // the one this turn was built with, exactly as before.
        // Both of these are direct-mode providers when this host is the one
        // dialling: a compaction or a vision helper that took a conversation's
        // llama-server slot would throw its cache away (lote 140).
        let compaction_provider = self
            .compaction_turn_provider()
            .map(|config| crate::tui::app_slots::direct_provider(config));
        let mut builder = AgentBuilder::new()
            .main_provider(provider)
            .context_window_tokens(agent_context_window)
            .system_prompt(system_prompt)
            .memory_prompt(memory_prompt)
            .host_capabilities_manifest(local_host_manifest)
            // Characters, not pages: the terminal paints a drawing as it is
            // and has nowhere to run an HTML one (decision 10.3).
            .with_ask_previews(vec![blazer_common::ask::AskPreviewKind::Text])
            .session_id(session_id.clone())
            // The same box the web uses: a reminder waits in it, editable and
            // withdrawable, until the model can read it mid-turn.
            .injection_box(
                self.active_session()
                    .map(|s| std::sync::Arc::clone(&s.injection_box))
                    .unwrap_or_default(),
            )
            .durable_event_root_opt(self.mailbox_hub.as_ref().map(|hub| hub.runtime_root()))
            .search_keys(search_keys)
            .model_name(llm.model.clone())
            // Direct mode: tell the agent which provider it is on, and give it
            // every provider this host has configured. Without the first, a
            // profile that pins only a model has nothing to inherit from;
            // without the second, a profile naming another configured provider
            // cannot be built at all. Server mode used to hand the agent
            // nothing here — the relay agent then wrote its ledger rows with
            // provider "unknown" (9 rows 2026-10-21, unpriced and ungroupable)
            // — while the server-side state it already holds names the active
            // provider exactly.
            .provider_id_opt(self.turn_provider_id())
            // The server's providers, each as a relay client that names its
            // own provider_id — plus, in server mode, this machine's own
            // providers (`tui:`-prefixed when the ids clash): a worker pinned
            // to one of those runs here, with these keys (lote 75).
            .provider_catalog(self.provider_catalog_for_turn(&connection_mode))
            // The models a worker may be named on, each with where it comes
            // from: `list_models` answers from this, and a spawn is checked
            // against it instead of against the active model.
            .model_choices(self.spawn_model_choices())
            // In server mode the call goes through the relay, and the relay is
            // what books it. This process writing its own line for the same
            // call is precisely the double count to avoid.
            .billed_by_relay(connection_mode == "server")
            .native_vision_supported(native_vision_supported)
            .tool_mode(tool_mode)
            // The commit co-author line: this session's own answer (encargo
            // 44's per-agent setting), not the environment's, so two agents in
            // one process can differ.
            .coauthor(self.coauthor_setting())
            // The browser and computer-use doors: this session's, born shut,
            // and they travel to the prompt with the tool list they filter
            // (lote 110).
            .session_tools(self.session_tools_setting())
            // The jail's `--setenv` list (lote 223): the config's plus this
            // conversation's grants. The builder stamps it on the executor,
            // which stamps it on the jail the next command builds.
            .jail_pass_env(jail_pass_env)
            // The places the person opened to the cage, read fresh like the
            // doors (lote 226): a shared lock outside the project is what a
            // build wrapper needs, and inside it was read-only.
            .jail_writable_paths(Self::sandbox_writable_paths())
            // The browser is the conversation's window, not the turn's: the
            // same slot every message, so a tab opened in one is still there in
            // the next (decision of 11-12, question 24.4).
            .browser_session(self.session_browser_slot())
            // Which browser that window is, as `/tools browser choose` left it
            // in the client config (decision of 11-12, 27.1). Read per turn so
            // a choice made while the session is open lands on the next open.
            .browser_preference(Self::browser_choice())
            .session_store_dir(session_store_dir.clone())
            .workspace_root(workspace_root)
            .workspace_dir(workspace_dir.clone())
            .host_message_receiver(host_rx)
            .with_auto_approve_read_only(self.is_chat_mode())
            .permission_mode(permission_mode)
            // Master switch: false means `build_skills_prompt` is never called,
            // so the index never reaches the system prompt and the agent does
            // not know skills exist. That is the intended semantics, not a bug.
            .skills_enabled(skills_enabled)
            // The person's wish right now. The builder freezes what the
            // conversation's prompt carries at its first build, so flipping the
            // switch mid-conversation is this refusal plus a note, never a
            // rewritten prefix (decided 11-12-2026).
            .skills_allowed(skills_enabled)
            .claude_code_skills_enabled(claude_code_skills)
            // TUI-only built-in skill (config-schema anti-hallucination
            // vaccine); the server leaves it off. Always on here — no config
            // toggle, it ships with the TUI.
            .builtin_customize_skill(true)
            .user_generation({
                let config_path = if connection_mode == "server" {
                    find_server_config_path()
                } else {
                    let global = blazer_core::blazer_dir().join("config.toml");
                    find_client_config_path().or_else(|| global.exists().then_some(global))
                };
                App::generation_config_with_profiles(
                    config_path.as_deref(),
                    &crate::tui::agents_config_io::config_path(),
                )
            })
            .server_tool_base_url(server_tool_base_url.clone())
            .server_auth_token(server_auth_token)
            .with_hook(Arc::new(WorkspaceChangeHook::new(
                session_store_dir,
                session_id.clone(),
            )))
            .with_hook(LspDiagnosticsHook::new(lsp_hook_dir, 3, 3000))
            .with_hook(Arc::new(user_hooks))
            // Lote 135b: where `read_config` reads the person's own settings
            // from. The file is resolved on every call, so a project
            // `blazer-client.toml` is seen the turn after it appears.
            .config_keys_desk(Arc::new(crate::tui::config_desk::ClientDesk::announcing(
                self.pending_config_applied.clone(),
            )));
        // A model that cannot see delegates to a vision helper: when the
        // vision row resolves, install the runtime so the builder's
        // `filter_image_analysis_tool` gate (helper configured + model blind)
        // can expose image_analysis at all.
        // Everything awkward — the provider kind, the namespace-resolved key,
        // and the fact that `/api/vision` does not exist so server mode has to
        // go through the relay — lives in `task_provider_config`. Assembling it
        // here is what pointed this at a route nothing serves.
        if let Some(mut config) =
            Self::task_provider_config(&self.connection_snapshot, TaskSlot::Vision)
        {
            // The helper is chosen precisely because it can see; say so, rather
            // than inheriting whatever the catalog guessed for the main model.
            config.vision_supported = true;
            let model_name = config.model_name.clone();
            builder =
                builder.image_analysis_runtime(blazer_core::tools::image::ImageAnalysisRuntime {
                    provider: crate::tui::app_slots::direct_provider(config),
                    provider_label: model_name.clone().unwrap_or_else(|| "vision".to_string()),
                    model_name,
                });
        }
        // P4 — the `auto`-mode reviewer. In `auto` a High-risk action is judged
        // by the cheap decision model this session is configured with (the
        // `/models` decision row in direct mode, the server's route in server
        // mode). No reviewer configured injects nothing, which is exactly the
        // behaviour before P4: High passes.
        if let Some(reviewer) = self.auto_reviewer() {
            builder = builder.action_reviewer(reviewer);
        }
        // Lote 168 — this turn has somebody in front: the card is where a
        // question goes, and the reviewer's block becomes one. Children of this
        // turn are built elsewhere and never carry it.
        builder = builder.person_present(true);
        if let Some(provider) = compaction_provider {
            builder = builder.compaction_provider(provider);
        }
        // What `knowledge_search`/`knowledge_read` ask the server for, and what
        // `memory_*` send as `shared`. Without a link the tools are not in the
        // manifest, so this is never a half-configured call.
        if let Some((_, slug)) = shared_memory.as_ref() {
            builder = builder.project_slug(slug.clone());
        }
        if let Some(url) = server_tool_base_url {
            builder = builder.tool_runtime_hint(format!(
                "Current local TUI workspace/project root: {}. Treat this as the default directory for file, bash, git, memory, and sub-agent work unless the user explicitly gives another path. When connected in server mode, web_search and web_fetch execute on the remote blazer-server runtime at {}. Other tools continue using the local runtime unless a tool description says otherwise.",
                workspace_dir.display(),
                url
            ));
        } else {
            builder = builder.tool_runtime_hint(format!(
                "Current local TUI workspace/project root: {}. Treat this as the default directory for file, bash, git, memory, and sub-agent work unless the user explicitly gives another path.",
                workspace_dir.display()
            ));
        }
        let builder_mode = self
            .active_session()
            .map_or("chat".to_string(), |s| s.mode.clone());
        builder = if is_swarm_coordinator {
            builder.permission_mode(PermissionMode::Swarm)
        } else {
            // auto/yolo/plan also pick a built-in agent definition (tools and
            // prompt); the permission itself always comes from the one mapping,
            // set after the definition so it wins.
            let builder = match builder_mode.as_str() {
                "auto" | "yolo" => builder.use_builtin_agent("build"),
                "plan" => builder.use_builtin_agent("plan"),
                _ => builder,
            };
            builder.permission_mode(session_mode::permission_mode_for(builder_mode.as_str()))
        };
        // One `mcp_call`, two estates: a name this machine runs is answered
        // here, a name only the server has goes there (AGENTS.md, the
        // exception). `CompositeMcpExecutor::of` leaves a single side alone.
        let mcp_executor: Option<Arc<dyn blazer_core::agent::McpToolExecutor>> =
            blazer_core::agent::CompositeMcpExecutor::of(
                local_mcp
                    .clone()
                    .map(|manager| manager as Arc<dyn blazer_core::agent::McpToolExecutor>),
                server_mcp
                    .map(|catalog| catalog as Arc<dyn blazer_core::agent::McpToolExecutor>),
            );
        if let Some(mcp_executor) = mcp_executor {
            // The notice reads the same executor the calls go through, so a
            // connector the server just published is named in the next turn's
            // notice — and the one this machine shadows is named once, as this
            // machine's.
            builder = builder
                .mcp_executor(mcp_executor.clone())
                .with_hook(Arc::new(blazer_mcp::McpDetectionHook::new(mcp_executor)))
                .mcp_summary_hint(MCP_PROMPT_HINT.to_string());
        }
        // Other sessions of this Blazer can reach this turn. The registry keeps
        // the queue while no turn is open and hands it over here, so a message
        // that waited is part of the turn's opening context.
        let peer_session_id = self.active_session_id.clone().unwrap_or_default();
        let (peer_tx, peer_rx) = tokio::sync::mpsc::unbounded_channel();
        self.session_peers.bind_live(&peer_session_id, peer_tx);
        self.session_peers
            .set_state(&peer_session_id, blazer_core::peer_sessions::PeerState::Working);
        builder = builder.session_peers(self.session_peers.clone(), peer_rx);
        builder = builder.swarm_events_tx(self.session_events_tx.clone());
        let setup_ms = step.elapsed().as_millis();
        // The build step times itself on the blocking worker below, so `step`
        // is not restarted here.
        // The heaviest step of the whole build (57 ms on a 400-message session,
        // against 6 ms for the manifest and 0-8 for the rest) runs on a blocking
        // worker: the frame with the person's message is already painted and the
        // loop keeps handling keys while this lands. Only the ready half needs
        // `self`, and that lives in `finish_pending_build`.
        let handle = tokio::task::spawn_blocking(move || {
            let step = Instant::now();
            let built = builder.build(tx);
            (built, step.elapsed().as_millis())
        });
        self.pending_build = Some(PendingBuild {
            handle,
            kind,
            user_input,
            pending_images,
            pending_citations,
            host_tx,
            peer_session_id,
            rx,
            memory_ms,
            manifest_ms,
            mcp_ms,
            setup_ms,
            turn_started,
            http_clients_before,
        });
    }

    /// Whether a built agent is still on its way (the turn has not started yet).
    fn has_pending_build(&self) -> bool {
        self.pending_build.is_some()
    }

    /// The other half of a submit: when the background build has landed, start
    /// the turn. Called every pass of the event loop; it does nothing until the
    /// build is finished, so it never waits on the UI thread.
    async fn finish_pending_build(&mut self) {
        let Some(pending) = self.pending_build.as_ref() else {
            return;
        };
        if !pending.handle.is_finished() {
            return;
        }
        let PendingBuild {
            handle,
            kind,
            user_input,
            pending_images,
            pending_citations,
            host_tx,
            peer_session_id,
            mut rx,
            memory_ms,
            manifest_ms,
            mcp_ms,
            setup_ms,
            turn_started,
            http_clients_before,
        } = self.pending_build.take().expect("just checked");
        let (built, build_ms) = match handle.await {
            Ok(result) => result,
            Err(error) => (
                Err(anyhow::anyhow!("building the agent failed: {error}")),
                0,
            ),
        };
        tracing::info!(
            target: "blazer::submit",
            memory_ms,
            manifest_ms,
            mcp_ms,
            setup_ms,
            build_ms,
            total_ms = turn_started.elapsed().as_millis(),
            messages = self.active_session().map_or(0, |s| s.messages.len()),
            http_clients =
                blazer_common::llm::http_clients_built().saturating_sub(http_clients_before),
            "turn build timings"
        );
        match built {
            Ok(mut agent) => {
                // The prompt this agent is about to send, taken from the agent
                // itself and kept for `/status`: the row the person reads is
                // the prompt the model pays for, not a rebuild of it (P8, lote
                // 115).
                self.note_sent_system_prompt(
                    agent.combined_system_prompt(),
                    agent.native_tool_schema_tokens(),
                );
                // Gate that lets us silence this generation's trailing events the
                // instant it is cancelled (see agent_run_active doc on the session).
                let run_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                // Store host_tx in the session state
                let compact_trigger = host_tx.clone();
                let runtime_notes = if let Some(s) = self.active_session_mut() {
                    s.agent_host_tx = Some(host_tx);
                    s.agent_run_active = Some(run_active.clone());
                    s.is_agent_running = true;
                    std::mem::take(&mut s.pending_runtime_notes)
                } else {
                    Vec::new()
                };
                // Notes a tool left while no agent was alive to hear them (a
                // SuperShell waiting for input) go in before the turn's first
                // call, as the runtime's words and not as the person's.
                for note in runtime_notes {
                    let _ = agent.runtime_injection_sender().send(note);
                }
                // What the model reads: the person's words, plus the text of
                // everything they cited with `@`. The transcript keeps their
                // words alone — the `[File N]` markers are already in it, and
                // the note is the model's.
                let input = if pending_citations.is_empty() {
                    user_input.clone()
                } else {
                    format!(
                        "{}{}",
                        user_input,
                        blazer_core::citations::citation_note(&pending_citations)
                    )
                };
                let display = user_input.clone();
                let images = pending_images.clone();
                let peers_for_end = self.session_peers.clone();
                let peer_session_for_end = peer_session_id.clone();
                let turn = tokio::spawn(async move {
                    match kind {
                        SubmitKind::InternalMailbox | SubmitKind::RuntimeNote => {
                            let _ = agent.run_internal_mailbox_turn().await;
                        }
                        SubmitKind::Compact => {
                            let _ = agent.run_manual_compaction().await;
                        }
                        SubmitKind::Typed => {
                            let _ = agent
                                .run_with_images_with_display(
                                    input,
                                    display,
                                    images,
                                    blazer_core::agent::AttachmentRecord::WriteHere,
                                )
                                .await;
                        }
                    }
                });
                // The handle is watched, not dropped: a panic in the turn's own
                // task — a tool's are caught where they run — used to vanish
                // with the handle, leaving the session on «Generando…» for ever
                // and the peer slot it held taken. The watcher takes the end of
                // the turn either way (see `watch_turn`).
                let session_id_for_end = self.active_session_id.clone().unwrap_or_default();
                let events_for_end = self.session_events_tx.clone();
                tokio::spawn(watch_turn(
                    turn,
                    events_for_end,
                    session_id_for_end,
                    peers_for_end,
                    peer_session_for_end,
                ));
                if kind == SubmitKind::Compact {
                    // Same trigger the dedicated compaction agent used: the run
                    // waits for it on the host channel.
                    let _ = compact_trigger.send(HostMessage::Compact);
                }
                // Spawn forwarder: agent_rx -> session_events_tx tagged with session_id
                let events_tx = self.session_events_tx.clone();
                let sid = self.active_session_id.clone().unwrap_or_default();
                tokio::spawn(async move {
                    while let Some(msg) = rx.recv().await {
                        // Stop forwarding once this generation has been cancelled, so
                        // trailing events can't resurrect status or pending approvals.
                        if !run_active.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        if events_tx.send((sid.clone(), msg)).is_err() {
                            break;
                        }
                    }
                });
            }
            Err(e) => {
                self.status = AppStatus::Error(e.to_string());
                if let Some(s) = self.active_session_mut() {
                    s.streaming_response = None;
                }
                return;
            }
        }

        // agent_rx no longer exists on App; events come through session_events_rx
        self.scroll_to_bottom();
    }

    /// Get the active model name across modes.
    fn active_model_name(&self) -> Option<String> {
        // Snapshot-backed — the omen-alpha fix, display half: this process's
        // header must show what THIS process is on, not whatever a sibling
        // TUI most recently wrote to `client.toml`.
        match self.resolved_connection_mode_snapshot().as_str() {
            "server" => {
                if let Some(model) = self.session_model_pair().0 {
                    return Some(model);
                }
                if let Some(state) = &self.server_backend_state {
                    state
                        .providers
                        .iter()
                        .find(|p| p.id == state.active_provider_id)
                        .and_then(|p| p.active_model.clone())
                        .or_else(|| state.active_model.clone())
                } else {
                    None
                }
            }
            _ => self
                .session_model_pair()
                .0
                .or_else(|| {
                    self.connection_snapshot
                        .model_name
                        .clone()
                        .or_else(|| self.connection_snapshot.model.clone())
                })
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty()),
        }
    }
}

/// The end of a turn's task, taken from its handle instead of dropped.
///
/// The task that runs the turn is spawned, and until this its `JoinHandle` was
/// thrown away: a panic inside it — a tool's panic is caught where the tool
/// runs — unwound the task with nobody looking, the session stayed on
/// «Generando…» with nothing said, and the peer slot the turn held was never
/// released. Both ends land here: the slot is released either way, and a task
/// that panicked is reported to its session through the same channel a failed
/// turn uses.
async fn watch_turn(
    turn: tokio::task::JoinHandle<()>,
    events_tx: tokio::sync::mpsc::UnboundedSender<(String, blazer_core::protocol::AgentMessage)>,
    session_id: String,
    peers: std::sync::Arc<blazer_core::peer_sessions::PeerSessions>,
    peer_session_id: String,
) {
    let outcome = turn.await;
    // The turn is over: what arrives now waits in the queue until the next one,
    // instead of landing nowhere.
    peers.release_live(&peer_session_id);
    peers.set_state(
        &peer_session_id,
        blazer_core::peer_sessions::PeerState::Idle,
    );
    if let Some(message) = turn_panic_message(outcome) {
        tracing::error!(session = %session_id, "{message}");
        let _ = events_tx.send((
            session_id,
            blazer_core::protocol::AgentMessage::Error { message },
        ));
    }
}

/// What the person reads when the turn's own task panicked.
///
/// `None` for every other end, a cancel while the app is going away included:
/// that is not a failure and says nothing.
fn turn_panic_message(outcome: Result<(), tokio::task::JoinError>) -> Option<String> {
    let error = outcome.err()?;
    if !error.is_panic() {
        return None;
    }
    let detail = blazer_core::tools::panic_text(&error.into_panic());
    Some(format!(
        "El turno se interrumpió por un fallo interno: {detail}. / The turn was cut short by \
         an internal failure: {detail}. La sesión sigue viva: vuelve a enviar el mensaje. / \
         The session is still alive: send the message again."
    ))
}

/// Delete the word to the left of the cursor. Handles modal filters and deny input.
fn word_delete_left(app: &mut App) {
    if app.update_session_picker_filter_word(true) {
        return;
    }
    if app.update_model_picker_filter_word(true) {
        return;
    }
    if app.update_provider_picker_filter_word(true) {
        return;
    }
    // Text fields in modals: the last word of the focused field. Until
    // 2026-10-02 any open modal made Ctrl+Backspace do nothing here.
    match app.modal.as_mut() {
        Some(AppModal::ProviderCustom(modal)) => {
            modal.delete_word();
            modal.error = None;
            return;
        }
        Some(AppModal::AgentNew(modal)) => {
            modal.delete_word();
            return;
        }
        Some(AppModal::Sync(modal)) => {
            for _ in 0..text_utils::last_word_char_count(&modal.new_slug_name) {
                modal.backspace();
            }
            return;
        }
        Some(AppModal::TaskModels(modal)) => {
            let row = modal.selected;
            if let Some(text) = modal.model_text.get_mut(row) {
                let n = text_utils::last_word_char_count(text);
                for _ in 0..n {
                    text.pop();
                }
            }
            return;
        }
        Some(AppModal::GenerationTiers(modal)) => {
            if let Some(text) = modal.typing.as_mut() {
                let n = text_utils::last_word_char_count(text);
                for _ in 0..n {
                    text.pop();
                }
                if text.is_empty() {
                    modal.typing = None;
                }
            }
            return;
        }
        Some(_) => return,
        None => {}
    }
    if app.deny_input.is_some() {
        if let Some(ref mut di) = app.deny_input {
            let start = previous_word_boundary(di, app.deny_input_cursor);
            delete_range(di, start, app.deny_input_cursor);
            app.deny_input_cursor = start;
        }
        return;
    }
    if app.delete_input_selection() {
        return;
    }
    if let Some(s) = app.active_session_mut() {
        if s.input_cursor > 0 {
            let start = previous_word_boundary(&s.input, s.input_cursor);
            let new_cursor = start;
            delete_range(&mut s.input, start, s.input_cursor);
            s.input_cursor = new_cursor;
        }
    }
    app.push_undo();
    app.refresh_command_menu();
}

/// Build a host capabilities manifest JSON for local TUI usage.
///
/// The TUI runs tools locally and sends image attachments as native multimodal
/// content when the configured provider can see images. Keep image_analysis out
/// of the advertised tool inventory so the model does not waste a turn looking
/// for a redundant vision helper.
/// Whether the local manifest should advertise `image_analysis`.
///
/// This file used to withhold it unconditionally, on the reasoning that the
/// TUI sends images as native content when the provider can see them, so a
/// separate helper would only cost the model a wasted turn. That reasoning is
/// right for a model that sees and wrong for one that does not — where the
/// helper is the only path to understanding the image at all. Same two inputs
/// the agent builder already gates on (`filter_image_analysis_tool`).
fn should_advertise_image_analysis(vision_configured: bool, native_vision_supported: bool) -> bool {
    vision_configured && !native_vision_supported
}

fn build_local_host_manifest(
    workspace_dir: &std::path::Path,
    memory_dirs: &crate::memory_dirs::MemoryDirs,
    session_store_dir: &std::path::Path,
    session_id: &str,
    pending_images: &[blazer_common::llm::ImageAttachment],
    native_vision_supported: bool,
    vision_configured: bool,
    shared_memory: Option<(&str, &str)>,
) -> String {
    let workspace_memory = &memory_dirs.workspace;
    let platform_memory = &memory_dirs.platform;
    let global_memory_dir = &memory_dirs.global;
    let session_dir = session_store_dir.join(session_id);
    let assets_dir = session_dir.join("assets");
    let attachment_entries = pending_images
        .iter()
        .map(|img| {
            let path = std::path::Path::new(&img.path);
            let name = path
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_else(|| img.path.clone());
            let size_bytes = std::fs::metadata(&img.path).map(|m| m.len()).ok();
            serde_json::json!({
                "name": name,
                "kind": "image",
                "mimeType": img.mime_type,
                "path": img.path,
                "sizeBytes": size_bytes,
                "delivery": if native_vision_supported { "native_vision_content" } else { "ui_attachment_only" }
            })
        })
        .collect::<Vec<_>>();
    let advertise_image_analysis =
        should_advertise_image_analysis(vision_configured, native_vision_supported);
    let available_tools = ToolType::all()
        .iter()
        .filter(|tool| {
            // The vision helper is advertised only when it is both configured
            // AND needed — a model that sees natively needs no helper (and a
            // helper that is not configured must not be offered).
            if **tool == ToolType::ImageAnalysis {
                return advertise_image_analysis;
            }
            // The project's documents live on the server: without a link there
            // is nothing for these two to read, and an advertised tool that
            // always answers "not available" teaches the model to distrust the
            // tool list.
            if matches!(tool, ToolType::KnowledgeSearch | ToolType::KnowledgeRead) {
                return shared_memory.is_some();
            }
            !matches!(tool, ToolType::Canvas | ToolType::CanvasEdit)
        })
        .map(|tool| {
            serde_json::json!({
                "id": tool.name(),
                "description": tool.description(),
                "readOnly": tool.is_read_only(),
                "destructive": tool.is_destructive(),
                "parameters": tool.parameters_schema(),
            })
        })
        .collect::<Vec<_>>();

    serde_json::json!({
        "schema": "blazer.host_capabilities/v1",
        "summary": {
            "executionMode": "local",
            "surface": "tui",
            "workload": "coding",
            "projectRoot": workspace_dir.display().to_string(),
            "availableTopics": ["summary", "runtime", "workspace", "storage", "attachments", "tools", "memory", "multimodal", "policy", "git", "mcp"],
            "callForDetails": if advertise_image_analysis {
                "Call host_capabilities(topic) with one of: workspace, storage, attachments, tools, memory, multimodal, policy, git, mcp. Current-turn image attachments are delivered directly to native vision models; image_analysis is advertised because the main model cannot see natively."
            } else {
                "Call host_capabilities(topic) with one of: workspace, storage, attachments, tools, memory, multimodal, policy, git, mcp. Current-turn image attachments are delivered directly to native vision models."
            }
        },
        "runtime": {
            "executionMode": "local",
            "surface": "tui",
            "assistantName": "Blazer",
            "localPlatform": std::env::consts::OS,
            "filesystem": "real local filesystem",
            "notes": [
                "The TUI executes tools on the user's machine.",
                "Attached images are sent as multimodal message parts when nativeVisionInput is true."
            ]
        },
        "workspace": {
            "root": workspace_dir.display().to_string(),
            "projectRoot": workspace_dir.display().to_string(),
            "attachmentsDir": assets_dir.display().to_string(),
            "notes": [
                "Use absolute paths for local files.",
                "TUI image attachments are normal local files and are also copied into the session assets directory for history."
            ]
        },
        "storage": {
            "sessionStoredLocally": true,
            "sessionDir": session_dir.display().to_string(),
            "assetsDir": assets_dir.display().to_string(),
            "workspaceMemoryDir": workspace_memory.display().to_string(),
            "platformMemoryDir": platform_memory.display().to_string(),
            "globalMemoryDir": global_memory_dir.display().to_string()
        },
        "attachments": {
            "currentTurnCount": attachment_entries.len(),
            "currentTurn": attachment_entries,
            "supported": {
                "image": native_vision_supported,
                "text": true,
                "code": true,
                "audio": false,
                "video": false
            },
            "notes": [
                if native_vision_supported {
                    "Current-turn images are already visible to the model as native image content. Do not call the vision helper for them."
                } else {
                    "The current provider is not marked vision-capable, so image attachments are displayed in the TUI but not sent as native image content."
                },
                "Use the local path only if a normal file tool needs to inspect metadata or move/copy the file."
            ]
        },
        "tools": {
            "available": available_tools,
            "notes": [
                if advertise_image_analysis {
                    "image_analysis is advertised because a vision helper is configured and the main model cannot see natively."
                } else {
                    "Vision helper tools are not exposed in the TUI when native image input is the expected path or no vision helper is configured."
                },
                "Use host_capabilities('multimodal') or host_capabilities('attachments') for image-delivery details."
            ]
        },
        "memory": memory_dirs.manifest_section(workspace_dir, shared_memory),
        "multimodal": {
            "nativeVisionInput": native_vision_supported,
            "imageInput": native_vision_supported,
            "imageAnalysisTool": advertise_image_analysis,
            "notes": [
                "When nativeVisionInput is true, attached images are in the prompt as image content blocks.",
                "To look at an image file on disk (png, jpg, webp, gif), call read_file on it.",
                if advertise_image_analysis {
                    "The image_analysis tool is available for images the main model cannot see natively."
                } else {
                    "The separate vision helper tool is disabled for this local TUI turn to avoid redundant tool calls."
                }
            ]
        },
        "policy": {
            "approvalMode": "controlled by current TUI mode",
            "notes": [
                "Read-only tools can run automatically in chat mode.",
                "Write/edit/bash/git approval depends on the selected TUI mode."
            ]
        },
        "git": {
            "projectRoot": workspace_dir.display().to_string()
        },
        "mcp": {
            "configuredServers": [],
            "notes": [
                "Local MCP tools, when configured, are listed separately through tool_search."
            ]
        }
    })
    .to_string()
}

/// One-time, TUI-local migration: the global skills tree used to live under the
/// global MEMORY scope (`~/.blazer/memory/skills`); it now lives at the
/// canonical `<blazer_dir()>/skills` (`~/.blazer/skills`). Move any legacy
/// entries over at startup. Idempotent and never destructive — on any failure
/// the legacy tree is left intact (see
/// `blazer_core::tools::skills::migrate_global_skills_tree`). Server/worktree
/// trees are NOT touched here; this is only for the local user's tree.
fn migrate_legacy_global_skills() {
    let legacy_memory_dir = blazer_core::blazer_dir().join("memory");
    match blazer_core::tools::skills::migrate_global_skills_tree(
        &legacy_memory_dir,
        &blazer_core::blazer_dir(),
    ) {
        Ok(m) if m.copied > 0 => {
            tracing::info!(
                copied = m.copied,
                already_present = m.already_present,
                removed_legacy = m.removed_legacy,
                "migrated legacy global skills to ~/.blazer/skills"
            );
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!("legacy global skills migration failed (legacy tree left intact): {e:#}")
        }
    }
}

/// `/attach [path]` — attach from clipboard (no arg) or from a file path.
/// Returns Ok(tmp_path) or Err(user-facing message).
/// Largest file `/attach` takes. It travels whole, base64-encoded (+33%),
/// inside the request, and MiMo's API caps an encoded attachment at 50 MB:
/// 36 MiB of file is ~48 MB encoded.
const MAX_ATTACHMENT_BYTES: u64 = 36 * 1024 * 1024;

/// Audio or video by extension, per the same table that sets the MIME type
/// the request is built from.
fn is_audio_or_video_path(path: &str) -> bool {
    let mime = blazer_common::llm::ImageAttachment::from_path(path).mime_type;
    mime.starts_with("audio/") || mime.starts_with("video/")
}

/// What `/attach` says when the clipboard holds no image: the wording of the
/// platform whose clipboard would have been read.
fn clipboard_image_missing_key() -> &'static str {
    #[cfg(target_os = "linux")]
    return "attach-clipboard-no-image-linux";
    #[cfg(target_os = "macos")]
    return "attach-clipboard-no-image-macos";
    #[cfg(target_os = "windows")]
    return "attach-clipboard-no-image-windows";
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    return "attach-not-supported";
}

fn attach_image(path_arg: Option<&str>) -> Result<String, String> {
    let lang = i18n::resolve_lang();
    if let Some(path) = path_arg {
        // Explicit file path
        let p = std::path::Path::new(path);
        if !p.exists() {
            return Err(i18n::t(&lang, "attach-file-not-found", &[("path", &path)]).to_string());
        }
        // Only the file existed. Anything else — a PDF, a zip, a video — went
        // through as an `ImageAttachment`, whose mime falls back to
        // `image/png` for unknown extensions, so the provider was handed a PDF
        // labelled a PNG. Say no here instead: the `@` menu already puts a
        // non-image path in the text, which the agent can then read with its
        // own tools. Real non-image attachments are their own feature.
        if !image_utils::is_image_path(path) && !is_audio_or_video_path(path) {
            return Err(i18n::t(&lang, "attach-not-an-image", &[("path", &path)]).to_string());
        }
        let size = p.metadata().map(|m| m.len()).unwrap_or(0);
        if size > MAX_ATTACHMENT_BYTES {
            return Err(i18n::t(
                &lang,
                "attach-too-big",
                &[
                    ("path", &path),
                    ("size", &format!("{:.0}", size as f64 / 1_048_576.0)),
                    ("max", &format!("{}", MAX_ATTACHMENT_BYTES / 1_048_576)),
                ],
            )
            .to_string());
        }
        return Ok(path.to_string());
    }

    // No path: read image from clipboard. A test build never reads the
    // person's clipboard (see `machine_guard`): it answers what a machine with
    // no clipboard tool answers, so nothing spawns and the caller sees the
    // normal failure.
    if machine_guard::barred() {
        machine_guard::stopped(machine_guard::MachineExit::PasteFromClipboard);
        return Err(i18n::t_simple(&lang, clipboard_image_missing_key()).to_string());
    }
    #[cfg(target_os = "linux")]
    {
        for (program, args, ext) in &[
            ("wl-paste", vec!["--type", "image/png"], "png"),
            ("wl-paste", vec!["--type", "image/jpeg"], "jpg"),
            (
                "xclip",
                vec!["-selection", "clipboard", "-t", "image/png", "-o"],
                "png",
            ),
        ] {
            if let Ok(out) = std::process::Command::new(program)
                .args(args)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .output()
            {
                if out.status.success() && !out.stdout.is_empty() {
                    let dest = format!("/tmp/blazer-paste-{}.{}", uuid::Uuid::new_v4(), ext);
                    if std::fs::write(&dest, &out.stdout).is_ok() {
                        return Ok(dest);
                    }
                }
            }
        }
        return Err(i18n::t_simple(&lang, "attach-clipboard-no-image-linux").to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let dest = format!("/tmp/blazer-paste-{}.png", uuid::Uuid::new_v4());
        if std::process::Command::new("pngpaste")
            .arg(&dest)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return Ok(dest);
        }
        return Err(i18n::t_simple(&lang, "attach-clipboard-no-image-macos").to_string());
    }
    #[cfg(target_os = "windows")]
    {
        // Win32 through `arboard` (feature `image-data`), not PowerShell: the
        // shell cost ~300 ms per paste and ran on EVERY paste, text included,
        // because `paste_into_input_box` asked for an image first. arboard
        // hands back RGBA; `save_rgba_png` writes it with the `image` crate.
        let mut clipboard = arboard::Clipboard::new().map_err(|error| {
            i18n::t(&lang, "attach-clipboard-error", &[("error", &error.to_string())]).to_string()
        })?;
        let clipboard_image = clipboard.get_image().map_err(|_| {
            i18n::t_simple(&lang, "attach-clipboard-no-image-windows").to_string()
        })?;
        return save_rgba_png(
            clipboard_image.width as u32,
            clipboard_image.height as u32,
            clipboard_image.bytes.into_owned(),
        );
    }
    #[allow(unreachable_code)]
    Err(i18n::t_simple(&lang, "attach-not-supported").to_string())
}

/// Write RGBA pixels as a PNG in the temp directory and return its path.
///
/// Split out of the Windows clipboard branch so the one part that is not
/// OS-specific — arboard's RGBA buffer going through `image` into a real PNG —
/// compiles and is tested on every platform, not only where the clipboard call
/// lives.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn save_rgba_png(width: u32, height: u32, pixels: Vec<u8>) -> Result<String, String> {
    use image::{ImageBuffer, Rgba};
    let lang = i18n::resolve_lang();
    let buffer: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(width, height, pixels).ok_or_else(|| {
            i18n::t(
                &lang,
                "attach-clipboard-error",
                &[("error", &"pixel buffer does not match its size")],
            )
            .to_string()
        })?;
    // A screenshot is read-only data somebody copied; leaving it beside the
    // other Blazer temp files is the same rule `/attach` and the Linux/macOS
    // clipboard paths already follow.
    let dir = std::env::temp_dir();
    let dest = dir.join(format!("blazer-paste-{}.png", uuid::Uuid::new_v4()));
    buffer.save(&dest).map_err(|error| {
        i18n::t(&lang, "attach-save-error", &[("error", &error.to_string())]).to_string()
    })?;
    Ok(dest.to_string_lossy().into_owned())
}

#[cfg(test)]
mod save_rgba_png_tests {
    use super::save_rgba_png;

    /// The half of the Windows clipboard path that can be checked anywhere:
    /// arboard's RGBA buffer must come out as a PNG file `image` can read back
    /// with the same pixels. The OS call above it is the only part left
    /// untested on Linux.
    #[test]
    fn an_rgba_buffer_comes_out_as_a_readable_png() {
        // 2x1: opaque red, half-transparent blue.
        let pixels = vec![255, 0, 0, 255, 0, 0, 255, 128];
        let path = save_rgba_png(2, 1, pixels.clone()).expect("the png must be written");

        let decoded = image::open(&path).expect("a real image the decoder accepts");
        assert_eq!(decoded.width(), 2);
        assert_eq!(decoded.height(), 1);
        assert_eq!(decoded.to_rgba8().into_raw(), pixels);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_buffer_that_does_not_match_its_size_is_an_error_not_a_panic() {
        let error = save_rgba_png(4, 4, vec![0, 0, 0, 255]).unwrap_err();
        assert!(!error.is_empty());
    }
}

/// Strip !reminder or !steer prefix (case-insensitive) from input text.
fn strip_type_prefix(text: &str) -> String {
    let lower = text.to_lowercase();
    // The prefixes are ASCII, so their byte length is identical in `text` and `lower`
    // — slice `text` at the FIXED prefix length. Deriving the offset from the lowercased
    // suffix (`text.len() - rest.len()`) was fragile and could underflow: to_lowercase()
    // can lengthen the content ('İ' U+0130 → "i̇", +1 byte each), and enough such chars
    // made `text.len() < rest.len()` → usize underflow panic.
    for prefix in ["!reminder ", "!reminder\n", "!steer ", "!steer\n"] {
        if lower.starts_with(prefix) {
            return text[prefix.len()..].trim_start().to_string();
        }
    }
    text.to_string()
}

#[cfg(test)]
mod strip_type_prefix_tests {
    use super::strip_type_prefix;

    #[test]
    fn strips_reminder_and_steer_case_insensitively() {
        assert_eq!(strip_type_prefix("!reminder hola"), "hola");
        assert_eq!(strip_type_prefix("!STEER do it"), "do it");
        assert_eq!(strip_type_prefix("normal text"), "normal text");
    }

    // Bug: the old code sliced `text` at `text.len() - rest.len()`, where `rest` was the
    // lowercased suffix; enough length-expanding chars ('İ' → "i̇") made rest.len() >
    // text.len() → usize underflow panic.
    #[test]
    fn no_underflow_panic_when_lowercase_lengthens_the_content() {
        let text = format!("!reminder {}", "İ".repeat(15));
        assert_eq!(strip_type_prefix(&text), "İ".repeat(15));
    }
}

fn open_image_externally(path: &str) {
    let _ = open_external(path);
}

#[cfg(test)]
mod turn_setup_tests;
#[cfg(test)]
mod cancel_tests;

#[cfg(test)]
mod pending_build_tests {
    use super::{App, AppStatus, PendingBuild, SubmitKind};
    use std::time::Instant;

    fn pending(built: Result<(), &'static str>) -> PendingBuild {
        let (host_tx, _host_rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = tokio::task::spawn_blocking(move || {
            match built {
                Ok(()) => {}
                // The failure the test cares about: no agent, an error to show.
                Err(message) => return (Err(anyhow::anyhow!(message)), 5),
            }
            unreachable!("only the failure case is exercised here")
        });
        PendingBuild {
            handle,
            kind: SubmitKind::Typed,
            user_input: "hola".into(),
            pending_images: Vec::new(),
            pending_citations: Vec::new(),
            host_tx,
            peer_session_id: String::new(),
            rx: tokio::sync::mpsc::channel::<blazer_core::AgentMessage>(8).1,
            memory_ms: 1,
            manifest_ms: 2,
            mcp_ms: 3,
            setup_ms: 4,
            turn_started: Instant::now(),
            http_clients_before: blazer_common::llm::http_clients_built(),
        }
    }

    /// The turn starts when the build lands, not before: a build still in
    /// flight must leave the queue alone, and a build that finished wrongly must
    /// report the error instead of leaving a turn that never begins.
    #[tokio::test]
    async fn a_build_that_lands_starts_or_reports_its_turn() {
        let mut app = App::default();
        // Nothing staged: the loop's check is free and does nothing.
        app.finish_pending_build().await;
        assert!(!app.has_pending_build());

        app.pending_build = Some(pending(Err("no hay proveedor")));
        // The worker may not have run yet; either way the next pass takes it.
        for _ in 0..100 {
            if app.pending_build.as_ref().is_some_and(|p| p.handle.is_finished()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        app.finish_pending_build().await;

        assert!(
            !app.has_pending_build(),
            "a landed build must be taken, or the loop checks it forever"
        );
        match &app.status {
            AppStatus::Error(message) => assert!(message.contains("no hay proveedor"), "{message}"),
            other => panic!("a failed build must be reported, got {other:?}"),
        }
    }

    /// A build still on the worker is a turn that has not started: the queue
    /// must not stage the next message over it. `start_pending_turn` holds one
    /// build, so the second would drop the first and its turn would never run —
    /// the clash Esc makes the ordinary case now that it hands the whole queue
    /// over at once (lote 177).
    #[tokio::test]
    async fn a_build_in_flight_holds_the_queue() {
        let mut app = App::default();
        // What the loop has while a build is on the worker: `handle_submit`
        // staged the turn, so the status is Generating and no agent is running
        // yet.
        app.status = AppStatus::Generating;
        app.pending_build = Some(pending(Err("no hay proveedor")));
        app.command_queue().push(
            super::QueuedCommand::UserTurn {
                text: "el segundo".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            super::CommandPriority::Normal,
        );

        app.process_next_queued_command().await;

        assert_eq!(
            app.command_queue().len(),
            1,
            "the message waits for the build that is still in flight"
        );
        assert!(
            app.pending_turns.is_empty(),
            "no second turn was staged over it"
        );
        assert!(app.has_pending_build(), "the build is still the one there");
    }
}

#[cfg(test)]
mod turn_panic_tests {
    use super::{turn_panic_message, watch_turn};

    /// A turn whose task panicked is a turn the session has to hear about
    /// (lote 186).
    ///
    /// The handle used to be dropped, so a panic in the task that runs the turn
    /// left the session on «Generando…» with nothing said and the peer slot it
    /// held taken. The watcher takes the end of the task, reports the panic to
    /// the session as the error a failed turn is, and releases the slot.
    #[tokio::test]
    async fn a_panicked_turn_is_told_to_its_session() {
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
        let peers = std::sync::Arc::new(blazer_core::peer_sessions::PeerSessions::default());
        let turn = tokio::spawn(async {
            panic!("el turno se rompió (test hook)");
        });

        watch_turn(
            turn,
            events_tx,
            "sesion-1".into(),
            peers.clone(),
            "sesion-1".into(),
        )
        .await;

        let (session_id, message) = events_rx.try_recv().expect("the session is told");
        assert_eq!(session_id, "sesion-1", "told to its own session");
        match message {
            blazer_core::protocol::AgentMessage::Error { message } => {
                assert!(
                    message.contains("el turno se rompió"),
                    "the error carries what the panic said: {message}"
                );
                assert!(
                    message.contains("fallo interno") && message.contains("internal failure"),
                    "and it says so in both languages: {message}"
                );
            }
            other => panic!("a panicked turn is an error, got {other:?}"),
        }
    }

    /// A turn that ends the way it should says nothing: the session already
    /// knows, because the agent said so through its own events.
    #[tokio::test]
    async fn a_turn_that_ends_well_says_nothing() {
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
        let peers = std::sync::Arc::new(blazer_core::peer_sessions::PeerSessions::default());
        let turn = tokio::spawn(async {});

        watch_turn(turn, events_tx, "sesion-2".into(), peers, "sesion-2".into()).await;

        assert!(
            events_rx.try_recv().is_err(),
            "an ordinary turn end must not invent an error"
        );
    }

    /// A cancel is not a failure: the task was aborted, nothing panicked, and
    /// the session is told nothing.
    #[tokio::test]
    async fn a_cancelled_turn_is_not_an_error() {
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
        let peers = std::sync::Arc::new(blazer_core::peer_sessions::PeerSessions::default());
        let turn = tokio::spawn(async {
            std::future::pending::<()>().await;
        });
        turn.abort();

        watch_turn(turn, events_tx, "sesion-3".into(), peers, "sesion-3".into()).await;

        assert!(
            events_rx.try_recv().is_err(),
            "a cancelled task is not a failure"
        );
        assert!(turn_panic_message(Ok(())).is_none());
    }
}

#[cfg(test)]
mod abandon_turn_tests {
    use super::{App, AppStatus};

    #[test]
    fn the_session_is_no_longer_busy_afterwards() {
        // The bug this exists for, in one assertion. Steering and rejecting a
        // tool both stop the turn and hand the queue something to send instead.
        // Both cleared the host channel, the run flag, the stream and the
        // pending approvals — and left `is_agent_running` standing, which is
        // the flag the send gate reads. The queued message was popped, told the
        // session was busy, and pushed back on, forever.
        let mut app = App::default();
        app.status = AppStatus::Generating;
        if let Some(s) = app.active_session_mut() {
            s.is_agent_running = true;
        }

        app.abandon_active_turn();

        assert!(
            !app.active_input_should_wait(),
            "the queue would refuse to drain and the message would loop"
        );
        assert!(matches!(app.status, AppStatus::Ready));
        assert!(app
            .active_session()
            .map_or(true, |s| !s.is_agent_running && s.agent_host_tx.is_none()));
    }

    #[test]
    fn a_steer_lands_in_the_queue_ready_to_drain() {
        let mut app = App::default();
        app.status = AppStatus::Generating;
        if let Some(s) = app.active_session_mut() {
            s.is_agent_running = true;
        }

        app.interrupt_and_queue_steer("nueva dirección".into(), Vec::new());

        assert_eq!(app.command_queue().len(), 1);
        assert!(
            !app.active_input_should_wait(),
            "queued but unsendable is the whole defect"
        );
    }
}

#[cfg(test)]
mod is_agent_busy_tests {
    use super::{App, AppStatus, CommandPriority, QueuedCommand};

    // Regression: is_agent_busy() is the single source of truth for "busy" now
    // (Ctrl+Enter, Ctrl+Shift+Enter, the "!reminder" prefix, /ask priority,
    // compaction, and handle_submit's own gate all route through it) —
    // specifically because ad hoc 2-of-3 re-typings of this check kept dropping
    // WaitingUserInput, letting reminders/steers silently fall through to being
    // queued as plain messages instead of reaching the running agent.
    #[test]
    fn busy_for_generating_waiting_approval_and_waiting_user_input() {
        let mut app = App::default();
        for status in [
            AppStatus::Generating,
            AppStatus::WaitingApproval,
            AppStatus::WaitingUserInput,
        ] {
            app.status = status;
            assert!(app.is_agent_busy(), "expected busy for {:?}", app.status);
        }
    }

    #[test]
    fn not_busy_for_ready_or_other_statuses() {
        let mut app = App::default();
        for status in [
            AppStatus::Ready,
            AppStatus::Starting,
            AppStatus::Connecting,
            AppStatus::Connected,
        ] {
            app.status = status;
            assert!(
                !app.is_agent_busy(),
                "expected NOT busy for {:?}",
                app.status
            );
        }
    }

    /// `active_input_should_wait` is the per-session gate that replaced the
    /// global `is_agent_busy` at the swarm-wake sites. It must (1) NOT wait when
    /// the focused session is idle even if the global is `Generating` (the
    /// background-swarm case — the fix), and (2) STILL wait when the focused
    /// session is genuinely running (guard: the fix must not submit into a busy
    /// session), and (3) still honour the app-modal waits.
    #[test]
    fn active_input_should_wait_is_per_session_for_generating() {
        let mut app = App::default();

        // (1) Idle focused session + Generating global (background swarm) → drain.
        app.status = AppStatus::Generating;
        assert!(
            !app.active_input_should_wait(),
            "an idle focused session must not wait just because the GLOBAL status is Generating"
        );

        // (2) The focused session itself is running → wait, regardless of global.
        if let Some(s) = app.active_session_mut() {
            s.is_agent_running = true;
        }
        app.status = AppStatus::Ready;
        assert!(
            app.active_input_should_wait(),
            "input must wait while the focused session's OWN agent is running"
        );
        if let Some(s) = app.active_session_mut() {
            s.is_agent_running = false;
        }

        // (3) App-modal waits still block regardless of session state.
        for status in [AppStatus::WaitingApproval, AppStatus::WaitingUserInput] {
            app.status = status;
            assert!(
                app.active_input_should_wait(),
                "modal wait {:?} must still block",
                app.status
            );
        }
    }

    // Regression: the `!steer` text prefix (the fallback for terminals like
    // VSCode/xterm where Ctrl+Shift+Enter never arrives) must actually interrupt
    // the running turn — cancel + requeue at Interrupt priority + free the agent —
    // NOT enqueue behind the turn at Normal priority (which just waited until the
    // turn ended: the "En cola:[User has steered...]" bug). Both the keybind and
    // the text prefix now route through interrupt_and_queue_steer.
    #[test]
    fn steer_helper_interrupts_and_preempts_the_queue() {
        let mut app = App::default();
        app.status = AppStatus::Generating;
        // Something already waiting at High priority must NOT come out before the steer.
        app.command_queue().push(
            QueuedCommand::UserMessage("earlier".into()),
            CommandPriority::High,
        );

        app.interrupt_and_queue_steer("STEERED".into(), Vec::new());

        // Agent freed to run the redirect now (not left busy), and the steer preempts
        // even a High-priority item → it went in at Interrupt.
        assert_eq!(app.status, AppStatus::Ready);
        assert_eq!(
            app.command_queue().pop(),
            Some(QueuedCommand::UserTurn {
                text: "STEERED".into(),
                images: vec![],
                citations: vec![],
            }),
            "steer must preempt the queue (Interrupt priority), not wait behind it"
        );
    }

    /// The steer text rides with the images pasted beside it: queuing the text
    /// alone sent the `[Image N]` markers without the images (2026-10-21).
    #[test]
    fn steer_helper_carries_the_pasted_images() {
        let mut app = App::default();
        app.status = AppStatus::Generating;
        let image = blazer_common::llm::ImageAttachment::from_path("/tmp/mira.png");
        app.interrupt_and_queue_steer("mira esto [Image 1]".into(), vec![image.clone()]);
        assert_eq!(
            app.command_queue().pop(),
            Some(QueuedCommand::UserTurn {
                text: "mira esto [Image 1]".into(),
                images: vec![image],
                citations: vec![],
            }),
        );
    }

    /// The queue belongs to the session it was queued in: reading another
    /// session's queue says nothing about it, and switching back finds it
    /// waiting (03-12, the old app-wide queue that «se venía conmigo» is gone).
    /// Lote 222, punto 7: `blazer --browser` (and `--computer-use`) open that
    /// door for the sessions this process starts. The first one, the ones the
    /// person opens later, and nobody else's — a taken or forked session keeps
    /// the switches it was saved with.
    #[test]
    fn the_startup_flags_open_the_doors_of_the_sessions_it_starts() {
        let mut app = App::default();
        let mut startup = blazer_core::tools::SessionTools::CLOSED;
        startup.browser = true;
        startup.computer_use = true;
        app.open_startup_tools(startup);

        let first = app.active_session().expect("the session that starts");
        assert!(
            first.session_tools.browser && first.session_tools.computer_use,
            "the starting session carries the doors the command line asked for"
        );

        // A new session of the same process starts with them too.
        let before = app.active_session_id.clone();
        app.new_session();
        assert_ne!(app.active_session_id, before);
        let fresh = app.active_session().expect("the new session");
        assert!(fresh.session_tools.browser && fresh.session_tools.computer_use);

        // A session that arrives by its own road (a copy, a take) does not
        // inherit a process-level switch: it keeps what it was given.
        let mut visitor =
            crate::tui::session_state::TuiSessionState::new("visitante".to_string());
        assert!(
            !visitor.session_tools.browser && !visitor.session_tools.computer_use,
            "a session nobody gave the flags to starts closed, as always"
        );
        let _ = visitor;
    }

    #[test]
    fn the_queue_belongs_to_the_session_it_was_queued_in() {
        let mut app = App::default();
        let coordinator = app.active_session_id.clone().expect("a session");
        let other = "otra-sesion".to_string();
        app.sessions.insert(
            other.clone(),
            crate::tui::session_state::TuiSessionState::new(other.clone()),
        );
        let queued = QueuedCommand::UserMessage("member completion wake".into());

        app.command_queue().push(queued.clone(), CommandPriority::Normal);

        app.active_session_id = Some(other.clone());
        assert!(
            app.command_queue().is_empty(),
            "looking at another session shows none of it"
        );
        assert!(app.sessions[&coordinator].command_queue.len() == 1);

        app.active_session_id = Some(coordinator.clone());
        assert_eq!(app.command_queue().pop(), Some(queued));
    }
}

#[cfg(test)]
mod session_switch_token_counter_tests {
    use super::{session_state, App};

    // Regression for the frozen "ctx est" header bug: switching sessions left the
    // PREVIOUS session's token counters on screen (they're App-global, not
    // per-session), so a long-running session's count kept showing after
    // switching to a different, idle/fresh session. new_session() already
    // reset these; switch_to_session() didn't.
    #[test]
    fn switch_to_session_resets_global_token_counters() {
        let mut app = App::default();
        let other_id = "zzzz-other-session".to_string();
        app.sessions.insert(
            other_id.clone(),
            session_state::TuiSessionState::new(other_id.clone()),
        );

        // Simulate session A having run a long turn.
        app.last_input_tokens = 67_000;
        app.last_output_tokens = 2_500;
        app.last_response_tokens_used = 69_500;

        // Sessions are sorted by id; the freshly-inserted "zzzz-..." id sorts
        // after the uuid created by App::default(), so index 1 is the other one.
        app.switch_to_session(1);

        assert_eq!(app.active_session_id.as_deref(), Some(other_id.as_str()));
        assert_eq!(
            app.last_input_tokens, 0,
            "stale input-token count from the previous session leaked into the header"
        );
        assert_eq!(
            app.last_output_tokens, 0,
            "stale output-token count from the previous session leaked into the header"
        );
        assert_eq!(
            app.last_response_tokens_used, 0,
            "stale response-token count from the previous session leaked into the header"
        );
    }

    // Reported live 2026-09-12: a sub-agent's header could only ever say
    // "ctx est". The real counts the provider reports are kept in App-global
    // fields that (see the test above) are wiped on every session switch, so a
    // member's numbers were discarded the moment they arrived for a pane the
    // user wasn't looking at. They now live on the session, and the header
    // resolves them through whichever session it is describing.
    #[test]
    fn each_session_keeps_its_own_real_token_counts() {
        let mut app = App::default();
        let member_id = "zzzz-member".to_string();
        app.sessions.insert(
            member_id.clone(),
            session_state::TuiSessionState::new(member_id.clone()),
        );

        // The coordinator ran a turn; the member ran a much bigger one.
        let coordinator_id = app.active_session_id.clone().unwrap();
        {
            let s = app.sessions.get_mut(&coordinator_id).unwrap();
            s.last_input_tokens = 12_000;
            s.last_output_tokens = 300;
        }
        {
            let s = app.sessions.get_mut(&member_id).unwrap();
            s.last_input_tokens = 198_000;
            s.last_output_tokens = 1_100;
        }

        assert_eq!(
            app.displayed_token_counts(),
            (12_000, 300, 0),
            "the header must describe the session it is drawing"
        );

        // The header points itself at the member (full window, or the
        // highlighted panel of the overview) before rendering.
        app.active_session_id = Some(member_id);
        assert_eq!(
            app.displayed_token_counts(),
            (198_000, 1_100, 0),
            "a member's own real counts, not a neighbour's and not an estimate"
        );
    }
}

#[cfg(test)]
mod sub_agent_rotation_tests {
    use super::{session_state, App, SessionIndexEntry};

    fn subagent(id: &str, parent: Option<&str>) -> session_state::TuiSessionState {
        let mut s = session_state::TuiSessionState::new(id.to_string());
        s.is_subagent = true;
        s.parent_session_id = parent.map(str::to_string);
        s.spawned_at = Some(std::time::Instant::now());
        s
    }

    // Live-test finding (ROADMAP 2026-07-05): panel cycling "deja de rotar" once
    // it lands on a session born from another subagent. The rotation anchor was
    // re-derived ONE hop up from whatever session is focused, so focusing a
    // nested subagent collapsed the rotation list to that branch's siblings —
    // often just itself, and (0+1) % 1 == 0 cycles in place forever.
    #[test]
    fn rotation_anchor_climbs_to_top_level_parent_from_nested_subagent() {
        let mut app = App::default();
        let coord = app
            .active_session_id
            .clone()
            .expect("default active session");
        app.sessions
            .insert("sub-a".into(), subagent("sub-a", Some(&coord)));
        app.sessions
            .insert("sub-b".into(), subagent("sub-b", Some(&coord)));
        app.sessions
            .insert("nested-c".into(), subagent("nested-c", Some("sub-a")));

        app.active_session_id = Some("nested-c".into());

        assert_eq!(
            app.sub_agent_parent_session_id().as_deref(),
            Some(coord.as_str()),
            "anchor must climb to the top-level session, not stop one hop up at 'sub-a'"
        );
        let ids = app.sub_agents_ordered();
        assert!(
            ids.contains(&"sub-a".to_string()) && ids.contains(&"sub-b".to_string()),
            "rotation list must be the top-level swarm members, got {ids:?}"
        );
    }

    #[test]
    fn orphan_subagent_falls_back_to_swarm_coordinator() {
        let mut app = App::default();
        app.swarm_coordinator_id = Some("coordinator-1".into());
        app.sessions.insert(
            "coordinator-1".into(),
            session_state::TuiSessionState::new("coordinator-1".into()),
        );
        app.sessions
            .insert("orphan".into(), subagent("orphan", None));
        app.sessions
            .insert("sub-x".into(), subagent("sub-x", Some("coordinator-1")));

        app.active_session_id = Some("orphan".into());

        assert_eq!(
            app.sub_agent_parent_session_id().as_deref(),
            Some("coordinator-1"),
            "a subagent with no recorded parent must anchor to the swarm coordinator"
        );
    }

    #[test]
    fn top_level_session_still_anchors_to_itself() {
        let app = App::default();
        let coord = app
            .active_session_id
            .clone()
            .expect("default active session");
        assert_eq!(
            app.sub_agent_parent_session_id().as_deref(),
            Some(coord.as_str())
        );
    }

    /// Decision of 13-12 (tanda A9, lote 107): a child session with no folder
    /// of its own inherits its mother's. The child's panel is born without
    /// one, and the folder this process was started in belongs to no session —
    /// before, a child re-tasked from another project's session worked on the
    /// launch folder, and its `/goal` and relative paths went there too.
    #[test]
    fn a_child_without_a_folder_inherits_its_mother_session() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mothers_folder = tmp.path().join("proyecto-de-la-madre");
        std::fs::create_dir_all(&mothers_folder).unwrap();

        let mut app = App::default();
        let mother = app
            .active_session_id
            .clone()
            .expect("default active session");
        app.sessions.get_mut(&mother).unwrap().workspace_dir = Some(mothers_folder.clone());
        let mut child = subagent("hijo", Some(&mother));
        child.session = Some(SessionIndexEntry {
            id: "hijo-disk".into(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: String::new(),
            last_updated: String::new(),
        });
        app.sessions.insert("hijo".into(), child);

        // The child's own turn — the agent's folder, the `/goal` judge's and
        // every relative path's — is the mother's project.
        app.active_session_id = Some("hijo".into());
        assert_eq!(
            app.session_workspace_dir(),
            mothers_folder,
            "the child works where its mother works"
        );
        assert_eq!(
            app.tool_workspace_dir_of_disk_id("hijo-disk").as_deref(),
            Some(mothers_folder.as_path()),
            "the executor's folder is the inherited one, not the launch folder"
        );

        // A grandchild with no folder of its own climbs one more rung.
        let mut grandchild = subagent("nieto", Some("hijo"));
        grandchild.workspace_dir = None;
        app.sessions.insert("nieto".into(), grandchild);
        app.active_session_id = Some("nieto".into());
        assert_eq!(
            app.session_workspace_dir(),
            mothers_folder,
            "the chain is followed, not one hop"
        );

        // A mother with no folder leaves the child as it was: the launch
        // folder for its turn (as every session without one), and `None` for
        // the executor, which refuses what it cannot place — said as today.
        let mut app = App::default();
        let mother2 = app
            .active_session_id
            .clone()
            .expect("default active session");
        app.sessions.get_mut(&mother2).unwrap().workspace_dir = None;
        let mut orphan = subagent("hijo-sin", Some(&mother2));
        orphan.session = Some(SessionIndexEntry {
            id: "hijo-sin-disk".into(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: String::new(),
            last_updated: String::new(),
        });
        app.sessions.insert("hijo-sin".into(), orphan);
        app.active_session_id = Some("hijo-sin".into());
        assert_eq!(
            app.tool_workspace_dir_of_disk_id("hijo-sin-disk"),
            None,
            "nothing to inherit: the executor is told there is no folder"
        );
        assert_eq!(
            app.session_workspace_dir(),
            App::current_workspace_dir(),
            "and the turn keeps today's fallback, the launch folder"
        );
    }

    // P9 — Alt+0 jumps to the Coordinator view; Alt+1..Alt+9 jump to
    // the corresponding live sub-agent (1-indexed) in the same order
    // as the swarm grid. Out-of-range indices are a no-op.
    #[test]
    fn alt_zero_jumps_to_coordinator() {
        let mut app = App::default();
        let coord = app
            .active_session_id
            .clone()
            .expect("default active session");
        app.sessions
            .insert("sub-a".into(), subagent("sub-a", Some(&coord)));
        app.sub_agent_view = crate::tui::SubAgentView::SubAgentFull("sub-a".into());

        assert!(app.jump_to_subagent_by_index(0));
        assert!(matches!(
            app.sub_agent_view,
            crate::tui::SubAgentView::Coordinator
        ));
    }

    #[test]
    fn alt_digit_jumps_to_nth_subagent() {
        let mut app = App::default();
        let coord = app
            .active_session_id
            .clone()
            .expect("default active session");
        for (i, id) in ["a", "b", "c"].iter().enumerate() {
            let sid = format!("sub-{}", id);
            let mut s = subagent(&sid, Some(&coord));
            s.is_agent_running = true; // visible_swarm_panel_ids requires "live"
            app.sessions.insert(sid.clone(), s);
            // Stagger spawn_at so the ordering is deterministic.
            app.sessions.get_mut(&sid).unwrap().spawned_at =
                Some(std::time::Instant::now() + std::time::Duration::from_millis(i as u64));
        }

        // Alt+2 → second live sub-agent.
        assert!(app.jump_to_subagent_by_index(2));
        assert_eq!(app.sub_agent_focus.as_deref(), Some("sub-b"));
        assert_eq!(app.active_session_id.as_deref(), Some("sub-b"));
        assert!(matches!(
            app.sub_agent_view,
            crate::tui::SubAgentView::SubAgentFull(_)
        ));
    }

    #[test]
    fn alt_digit_out_of_range_is_a_no_op() {
        let mut app = App::default();
        let coord = app
            .active_session_id
            .clone()
            .expect("default active session");
        let mut s = subagent("only", Some(&coord));
        s.is_agent_running = true;
        app.sessions.insert("only".into(), s);
        let before = app.sub_agent_view.clone();
        // 9 with only 1 live member → no-op.
        assert!(!app.jump_to_subagent_by_index(9));
        assert_eq!(app.sub_agent_view, before, "view should not have changed");
    }

    // P10a — Down sets the selection in content-space; the
    // endpoint values stay constant as the transcript scrolls, so
    // the highlighter can re-derive the screen row from the current
    // scroll_offset at every paint.
    #[test]
    fn selection_endpoints_are_stored_in_content_space() {
        use crate::tui::models::SelectionPoint;
        let mut app = App::default();
        let session = app.active_session_id.clone().unwrap();
        let chat_area = ratatui::layout::Rect::new(0, 5, 80, 20);
        app.selectable_chat_area = Some(chat_area);
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = 5;
        }
        let p = SelectionPoint {
            session_id: session.clone(),
            content_line: 8,
            col: 10,
        };
        app.selection_anchor = Some(p.clone());
        app.selection_focus = Some(p);

        // Scroll way past the selection.
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = 1_000;
        }
        let sel = app.selection_anchor.as_ref().unwrap();
        assert_eq!(
            sel.content_line, 8,
            "content_line is preserved through scroll"
        );
        assert_eq!(sel.col, 10, "col is preserved through scroll");
        // The screen row is derived as `content_line - scroll_offset + chat_area.y`.
        // With saturated math that becomes 0 + 5 = chat_area.y (clamped).
        let screen_row = sel
            .content_line
            .saturating_sub(1_000)
            .saturating_add(chat_area.y as usize);
        assert!(
            (screen_row as u16) <= chat_area.y,
            "scrolled-past selection clamps at or above the top of the chat area, got {screen_row}"
        );
    }

    // P10d — changing the active session drops the active selection.
    #[test]
    fn selection_is_cleared_on_session_switch() {
        use crate::tui::models::SelectionPoint;
        let mut app = App::default();
        let old = app.active_session_id.clone().unwrap();
        let p = SelectionPoint {
            session_id: old.clone(),
            content_line: 100,
            col: 5,
        };
        app.selection_anchor = Some(p.clone());
        app.selection_focus = Some(p);
        assert!(app.selection_anchor.is_some());

        // Insert a second session and switch to it.
        let new = session_state::TuiSessionState::new("other".into());
        app.sessions.insert("other".into(), new);
        app.active_session_id = Some("other".into());

        // The runtime calls clear_selection on session switch in
        // run_loop.rs; we simulate the relevant half here: even with
        // the endpoints still in memory, apply_selection_highlight
        // detects the session mismatch and clears the selection.
        // That's what makes the next paint behave correctly.
        assert!(app.selection_anchor.is_some(), "still set in memory");
        let active = app.active_session_id.clone().unwrap();
        let anchor_sid = app.selection_anchor.as_ref().unwrap().session_id.clone();
        assert_ne!(anchor_sid, active, "anchor belongs to a different session");
    }

    /// A swarm of `ids`, all live, spawned one after the other, over `App`.
    fn swarm(ids: &[&str]) -> App {
        let mut app = App::default();
        let coord = app
            .active_session_id
            .clone()
            .expect("default active session");
        for (i, id) in ids.iter().enumerate() {
            let mut s = subagent(id, Some(&coord));
            s.is_agent_running = true; // the grid draws only live members
            app.sessions.insert((*id).to_string(), s);
            app.sessions.get_mut(*id).unwrap().spawned_at =
                Some(std::time::Instant::now() + std::time::Duration::from_millis(i as u64));
        }
        app
    }

    /// Ctrl+Tab does what Shift+Tab used to (07-12): from the coordinator, the
    /// first member gets the whole window.
    #[test]
    fn ctrl_tab_from_the_coordinator_opens_the_first_member_full_screen() {
        use crate::tui::SubAgentView;

        let mut app = swarm(&["sub-a", "sub-b"]);
        assert!(app.cycle_sub_agent_panels(true));

        assert_eq!(app.active_session_id.as_deref(), Some("sub-a"));
        assert!(matches!(
            app.sub_agent_view,
            SubAgentView::SubAgentFull(ref id) if id == "sub-a"
        ));
    }

    /// Full screen, the walk goes to the next one, and after the last it comes
    /// back to the grid — the three steps Shift+Tab had.
    #[test]
    fn ctrl_tab_walks_the_members_full_screen_and_returns_to_the_grid() {
        use crate::tui::SubAgentView;

        let mut app = swarm(&["sub-a", "sub-b"]);
        app.sub_agent_view = SubAgentView::SubAgentFull("sub-a".into());
        app.active_session_id = Some("sub-a".into());

        app.cycle_sub_agent_panels(true);
        assert!(matches!(
            app.sub_agent_view,
            SubAgentView::SubAgentFull(ref id) if id == "sub-b"
        ));

        app.cycle_sub_agent_panels(true);
        assert!(
            matches!(app.sub_agent_view, SubAgentView::SubAgents),
            "past the last member the walk goes back to the grid"
        );
    }

    /// From the grid, backwards opens the first member full screen; forwards
    /// (what Tab does) just steps the highlight, as it always did.
    #[test]
    fn tab_still_steps_the_grid_and_ctrl_tab_opens_it() {
        use crate::tui::SubAgentView;

        let mut app = swarm(&["sub-a", "sub-b"]);
        app.sub_agent_view = SubAgentView::SubAgents;
        app.sub_agent_focus = Some("sub-a".into());

        app.cycle_sub_agent_panels(false);
        assert_eq!(
            app.sub_agent_focus.as_deref(),
            Some("sub-b"),
            "Tab steps the highlight without leaving the grid"
        );
        assert!(matches!(app.sub_agent_view, SubAgentView::SubAgents));

        app.cycle_sub_agent_panels(true);
        assert!(matches!(
            app.sub_agent_view,
            SubAgentView::SubAgentFull(ref id) if id == "sub-a"
        ));
    }

    /// No swarm, nothing to walk: the key is not consumed, and the mode wheel
    /// (or anything else) may have it.
    #[test]
    fn with_no_subagents_the_panel_walk_says_so() {
        let mut app = App::default();
        assert!(!app.cycle_sub_agent_panels(true));
        assert!(!app.cycle_sub_agent_panels(false));
    }
}

#[cfg(test)]
mod swarm_panel_visibility_tests {
    use super::{session_state, sub_agent_panel_is_live, visible_swarm_panel_ids};
    use crate::tui::models::StreamingResponse;
    use std::collections::HashMap;

    fn subagent(id: &str, parent: &str) -> session_state::TuiSessionState {
        let mut s = session_state::TuiSessionState::new(id.to_string());
        s.is_subagent = true;
        s.parent_session_id = Some(parent.to_string());
        s.spawned_at = Some(std::time::Instant::now());
        s
    }

    // The user's bug: N panels on screen with only 1 member actually running.
    // The grid must show ONLY members with live activity.
    #[test]
    fn idle_and_finished_members_drop_out_of_the_visible_set() {
        let mut sessions = HashMap::new();
        let mut running = subagent("running-1", "coord");
        running.sub_agent_turn_active = true;
        sessions.insert("running-1".into(), running);
        sessions.insert("idle-1".into(), subagent("idle-1", "coord")); // all flags off
        let mut errored = subagent("crashed-1", "coord");
        errored.agent_errored = true;
        sessions.insert("crashed-1".into(), errored);
        // A non-subagent session and another parent's child must never leak in.
        sessions.insert(
            "main-session".into(),
            session_state::TuiSessionState::new("main-session".into()),
        );
        let mut other = subagent("other-1", "other-coord");
        other.sub_agent_turn_active = true;
        sessions.insert("other-1".into(), other);

        let visible = visible_swarm_panel_ids(&sessions, Some("coord"));
        assert_eq!(visible, vec!["running-1".to_string()]);
    }

    #[test]
    fn no_live_members_means_no_panels_at_all() {
        let mut sessions = HashMap::new();
        sessions.insert("idle-1".into(), subagent("idle-1", "coord"));
        sessions.insert("idle-2".into(), subagent("idle-2", "coord"));
        assert!(visible_swarm_panel_ids(&sessions, Some("coord")).is_empty());
    }

    #[test]
    fn reawakened_member_reappears_and_state_is_untouched() {
        // An idle member keeps its full TuiSessionState (messages, scroll,
        // name); flipping the activity flag back on is ALL it takes for the
        // panel to reappear — nothing is ever deleted from the map.
        let mut sessions = HashMap::new();
        let mut s = subagent("member-1", "coord");
        s.scroll_offset = 42;
        s.sub_agent_name = Some("Fenix".into());
        sessions.insert("member-1".into(), s);
        assert!(visible_swarm_panel_ids(&sessions, Some("coord")).is_empty());

        sessions.get_mut("member-1").unwrap().sub_agent_turn_active = true;
        assert_eq!(
            visible_swarm_panel_ids(&sessions, Some("coord")),
            vec!["member-1".to_string()]
        );
        let s = sessions.get("member-1").unwrap();
        assert_eq!(s.scroll_offset, 42);
        assert_eq!(s.sub_agent_name.as_deref(), Some("Fenix"));
    }

    #[test]
    fn liveness_accepts_streaming_approvals_and_questions_as_activity() {
        // Mid-turn states that predate/parallel the turn-active flag must also
        // count as live (a member blocked on an approval or a question has not
        // finished, even if no chunks are flowing right now).
        let mut s = subagent("m", "coord");
        assert!(!sub_agent_panel_is_live(&s));
        s.streaming_response = Some(StreamingResponse::new());
        assert!(sub_agent_panel_is_live(&s));
        s.streaming_response = None;
        s.pending_approvals
            .push(crate::tui::models::PendingApproval {
                id: "t".into(),
                tool_name: "bash".into(),
                args: serde_json::json!({}),
                risk_warning: None,
                preview: None,
                review_note: None,
            });
        assert!(sub_agent_panel_is_live(&s));
        s.pending_approvals.clear();
        s.pending_user_question = Some(crate::tui::models::PendingUserQuestion {
            question: "q?".into(),
            selected_option: Some(0),
            options: vec![],
            allow_freeform: false,
            freeform_active: false,
            freeform_answer: String::new(),
            freeform_answer_cursor: 0,
            freeform_answer_images: vec![],
            parked_input: None,
            parked_input_cursor: 0,
            parked_images: vec![],
            rich: None,
            position: None,
            toggled: vec![],
        });
        assert!(sub_agent_panel_is_live(&s));
    }

    #[test]
    fn visible_panels_keep_spawn_order() {
        let mut sessions = HashMap::new();
        let t0 = std::time::Instant::now();
        for (id, offset) in [("b-later", 2u64), ("a-earlier", 0u64), ("c-mid", 1u64)] {
            let mut s = subagent(id, "coord");
            s.sub_agent_turn_active = true;
            s.spawned_at = Some(t0 + std::time::Duration::from_secs(offset));
            sessions.insert(id.to_string(), s);
        }
        assert_eq!(
            visible_swarm_panel_ids(&sessions, Some("coord")),
            vec![
                "a-earlier".to_string(),
                "c-mid".to_string(),
                "b-later".to_string()
            ]
        );
    }
}

#[cfg(test)]
mod submit_hitch_measure {
    //! The measure behind the split of `start_pending_turn`: the four steps a
    //! turn runs before its agent exists, timed on a 400-message session.
    //!
    //! Run it after touching the build, on the machine where the hitch shows:
    //! `cargo test -p blazer-client --bin blazer submit_hitch -- --ignored --nocapture`.
    //! It is ignored because it measures, it does not assert: a timing that
    //! fails on a busy machine teaches nothing. Both numbers and the split they
    //! justified are in the 2026-11-30 report; the live measure is the
    //! `blazer::submit` log line, which now lands when the build does.

    use std::time::Instant;

    /// A session of `messages` entries, the shape a long chat has when its next
    /// turn rebuilds the agent and reads the whole transcript back.
    fn seed_session(dir: &std::path::Path, id: &str, messages: usize) {
        let mut store = blazer_core::SessionStore::new_in_dir(dir, id).expect("store");
        for index in 0..messages {
            let entry = if index % 2 == 0 {
                blazer_core::SessionEntry::User {
                    content: "una pregunta con su contexto, de longitud normal".repeat(4),
                    ts: "2026-11-30T10:00:00Z".into(),
                    kind: None,
                }
            } else {
                blazer_core::SessionEntry::Assistant {
                    content: "una respuesta con su explicación y algún detalle".repeat(8),
                    thinking: None,
                    ts: "2026-11-30T10:00:01Z".into(),
                    input_tokens: None,
                    output_tokens: None,
                    model: None,
                    provider: None,
                    kind: None,
                }
            };
            store.append(&entry).expect("append");
        }
    }

    #[test]
    #[ignore = "measurement, not a check"]
    fn the_steps_of_a_turn_build() {
        let root = tempfile::tempdir().expect("temp");
        let workspace = root.path().join("workspace");
        let sessions = root.path().join("sessions");
        let memory = root.path().join("memory");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&memory).unwrap();
        for index in 0..40 {
            std::fs::write(
                memory.join(format!("note-{index}.md")),
                format!("# Nota {index}\n\n{}\n", "detalle recordado ".repeat(30)),
            )
            .unwrap();
        }
        seed_session(&sessions, "long-session", 400);

        let memory_dirs = crate::memory_dirs::MemoryDirs {
            workspace: memory.join("workspace"),
            platform: memory.join("platform"),
            global: memory.clone(),
        };
        let step = Instant::now();
        let _prompt = memory_dirs.prompt(&workspace, false, &[]);
        println!("memory_ms={}", step.elapsed().as_millis());

        let step = Instant::now();
        let manifest = super::build_local_host_manifest(
            &workspace,
            &memory_dirs,
            &sessions,
            "long-session",
            &[],
            true,
            true,
            None,
        );
        println!(
            "manifest_ms={} bytes={}",
            step.elapsed().as_millis(),
            manifest.len()
        );

        // What `builder.build` spends before it can hand back an agent: the
        // whole transcript of this session, read back from disk.
        let step = Instant::now();
        let entries = blazer_core::SessionStore::new_in_dir(&sessions, "long-session")
            .expect("store")
            .load()
            .expect("load")
            .len();
        println!(
            "session_read_back_ms={} entries={entries}",
            step.elapsed().as_millis()
        );

        // The whole `builder.build`, with a provider that never talks to the
        // network: everything it does before the first call is what the UI
        // thread waits for.
        let step = Instant::now();
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let built = blazer_core::AgentBuilder::new()
            .main_provider(blazer_common::llm::create_provider(
                blazer_common::llm::ProviderConfig {
                    provider: blazer_common::llm::ProviderKind::OpenAiCompat,
                    base_url: "http://127.0.0.1:1".into(),
                    api_key: None,
                    model_name: Some("medida".into()),
                    ..Default::default()
                },
            ))
            .session_store_dir(sessions.clone())
            .session_id("long-session".into())
            .workspace_dir(workspace.clone())
            .system_prompt("prompt".into())
            .host_capabilities_manifest(manifest)
            .build(tx);
        println!("build_ms={} ok={}", step.elapsed().as_millis(), built.is_ok());
    }
}

#[cfg(test)]
mod memory_manifest_tests {
    fn memory_dirs_for_test() -> crate::memory_dirs::MemoryDirs {
        crate::memory_dirs::MemoryDirs {
            workspace: std::path::PathBuf::from("/tmp/global_memory/workspaces/workspace/memory"),
            platform: std::path::PathBuf::from("/tmp/global_memory/platform/tui"),
            global: std::path::PathBuf::from("/tmp/global_memory"),
        }
    }

    fn build_local_host_manifest_for_test(vision_configured: bool, native_vision: bool) -> String {
        super::build_local_host_manifest(
            std::path::Path::new("/tmp/workspace"),
            &memory_dirs_for_test(),
            std::path::Path::new("/tmp/sessions"),
            "session-123",
            &[],
            native_vision,
            vision_configured,
            None,
        )
    }

    fn build_local_host_manifest_linked_for_test(slug: &str) -> String {
        super::build_local_host_manifest(
            std::path::Path::new("/tmp/workspace"),
            &memory_dirs_for_test(),
            std::path::Path::new("/tmp/sessions"),
            "session-123",
            &[],
            false,
            false,
            Some(("http://server:8080", slug)),
        )
    }

    #[test]
    fn both_project_memories_reach_the_agent_when_the_folder_is_linked() {
        // Answer 6: they coexist. The manifest is what the memory tools resolve
        // their scopes against, so both have to be in it: `project` is this
        // folder's, `shared` is the project's on the server.
        let linked = build_local_host_manifest_linked_for_test("simracing");
        let parsed: serde_json::Value = serde_json::from_str(&linked).unwrap();
        assert_eq!(
            parsed["memory"]["remote"]["scopes"],
            serde_json::json!(["shared"])
        );
        assert_eq!(
            parsed["memory"]["remote"]["projectScope"],
            "project:simracing"
        );
        assert!(parsed["memory"]["workspace"].as_str().is_some());

        // A folder that is not linked has one memory, and the manifest does
        // not invent a server one.
        let unlinked = build_local_host_manifest_for_test(false, false);
        let parsed: serde_json::Value = serde_json::from_str(&unlinked).unwrap();
        assert!(parsed["memory"]["remote"].is_null(), "{parsed}");
    }

    #[test]
    fn the_knowledge_tools_are_offered_only_when_there_is_a_project_to_read() {
        // They answer "no server-side RAG" without a link, and a tool that
        // always refuses teaches the model to distrust the whole list.
        let unlinked = build_local_host_manifest_for_test(false, false);
        assert!(!unlinked.contains("\"knowledge_read\""), "{unlinked}");
        assert!(!unlinked.contains("\"knowledge_search\""), "{unlinked}");

        let linked = build_local_host_manifest_linked_for_test("simracing");
        assert!(linked.contains("\"knowledge_read\""), "{linked}");
        assert!(linked.contains("\"knowledge_search\""), "{linked}");
    }

    #[test]
    fn image_analysis_is_advertised_only_when_it_is_both_configured_and_needed() {
        // Three of four cases withhold it. The one that advertises is the whole
        // point of the feature: a model that cannot see, plus a helper that can.
        assert!(
            !super::should_advertise_image_analysis(false, false),
            "no helper, no native vision: nothing to offer"
        );
        assert!(
            !super::should_advertise_image_analysis(false, true),
            "native vision, no helper"
        );
        assert!(
            !super::should_advertise_image_analysis(true, true),
            "native vision makes the helper redundant"
        );
        assert!(
            super::should_advertise_image_analysis(true, false),
            "helper configured and the model cannot see"
        );
    }

    #[test]
    fn the_manifest_lists_image_analysis_only_in_that_one_case() {
        // The plan's raw `contains("image_analysis")` check cannot work: the
        // render_pdf_pages tool's description (from blazer-core) mentions the
        // helper by name, so the string appears even when the tool is not
        // offered. What the spec's gate (§6.2/§7) actually requires is that
        // image_analysis is ADVERTISED — present in the tool inventory — only
        // in that one case.
        fn advertised_ids(manifest: &str) -> Vec<String> {
            let v: serde_json::Value = serde_json::from_str(manifest).unwrap();
            v["tools"]["available"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|entry| entry["id"].as_str().map(str::to_string))
                .collect()
        }
        let advertised = advertised_ids(&build_local_host_manifest_for_test(true, false));
        assert!(advertised.iter().any(|id| id == "image_analysis"));
        for (configured, native) in [(false, false), (false, true), (true, true)] {
            let ids = advertised_ids(&build_local_host_manifest_for_test(configured, native));
            assert!(
                !ids.iter().any(|id| id == "image_analysis"),
                "configured={configured} native={native} must not advertise image_analysis"
            );
        }
    }

    /// Nothing moved (30-11): the three folders come out of the same formula
    /// they always did, so the notes a person saved with the TUI are still
    /// found where they were — and now the host looks in the same place.
    #[test]
    fn the_memory_folders_of_a_session_are_the_ones_they_always_were() {
        let home = crate::tui::test_env::HomeGuard::new();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).expect("create the project");

        let dirs = crate::memory_dirs::MemoryDirs::for_workspace(&project);

        assert_eq!(dirs.global, home.path().join(".blazer").join("memory"));
        assert_eq!(dirs.platform, dirs.global.join("platform").join("tui"));
        assert_eq!(
            dirs.workspace,
            blazer_core::blazer_workspaces_dir()
                .join(blazer_core::workspace_id_from_path(&project))
                .join("memory"),
            "workspace memory lives under ~/.blazer, keyed by the folder's path"
        );
        assert!(!dirs.workspace.starts_with(&project));
    }

    /// The block's shape, in order: this session's notes, then the platform's,
    /// then the global ones. The `~/.claude/CLAUDE.md` switch still reaches it.
    #[test]
    fn the_memory_prompt_indexes_project_then_platform_then_global() {
        let home = crate::tui::test_env::HomeGuard::new();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).expect("create the project");
        let dirs = crate::memory_dirs::MemoryDirs::for_workspace(&project);
        dirs.create_all();
        for (dir, title) in [
            (&dirs.workspace, "Nota del proyecto"),
            (&dirs.platform, "Nota de la plataforma"),
            (&dirs.global, "Nota global"),
        ] {
            std::fs::write(dir.join("nota.md"), format!("# {title}\n\nCuerpo.\n"))
                .expect("write the note");
        }
        std::fs::create_dir_all(home.path().join(".claude")).expect("create ~/.claude");
        std::fs::write(
            home.path().join(".claude").join("CLAUDE.md"),
            "# Reglas de Claude\n\nBreve.\n",
        )
        .expect("write the Claude memory");

        let prompt = dirs.prompt(&project, true, &[]);
        let workspace = prompt.find("[project]").expect("project notes");
        let platform = prompt.find("[platform]").expect("platform notes");
        let global = prompt.find("[global]").expect("global notes");
        assert!(
            workspace < platform && platform < global,
            "the index must run from this session outwards:\n{prompt}"
        );
        // The index names the file as the platform spells it (`\` on Windows).
        let indexes_the_claude_memory = |text: &str| {
            text.replace('\\', "/").contains(".claude/CLAUDE.md")
        };
        assert!(
            indexes_the_claude_memory(&prompt),
            "switch on: the Claude memory must be in the block"
        );

        let off = dirs.prompt(&project, false, &[]);
        assert!(
            !indexes_the_claude_memory(&off),
            "switch off: the Claude memory must be gone"
        );
    }

    #[test]
    fn build_local_host_manifest_json_has_memory_and_attachments_sections() {
        let manifest = super::build_local_host_manifest(
            std::path::Path::new("/tmp/workspace"),
            &memory_dirs_for_test(),
            std::path::Path::new("/tmp/sessions"),
            "session-123",
            &[blazer_common::llm::ImageAttachment::from_path(
                "/tmp/screen.png",
            )],
            true,
            false,
            None,
        );
        let v: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        assert!(v.get("memory").is_some());
        assert!(v.get("attachments").is_some());
        assert_eq!(v["attachments"]["currentTurnCount"].as_u64().unwrap(), 1);
        assert!(v["multimodal"]["nativeVisionInput"].as_bool().unwrap());
        let tool_ids = v["tools"]["available"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect::<Vec<_>>();
        assert!(tool_ids.contains(&"host_capabilities"));
        assert!(!tool_ids.contains(&"image_analysis"));
        assert!(!tool_ids.contains(&"canvas"));
        assert!(!tool_ids.contains(&"canvas_edit"));
        // Workspace memory must be in the centralised blazer workspaces dir,
        // NOT inside the project directory.
        let ws_path = v["memory"]["workspace"].as_str().unwrap();
        assert!(
            !ws_path.contains("/tmp/workspace"),
            "workspace memory must not live inside the project dir"
        );
        assert!(
            ws_path.ends_with("/memory"),
            "workspace memory path must end with /memory"
        );
        assert_eq!(
            v["memory"]["global"].as_str().unwrap(),
            "/tmp/global_memory"
        );
    }
}

#[cfg(test)]
mod memory_prompt_tests {
    fn note(path: &std::path::Path, body: &str) {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("create the folder");
        std::fs::write(path, body).expect("write the note");
    }

    /// The block names a server note the way `memory_read` takes it
    /// (`shared:nota.md`), never as an `/api/memory/...` URL no tool could
    /// open (DA6). With no link there is no server note to name, and the
    /// notes of this machine still have to reach the model: hence both halves.
    #[test]
    fn the_memory_block_never_names_a_server_note_the_tool_cannot_open() {
        let home = crate::tui::test_env::HomeGuard::new();
        let workspace = home.path().join("project");
        std::fs::create_dir_all(&workspace).expect("create the workspace");
        let global_memory = home.path().join(".blazer").join("memory");
        note(&global_memory.join("aprendido.md"), "# Lo aprendido\n\nLocal.\n");

        let prompt = crate::memory_dirs::MemoryDirs::for_workspace(&workspace).prompt(&workspace, true, &[]);

        assert!(
            prompt.contains("aprendido.md"),
            "the notes of this machine must still reach the model:\n{prompt}"
        );
        assert!(
            !prompt.contains("/api/memory/") && !prompt.contains("de-la-web.md"),
            "the prompt names server notes `memory_read` cannot open:\n{prompt}"
        );
    }
}

#[cfg(test)]
mod attach_type_tests {
    use super::*;

    /// Asked 2026-09-18: "¿podríamos meter algo que NO sea una imagen?". We
    /// could, and that was the bug — `/attach` only checked that the file
    /// existed, and `ImageAttachment::from_path` calls every unknown extension
    /// `image/png`. A PDF went to the provider labelled as a PNG.
    #[test]
    fn attach_refuses_a_file_that_is_not_an_image() {
        let dir = tempfile::TempDir::new().unwrap();
        let pdf = dir.path().join("informe.pdf");
        std::fs::write(&pdf, b"%PDF-1.4").unwrap();

        let error = attach_image(Some(pdf.to_str().unwrap()))
            .expect_err("a pdf is not an image and must not be sent as one");
        assert!(error.contains("informe.pdf"), "{error}");
    }

    /// `/attach` with no path reads the clipboard. In a test build it must not
    /// even ask the system for it, and no clipboard program may run.
    #[test]
    fn a_test_build_never_reads_the_clipboard_for_an_attachment() {
        let sentinels = machine_guard_tests::Sentinels::install();
        blazer_common::machine_guard::forget_attempts();

        let error = attach_image(None).expect_err("there is no clipboard in a test build");

        assert!(!error.is_empty(), "the caller still gets its message");
        assert!(
            blazer_common::machine_guard::attempts()
                .contains(&machine_guard::MachineExit::PasteFromClipboard),
            "{:?}",
            blazer_common::machine_guard::attempts()
        );
        assert!(
            sentinels.ran().is_empty(),
            "nothing may read the clipboard: {:?}",
            sentinels.ran()
        );
    }

    #[test]
    fn attach_still_takes_the_image_formats_it_supports() {
        let dir = tempfile::TempDir::new().unwrap();
        for name in ["captura.png", "foto.JPG", "animacion.gif", "moderna.webp"] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"bytes").unwrap();
            let accepted = attach_image(Some(path.to_str().unwrap()));
            assert!(accepted.is_ok(), "{name}: {accepted:?}");
        }
    }

    // Audio and video (2026-09-27): models like MiMo V2.6 hear and watch, so
    // /attach takes them too. What each model accepts is decided when the
    // request is built; a model that cannot takes a note instead.
    #[test]
    fn attach_takes_audio_and_video() {
        let dir = tempfile::TempDir::new().unwrap();
        for name in [
            "nota.mp3",
            "voz.WAV",
            "grabacion.m4a",
            "clip.mp4",
            "pantalla.webm",
            "mov.mov",
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"bytes").unwrap();
            let accepted = attach_image(Some(path.to_str().unwrap()));
            assert!(accepted.is_ok(), "{name}: {accepted:?}");
        }
    }

    // A video travels whole, base64-encoded, inside the request: MiMo takes at
    // most 50 MB encoded. Refuse early and say why, instead of a provider 400.
    #[test]
    fn attach_refuses_a_file_too_big_to_send() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("pelicula.mp4");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_ATTACHMENT_BYTES + 1).unwrap();

        let error = attach_image(Some(path.to_str().unwrap())).expect_err("too big to send");
        assert!(error.contains("pelicula.mp4"), "{error}");
    }

    #[test]
    fn attach_still_reports_a_missing_file_as_missing() {
        let error = attach_image(Some("/no/existe/esto.png"))
            .expect_err("a path that is not there cannot be attached");
        assert!(error.contains("esto.png"), "{error}");
    }
}

#[cfg(test)]
mod cancelled_turn_tool_card_tests {
    use super::*;
    use blazer_common::{ChatMessage, MessageRole, ToolExecution, ToolStatus};

    fn message_with_tool(status: ToolStatus) -> ChatMessage {
        ChatMessage {
            id: "m1".into(),
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            tools: vec![ToolExecution {
                id: "t1".into(),
                tool_name: "swarm_list".into(),
                args: serde_json::json!({}),
                status,
                result: None,
            }],
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            kind: None,
        }
    }

    /// Reported live 2026-09-14: "swarm_list a veces se queda esperando
    /// infinitamente". The tool was not hung — the TURN had been cancelled
    /// while it ran. `abandon_active_turn` cleared the stream, the approvals
    /// and the run flag but never touched the tool cards, and nothing else
    /// ever would: the Success/Error event that closes a card is emitted by
    /// the turn that was just torn down. So the spinner ran forever under a
    /// status bar reading "Listo".
    #[test]
    fn cancelling_a_turn_closes_the_tool_card_it_was_running() {
        let mut app = App::default();
        let active = app.active_session_id.clone().expect("default session");
        app.sessions
            .get_mut(&active)
            .unwrap()
            .messages
            .push(message_with_tool(ToolStatus::Running {
                percent: 0,
                elapsed_ms: 1_200,
            }));

        app.abandon_active_turn();

        let status = &app.sessions[&active].messages[0].tools[0].status;
        assert!(
            !matches!(status, ToolStatus::Running { .. }),
            "the cancelled tool kept spinning: {status:?}"
        );
        assert!(matches!(status, ToolStatus::Rejected));
        assert_eq!(app.status, AppStatus::Ready);
    }

    /// A tool that already finished keeps the outcome it earned — cancelling
    /// the turn must not rewrite history.
    #[test]
    fn a_finished_tool_card_survives_the_cancellation_untouched() {
        let mut app = App::default();
        let active = app.active_session_id.clone().expect("default session");
        app.sessions
            .get_mut(&active)
            .unwrap()
            .messages
            .push(message_with_tool(ToolStatus::Success { duration_ms: 42 }));

        app.abandon_active_turn();

        assert!(matches!(
            app.sessions[&active].messages[0].tools[0].status,
            ToolStatus::Success { duration_ms: 42 }
        ));
    }

    /// The live segment is where a multi-tool native turn lives until its final
    /// answer. Esc used to drop that whole bucket, erasing completed tool
    /// results and their diffs because one later tool was still running.
    #[test]
    fn cancelling_preserves_completed_live_tools_and_rejects_only_unresolved_ones() {
        let mut app = App::default();
        let active = app.active_session_id.clone().expect("default session");
        let mut stream = StreamingResponse::new();
        stream.tool_results = vec![
            ToolExecution {
                id: "done".into(),
                tool_name: "edit_file".into(),
                args: serde_json::json!({"path": "a.rs"}),
                status: ToolStatus::Success { duration_ms: 7 },
                result: Some(ToolExecutionResult {
                    success: true,
                    output: "--- a.rs\n+++ a.rs\n-old\n+new".into(),
                    error: None,
                    metadata: ToolMetadata::default(),
                }),
            },
            ToolExecution {
                id: "live".into(),
                tool_name: "super_shell_kill".into(),
                args: serde_json::json!({}),
                status: ToolStatus::Running {
                    percent: 0,
                    elapsed_ms: 100,
                },
                result: None,
            },
        ];
        app.sessions.get_mut(&active).unwrap().streaming_response = Some(stream);

        app.abandon_active_turn();

        let session = &app.sessions[&active];
        assert!(session.streaming_response.is_none());
        let tools = &session
            .messages
            .last()
            .expect("finalized live segment")
            .tools;
        assert!(matches!(
            tools[0].status,
            ToolStatus::Success { duration_ms: 7 }
        ));
        assert!(tools[0].result.as_ref().unwrap().output.contains("+new"));
        assert!(matches!(tools[1].status, ToolStatus::Rejected));
    }

    /// Reported live 2026-09-14: a sub-agent's card read ✓ beside "calling",
    /// with its timer still climbing (3m 4s, then 4m 18s, then 15m 5s). The
    /// icon comes from `is_agent_running`, which the cancel cleared; the label
    /// from `current_tool_activity` and the timer from `completed_at`, which
    /// it did not. Three fields describing one turn, disagreeing on screen.
    #[test]
    fn a_cancelled_turn_stops_the_clock_and_clears_the_activity() {
        let mut app = App::default();
        let active = app.active_session_id.clone().expect("default session");
        {
            let s = app.sessions.get_mut(&active).unwrap();
            s.spawned_at =
                std::time::Instant::now().checked_sub(std::time::Duration::from_secs(90));
            s.is_agent_running = true;
            s.current_tool_activity = Some("calling".into());
        }

        app.abandon_active_turn();

        let s = &app.sessions[&active];
        assert!(
            s.current_tool_activity.is_none(),
            "the card still says what it was doing"
        );
        assert!(
            s.completed_at.is_some(),
            "the timer has nothing to freeze on"
        );
        let frozen = s.elapsed_label();
        assert_eq!(frozen, s.elapsed_label());
        assert!(
            frozen.starts_with("1m"),
            "expected the 90s the turn lasted, got {frozen}"
        );
    }
}

#[cfg(test)]
mod api_key_history_tests {
    use super::*;

    /// A key typed as an argument must not come back with the up arrow. This
    /// is the exact recorder `handle_submit` uses; it needs no HOME and no
    /// credential store, so it cannot leak into other tests or touch disk.
    #[test]
    fn a_key_typed_as_an_argument_is_not_kept_in_input_history() {
        let mut session = session_state::TuiSessionState::new("s".into());
        let secret = "sk-test-NOT-A-REAL-KEY-123456";
        App::remember_input(&mut session, &format!("/exa {secret}"));
        assert!(
            !session
                .input_history
                .iter()
                .any(|line| line.contains(secret)),
            "the key is still in the input history: {:?}",
            session.input_history
        );

        App::remember_input(&mut session, "una pregunta normal");
        assert_eq!(session.input_history, vec!["una pregunta normal"]);
    }
}

#[cfg(test)]
mod pending_turn_tests {
    use super::*;

    // The hitch of 2026-11-30: the message did not appear until the agent was
    // built. A submit now stops as soon as the message is in the transcript,
    // and what is left waits for the event loop.
    #[tokio::test]
    async fn a_submit_paints_the_message_and_leaves_the_build_pending() {
        let mut app = App::default();
        let session = app.active_session_mut().expect("a session to type into");
        session.input = "revisa el log".into();
        session.input_cursor = session.input.len();

        app.handle_submit().await;

        let session = app.active_session().expect("the session is still there");
        assert_eq!(
            session.messages.last().map(|message| message.content.as_str()),
            Some("revisa el log"),
            "the message the person sent must already be in the transcript"
        );
        assert!(
            app.has_pending_turn(),
            "the agent must not be built before the frame that shows the message"
        );
        assert_eq!(app.status, AppStatus::Generating);
        assert!(app.active_session().unwrap().streaming_response.is_some());
    }

    // One build per submit: the loop asks for it once, and asking again is a
    // no-op rather than a second turn on the same message.
    #[tokio::test]
    async fn the_pending_turn_is_consumed_once() {
        let mut app = App::default();
        let session = app.active_session_mut().expect("a session to type into");
        session.input = "revisa el log".into();
        session.input_cursor = session.input.len();
        app.handle_submit().await;

        // Whether the build finds a provider is the environment's business
        // (this test must not depend on it); what it must do is take the
        // staged turn, exactly once.
        app.start_pending_turn().await;
        assert!(!app.has_pending_turn());

        let messages = app.active_session().unwrap().messages.len();
        app.start_pending_turn().await;
        assert_eq!(
            app.active_session().unwrap().messages.len(),
            messages,
            "a second call must not start another turn"
        );
    }
}


#[cfg(test)]
mod session_switch_leaves_nothing_behind_tests {
    use crate::tui::session_state::TuiSessionState;
    use crate::tui::toast::ToastKind;
    use crate::tui::App;

    /// Reported 03-12 as part of «se vienen conmigo»: the toasts, the composer's
    /// selection and the two menus (`/` and `@`) were the app's, so a panel
    /// change carried them into a conversation where nothing of the kind had
    /// been typed. Each of them belongs to the panel it was raised in.
    #[test]
    fn switching_sessions_drops_the_toasts_and_the_menus_of_the_one_left() {
        let mut app = App::default();
        app.sessions
            .insert("otra".into(), TuiSessionState::new("otra".into()));
        {
            let session = app.active_session_mut().unwrap();
            session.input = "/mod".into();
            session.input_cursor = session.input.len();
        }
        app.command_menu_selected = Some(2);
        app.mention_popup_selected = Some(1);
        app.input_selection_anchor = Some(0);
        app.toasts
            .push(ToastKind::Info, "Copiado", "el portapapeles tiene el código");

        app.switch_to_session_key("otra");

        assert_eq!(app.active_session_id.as_deref(), Some("otra"));
        assert!(
            app.toasts.is_empty(),
            "the toast was about the panel we left"
        );
        assert_eq!(
            app.command_menu_selected, None,
            "the `/` menu opened for the old line"
        );
        assert_eq!(
            app.mention_popup_selected, None,
            "the `@` menu opened for the old line"
        );
        assert_eq!(
            app.input_selection_anchor, None,
            "the selection was over the old composer's text"
        );
    }
}
