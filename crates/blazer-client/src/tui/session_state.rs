use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;
use tokio::sync::mpsc;

use blazer_common::llm::ImageAttachment;
use blazer_common::ChatMessage;
use blazer_core::protocol::HostMessage;

use super::models::{
    PendingApproval, PendingUserQuestion, StreamingResponse, ToolStub,
};
use blazer_common::protocol::ToolStatus;
use blazer_core::command_queue::CommandQueue;
use blazer_core::tools::SuperShellState;

/// All state that belongs to one running (or paused) agent session in the TUI.
pub struct TuiSessionState {
    pub id: String,
    pub session: Option<blazer_core::SessionIndexEntry>,
    /// The sessions folder this panel was opened from, when it is not the
    /// folder this process was launched in (`--resume` and the selector look
    /// in every known project). `None` means "this project's own folder", and
    /// then the paths are resolved when they are needed.
    pub store_dir: Option<std::path::PathBuf>,
    /// The project this panel was opened from, when it is not the one this
    /// process was launched in. Its memory, its `AGENTS.md` and the config
    /// folder its metadata goes to are that project's.
    pub workspace_dir: Option<std::path::PathBuf>,
    /// The owner lock on this session's directory. Held while this process
    /// has the session open or is running it; released when it is idle and
    /// the user has moved away. `None` for sessions this process does not own.
    pub owner_lock: Option<blazer_core::SessionOwnerLock>,
    /// Another process owns this session. It is shown and never written from
    /// here: sends are refused and the transcript is only read.
    pub read_only: bool,
    /// Who holds the lock when `read_only`, when that could be read.
    pub read_only_owner: Option<blazer_core::SessionOwnerInfo>,
    /// The computer a read-only session really runs on, when it is not this
    /// one: its copy was brought here from the server (`/take` moves it back).
    /// `None` for a session another window of this machine holds.
    pub remote_machine: Option<String>,
    /// Model and provider this session was left on. `None` only for a session
    /// that predates the pair; the loader fills those from the installation
    /// default and marks them pending.
    pub model: Option<String>,
    pub provider_id: Option<String>,
    /// The pair has not reached the transcript yet (new session, or an old one
    /// that took the default). The first turn writes it.
    pub model_pair_pending: bool,
    pub mode: String,
    /// Whether this session has already been told that `auto` is running
    /// without the jail (P5). The notice is worth one line, not one per turn.
    pub auto_jail_said: bool,
    pub messages: Vec<ChatMessage>,
    /// Where each of `messages` came from: the 1-based line of the entry that
    /// produced it, filled when the transcript is read back from the session
    /// file.
    ///
    /// It covers a prefix of `messages` (a message pushed afterwards — a
    /// notice, a card, a turn still streaming — has no line yet) and it is what
    /// `/rewind` cuts by: the screen and the file do not hold the same things,
    /// and two messages that say the same words are still two different lines.
    pub message_lines: Vec<u64>,
    pub input: String,
    pub input_cursor: usize,
    /// Last rendered width available to this session's input text, excluding the prompt prefix.
    pub input_available_width: usize,
    pub input_history: Vec<String>,
    /// Whether this session has already merged `history.jsonl` into
    /// `input_history`. Read once per session: the file holds what this
    /// project asked on earlier runs, and re-reading it on every ↑ would throw
    /// away where the arrows are.
    pub disk_history_loaded: bool,
    pub input_history_index: Option<usize>,
    pub input_draft: String,
    /// Ctrl+R: the incremental search over `input_history`, while it is open.
    /// `None` = the composer is a composer.
    pub history_search: Option<crate::tui::app_input::HistorySearch>,
    /// Undo/redo for THIS session's composer, as (text, cursor). Per session so
    /// Ctrl+Z in one session can never bring back text typed in another.
    pub undo_stack: Vec<(String, usize)>,
    pub redo_stack: Vec<(String, usize)>,
    /// Real token counts reported by the provider for THIS session's last
    /// response. The App-global twins are display-only and are reset on every
    /// session switch, so a swarm member's real numbers used to be thrown away
    /// the moment they arrived for a non-viewed pane — which is why a member's
    /// header could only ever say "ctx est" (reported live 2026-09-12).
    pub last_input_tokens: u64,
    pub last_output_tokens: u64,
    pub last_response_tokens_used: usize,
    /// Whether the counts above are an ESTIMATE rather than a figure the
    /// provider reported. Set when a compaction lands (`tokens_after` is what
    /// the next call will read, estimated — lote 260) and cleared the moment a
    /// real count arrives; the bar paints a «~» while it holds.
    pub context_counts_are_estimate: bool,
    pub scroll_offset: usize,
    /// `max_scroll` from the last frame that rendered THIS session. The
    /// follow-the-stream check ("was I at the bottom before the transcript
    /// grew?") needs the previous total for the same session; reading it from
    /// the app-global `scroll_area` breaks the moment a frame draws more than
    /// one chat, which is every frame of the swarm grid.
    pub last_max_scroll: usize,
    pub show_thinking: bool,
    /// Whether commits made by this session's `git` tool carry the Blazer
    /// co-author line. On unless the person turns it off in `/tools`; the
    /// answer is saved with the session (`SessionEntry::Coauthor`), so a
    /// reopened session is signed the way it was left.
    pub coauthor: bool,
    /// This session's browser and computer-use doors (lote 110). Born shut,
    /// `/tools` flips them, and nothing is written down: closing the session
    /// forgets them, and the next one — or the same one reopened — starts
    /// shut. Deliberately not on disk: one process runs several sessions and
    /// a switch belongs to the one you are in.
    pub session_tools: blazer_core::tools::SessionTools,
    /// The near-miss order whose suggestion the last Enter answered (lote 222,
    /// punto 8). The same line submitted again goes to the model as typed; any
    /// other line — a real order, a message, anything — forgets it. Runtime
    /// only: a reopened session suggests from scratch.
    pub near_miss_answered: Option<String>,
    /// Environment variables this conversation has already let the agent
    /// borrow through the jail: an `env_request` card answered «Sí», or
    /// «Siempre» (which also writes the name to the client config, so the
    /// next conversation starts with that door open). Per session like
    /// `session_tools`: one process runs several conversations and a grant
    /// belongs to the one that asked.
    pub jail_env_pass: std::collections::BTreeSet<String>,
    /// This conversation's browser window, if it ever opened one. Kept here —
    /// not in the agent, which is built per message — so a browsing task
    /// survives from one message to the next; it ends when the agent closes the
    /// browser or when the conversation does, and that is when this slot drops
    /// (decision of 11-12, question 24.4).
    pub browser_session: blazer_core::tools::BrowserSlot,
    pub pending_approvals: Vec<PendingApproval>,
    pub pending_user_question: Option<PendingUserQuestion>,
    pub streaming_response: Option<StreamingResponse>,
    pub collapsed_thinking: HashSet<String>,
    pub collapsed_tools: HashSet<String>,
    pub collapsed_compaction: HashSet<String>,
    pub agent_host_tx: Option<mpsc::UnboundedSender<HostMessage>>,
    /// For a sub-agent: the conversation it was launched in. Its panel outlives
    /// `/new`, which changes the conversation and not the panel key.
    pub launched_in_conversation: Option<String>,
    /// Gate shared with the current generation's event forwarder. Set to `false`
    /// when a generation is cancelled so the forwarder drops any trailing events
    /// (e.g. a ToolRequest emitted between Cancel and the agent actually aborting)
    /// that would otherwise flip status away from Ready and strand queued input.
    pub agent_run_active: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub denied_tool_ids: HashSet<String>,
    pub active_tool_catalog: BTreeMap<String, ToolStub>,
    pub tool_start_times: HashMap<String, Instant>,
    /// When each tool last completed successfully — drives the brief green
    /// flash on the ✓ icon (render/animation). Pruned on insert.
    pub tool_completed_at: HashMap<String, Instant>,
    pub session_approved: HashSet<String>,
    pub pending_images: Vec<ImageAttachment>,
    /// Documents the person attached with `@`: their text travels inside the
    /// message (see `blazer_core::citations`), and the `[File N]` marker in the
    /// input says where in the sentence each one was named.
    pub pending_citations: Vec<blazer_core::citations::Citation>,
    /// Messages of the person's waiting for the model while it works — the
    /// same box the web uses. A reminder goes here and into the visible queue;
    /// the agent takes it at the next pause between calls and reports each
    /// delivery by id, which is when the TUI paints it in the chat.
    pub injection_box: std::sync::Arc<blazer_core::injection_box::InjectionBox>,
    /// The orders and messages waiting for THIS session's agent, in delivery
    /// order. The queue is the session's, not the app's: a message left while
    /// one agent works is that agent's, and it must not show up in another
    /// panel's composer nor be handed to another agent ("si dejo encolado algo,
    /// se viene conmigo", 03-12).
    pub command_queue: CommandQueue,
    pub is_agent_running: bool,
    pub suppress_next_empty_stream_warning: bool,

