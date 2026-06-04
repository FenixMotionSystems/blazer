use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;
use tokio::sync::mpsc;

use blazer_common::llm::ImageAttachment;
use blazer_common::ChatMessage;
use blazer_core::protocol::HostMessage;

use super::models::{PendingApproval, PendingUserQuestion, StreamingResponse, ToolStub};

/// All state that belongs to one running (or paused) agent session in the TUI.
pub struct TuiSessionState {
    pub id: String,
    pub session: Option<blazer_core::SessionIndexEntry>,
    pub mode: String,
    pub messages: Vec<ChatMessage>,
    pub input: String,
    pub input_cursor: usize,
    pub input_history: Vec<String>,
    pub input_history_index: Option<usize>,
    pub input_draft: String,
    pub scroll_offset: usize,
    pub show_thinking: bool,
    pub pending_approvals: Vec<PendingApproval>,
    pub pending_user_question: Option<PendingUserQuestion>,
    pub streaming_response: Option<StreamingResponse>,
    pub collapsed_thinking: HashSet<String>,
    pub collapsed_tools: HashSet<String>,
    pub agent_host_tx: Option<mpsc::UnboundedSender<HostMessage>>,
    /// Gate shared with the current generation's event forwarder. Set to `false`
    /// when a generation is cancelled so the forwarder drops any trailing events
    /// (e.g. a ToolRequest emitted between Cancel and the agent actually aborting)
    /// that would otherwise flip status away from Ready and strand queued input.
    pub agent_run_active: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub denied_tool_ids: HashSet<String>,
    pub active_tool_catalog: BTreeMap<String, ToolStub>,
    pub tool_start_times: HashMap<String, Instant>,
    pub session_approved: HashSet<String>,
    pub pending_images: Vec<ImageAttachment>,
    pub is_agent_running: bool,
    pub suppress_next_empty_stream_warning: bool,

    /// True while a background tokio task is generating session title/preview.
    /// Prevents spawning duplicate metadata tasks for the same session.
    pub metadata_pending: bool,

    // Sub-agent tracking
    pub is_subagent: bool,
    pub sub_agent_name: Option<String>,
    pub spawned_at: Option<std::time::Instant>,
    pub current_tool_activity: Option<String>,
    pub agent_type_name: Option<String>,
    pub agent_errored: bool,
}

impl TuiSessionState {
    pub fn new(id: String) -> Self {
        Self {
            id,
            session: None,
            mode: "chat".into(),
            messages: vec![],
            input: String::new(),
            input_cursor: 0,
            input_history: vec![],
            input_history_index: None,
            input_draft: String::new(),
            scroll_offset: 0,
            show_thinking: true,
            pending_approvals: vec![],
            pending_user_question: None,
            streaming_response: None,
            collapsed_thinking: HashSet::new(),
            collapsed_tools: HashSet::new(),
            agent_host_tx: None,
            agent_run_active: None,
            denied_tool_ids: HashSet::new(),
            active_tool_catalog: BTreeMap::new(),
            tool_start_times: HashMap::new(),
            session_approved: HashSet::new(),
            pending_images: vec![],
            is_agent_running: false,
            suppress_next_empty_stream_warning: false,
            metadata_pending: false,
            is_subagent: false,
            sub_agent_name: None,
            spawned_at: None,
            current_tool_activity: None,
            agent_type_name: None,
            agent_errored: false,
        }
    }
}