    // The margin (`/btw`)
    /// This panel is a margin: a fork of another conversation that is thrown
    /// away when the person goes back, never listed and never saved.
    pub is_btw: bool,
    /// The panel key of the conversation the margin was copied from.
    pub btw_parent: Option<String>,

    // Sub-agent tracking
    pub is_subagent: bool,
    /// The session that spawned this sub-agent (V1-a). Sub-agent cards are scoped
    /// to their parent so they don't bleed into other/new sessions.
    pub parent_session_id: Option<String>,
    pub sub_agent_name: Option<String>,
    /// Las palabras con las que el coordinador encargó el trabajo, para leerlas
    /// al lado del nombre — «Vega · persistencia» (lote 226).
    pub sub_agent_label: Option<String>,
    pub spawned_at: Option<std::time::Instant>,
    /// Set once when the sub-agent finishes, so the card's elapsed time freezes
    /// instead of ticking forever (V1b). `None` while still running.
    pub completed_at: Option<std::time::Instant>,
    pub current_tool_activity: Option<String>,
    pub agent_type_name: Option<String>,
    pub agent_errored: bool,
    /// When compaction started — the render loop shows a spinner while this is Some.
    pub compacting_since: Option<std::time::Instant>,
    /// Until when the turn is waiting out a provider's `Retry-After`. The bar
    /// counts it down; it expires on its own, so nothing has to clear it.
    pub provider_wait_until: Option<std::time::Instant>,
    /// The session's todo list, as last reported by the agent.
    ///
    /// The tools have written this to disk since May and no screen ever showed
    /// it: you could not tell what the agent was working on without reading a
    /// tool result out of the transcript. The strip above the input renders it.
    pub todos: Vec<blazer_core::todo::TodoItem>,
    /// True while a sub-agent/swarm member's turn is in flight, from its spawn
    /// (or any bridge activity: chunks, tool events, questions — a live-idle
    /// member woken by an injection emits those before any text chunk) until
    /// ResponseComplete/Error or an explicit swarm_close. Drives the swarm
    /// panel visibility heuristic; deliberately separate from
    /// `is_agent_running`, which feeds main-session behaviors (Esc-cancel
    /// wipes, session-picker spinners) that must not apply to members.
    pub sub_agent_turn_active: bool,
    /// A wakeable durable event arrived while this session was busy. The host
    /// rechecks the mailbox after the turn finishes instead of cancelling it.
    pub mailbox_wake_pending: bool,
    /// Notes a tool left for this session's next turn, queued because the
    /// agent that owned the tool has been torn down since (a SuperShell waiting
    /// for input, a watch pattern matching). The TUI builds a new agent per
    /// turn, so the channel such a tool holds is dead by the time it asks for
    /// one: the words travel here instead, and go in on the runtime channel
    /// before that turn's first call.
    pub pending_runtime_notes: Vec<String>,
    /// The sessions this one has already been told about in the
    /// shared-worktree notice (encargo 272): the note to the model repeats
    /// only when a different session appears, not on every turn.
    pub shared_folder_noted: HashSet<String>,
    /// The last SuperShell state each shell was TOLD to this session's agent,
    /// per shell id: down its live channel while it ran, or in
    /// `pending_runtime_notes` for its next turn. The blocker detector fires
    /// again for as long as a prompt does not change, so the state is what says
    /// whether there is anything new to say (03-12).
    pub shell_states_told: HashMap<String, SuperShellState>,
    /// The last SuperShell state each shell was SHOWN to the person in this
    /// session's transcript, per shell id. Kept apart from `shell_states_told`:
    /// a notice the running agent already got on its channel is not painted in
    /// the conversation, and the person still has to see it once when the turn
    /// ends with the shell waiting.
    pub shell_states_shown: HashMap<String, SuperShellState>,
    /// Authoritative lifecycle projection for swarm UI labels.
    pub swarm_lifecycle: Option<blazer_core::AgentLifecycleStatus>,
    pub swarm_lifecycle_reason: Option<String>,
    /// Ctrl+S parked the composer here: one slot per session, so what is set
    /// aside in one conversation never appears in another. `None` = nothing
    /// parked. See `app_stash`.
    pub stashed_draft: Option<StashedDraft>,
}

/// The message Ctrl+S set aside, whole: the text, where the cursor was, the
/// files pasted beside it and the citations it carries.
///
/// It is what the composer had, so putting it back is a plain assignment and
/// the person finds the message exactly as it was — the picture still
/// attached, the cursor still in the word they were fixing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashedDraft {
    pub input: String,
    pub input_cursor: usize,
    pub pending_images: Vec<blazer_common::llm::ImageAttachment>,
    pub pending_citations: Vec<blazer_core::citations::Citation>,
}

impl TuiSessionState {
    /// Whether a paid generation of this session waits for the person. It never
    /// enters `pending_approvals` (its card is queued apart), so whoever reports
    /// «waiting for permission» has to ask here too.
    pub fn generation_waits(&self) -> bool {
        self.streaming_response.as_ref().is_some_and(|stream| {
            stream.tool_results.iter().any(|tool| {
                matches!(tool.status, ToolStatus::AwaitingApproval)
                    && super::app_generation_queue::is_generation_tool(&tool.tool_name)
            })
        })
    }

    /// Cómo se llama a este miembro en un panel, un título o una tarjeta: el
    /// nombre y, cuando el encargo traía etiqueta, la etiqueta al lado —
    /// «Vega · persistencia» (lote 226).
    pub fn member_title(&self) -> Option<String> {
        let name = self.sub_agent_name.as_deref()?;
        Some(blazer_core::subagent_name::member_title(
            name,
            self.sub_agent_label.as_deref(),
        ))
    }

    pub fn new(id: String) -> Self {
        Self {
            id,
            session: None,
            store_dir: None,
            workspace_dir: None,
            owner_lock: None,
            read_only: false,
            read_only_owner: None,
            remote_machine: None,
            model: None,
            provider_id: None,
            model_pair_pending: false,
            mode: super::session_mode::DEFAULT_SESSION_MODE.into(),
            auto_jail_said: false,
            messages: vec![],
            message_lines: Vec::new(),
            input: String::new(),
            input_cursor: 0,
            input_available_width: 0,
            input_history: vec![],
            disk_history_loaded: false,
            input_history_index: None,
            input_draft: String::new(),
            history_search: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_input_tokens: 0,
            last_output_tokens: 0,
            last_response_tokens_used: 0,
            context_counts_are_estimate: false,
            // Born pinned to the bottom. An empty transcript has max_scroll 0,
            // so this is identical to 0 for the main session — but a sub-agent
            // session is created with its whole prompt already in it, and
            // starting at row 0 left it showing the prompt forever while the
            // answer streamed off-screen (reported live 2026-09-12).
            scroll_offset: usize::MAX,
            last_max_scroll: 0,
            show_thinking: true,
            coauthor: true,
            session_tools: blazer_core::tools::SessionTools::CLOSED,
            near_miss_answered: None,
            jail_env_pass: std::collections::BTreeSet::new(),
            browser_session: Default::default(),
            pending_approvals: vec![],
            pending_user_question: None,
            streaming_response: None,
            collapsed_thinking: HashSet::new(),
            collapsed_tools: HashSet::new(),
            collapsed_compaction: HashSet::new(),
            agent_host_tx: None,
            launched_in_conversation: None,
            agent_run_active: None,
            denied_tool_ids: HashSet::new(),
            active_tool_catalog: BTreeMap::new(),
            tool_start_times: HashMap::new(),
            tool_completed_at: HashMap::new(),
            session_approved: HashSet::new(),
            pending_images: vec![],
            pending_citations: vec![],
            injection_box: std::sync::Arc::new(blazer_core::injection_box::InjectionBox::default()),
            command_queue: CommandQueue::new(),
            is_agent_running: false,
            suppress_next_empty_stream_warning: false,
            is_btw: false,
            btw_parent: None,
            is_subagent: false,
            parent_session_id: None,
            sub_agent_name: None,
            sub_agent_label: None,
            spawned_at: None,
            completed_at: None,
            current_tool_activity: None,
            agent_type_name: None,
            agent_errored: false,
            compacting_since: None,
            provider_wait_until: None,
            todos: Vec::new(),
            sub_agent_turn_active: false,
            mailbox_wake_pending: false,
            pending_runtime_notes: Vec::new(),
            shared_folder_noted: HashSet::new(),
            shell_states_told: HashMap::new(),
            shell_states_shown: HashMap::new(),
            swarm_lifecycle: None,
            swarm_lifecycle_reason: None,
            stashed_draft: None,
        }
    }

    /// Elapsed-time label for the sub-agent card. Freezes at `completed_at` once
    /// the agent is done; otherwise ticks live from `spawned_at`. (V1b)
    pub fn elapsed_label(&self) -> String {
        let Some(start) = self.spawned_at else {
            return String::new();
        };
        let done = !self.is_agent_running && self.streaming_response.is_none();
        let secs = if done {
            self.completed_at
                .map(|c| c.saturating_duration_since(start).as_secs())
                .unwrap_or_else(|| start.elapsed().as_secs())
        } else {
            start.elapsed().as_secs()
        };
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::TuiSessionState;
    use std::time::{Duration, Instant};

    #[test]
    fn elapsed_label_freezes_when_done() {
        let mut s = TuiSessionState::new("x".into());
        let now = Instant::now();
        // spawned 2m5s ago, completed 5s ago → frozen elapsed = 120s = "2m 0s".
        s.spawned_at = now.checked_sub(Duration::from_secs(125));
        s.completed_at = now.checked_sub(Duration::from_secs(5));
        s.is_agent_running = false; // streaming_response is None by default
        assert_eq!(s.elapsed_label(), "2m 0s");
    }

    #[test]
    fn elapsed_label_running_ticks_live() {
        let mut s = TuiSessionState::new("x".into());
        s.spawned_at = Some(Instant::now());
        s.completed_at = Instant::now().checked_sub(Duration::from_secs(999));
        s.is_agent_running = true; // running → live (ignores completed_at), near 0
        assert!(s.elapsed_label().starts_with("0m"));
    }
}
