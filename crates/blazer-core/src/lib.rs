#![allow(ambiguous_glob_reexports)]

pub mod agent;
pub mod agent_def_file;
pub mod agent_profile;
pub mod away_summary;
pub mod btw;
pub mod citations;
pub mod command_queue;
pub mod compaction;
pub mod context;
pub mod context_metrics;
pub mod diff;
pub mod handshake;
pub mod hooks;
pub mod host;
pub mod lsp;
pub mod protocol;
pub mod recap;
pub mod review;
pub mod reviewer;
pub mod session;
pub mod session_owner;
pub mod session_take;
pub mod shared_folder;
pub mod snapshot;
pub mod subagent;
pub mod subagent_name;
pub mod swarm;
pub use swarm::*;
pub mod swarm_event;
pub use swarm_event::*;
pub mod swarm_mailbox;
pub use swarm_mailbox::*;
pub mod swarm_store;
pub use swarm_store::*;
pub mod swarm_runtime;
pub use swarm_runtime::{MailboxHub, MailboxWake, SendOutcome, WakeSignal, WakeSubscription};
pub mod swarm_registry;
pub use swarm_registry::discover_persisted_swarms;
pub mod peer_sessions;
pub use peer_sessions::{
    process_registry, PeerHome, PeerMessage, PeerRegistration, PeerSend, PeerSession, PeerSessions,
    PeerState, RemoteInbound, PEER_KIND,
};
pub mod skill_proposals;
pub mod todo;
pub mod tool_output_log;
pub mod tools;
pub mod workspace_change_hook;
pub mod wire;
pub mod worktree;

#[cfg(test)]
pub(crate) mod repo_docs;
#[cfg(test)]
pub(crate) mod test_support;

#[cfg(feature = "mock")]
pub mod mock;

pub use agent::*;
pub use agent_def_file::*;
pub use agent_profile::*;
pub use away_summary::*;
pub use blazer_common::llm;
pub use command_queue::*;
pub use compaction::*;
pub use compaction::{
    emergency_compact_entries, emergency_compact_history, micro_compact_entries,
    micro_compact_history,
};
pub use context::*;
pub use context_metrics::*;
pub use context_metrics::{
    auto_compaction_fits, check_compaction_level, compaction_level_for, CompactionLadder,
    CompactionLevel, CompactionThresholds, AUTO_PCT, EMERGENCY_PCT, MICRO_PCT,
};
pub use diff::*;
pub use handshake::*;
pub use hooks::*;
pub use host::*;
pub use protocol::*;
pub use session::*;
pub use session_owner::*;
pub use session_take::*;
pub use snapshot::*;
pub use subagent::*;
pub use todo::*;
pub use tool_output_log::{
    append_tool_output, cleanup_session as cleanup_tool_output_session, enforce_session_cap,
    output_dir as tool_output_dir, write_tool_output, SESSION_OUTPUT_CAP_BYTES,
};
pub use tools::*;
pub use workspace_change_hook::*;
pub use worktree::*;

/// Largest prefix of `s` no longer than `max_bytes` that ends on a UTF-8 char
/// boundary. Use instead of `&s[..max_bytes]` for any text that may contain
/// multi-byte characters — slicing mid-character panics and aborts the process
/// (e.g. a 3-byte `—` in tool output).
pub fn char_safe_prefix(s: &str, max_bytes: usize) -> &str {
    let mut end = s.len().min(max_bytes);
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub mod injection_box;
pub mod session_manager;
pub use session_manager::{AgentHandle, SessionManager};

pub mod user_hooks;
pub use user_hooks::UserConfigurableHook;

/// Whether this build carries the connectors (`blazer-extras`, the `extras`
/// feature). Without them the connectors show as unavailable and their tools
/// are never offered.
pub const EXTRAS_COMPILED: bool = cfg!(feature = "extras");

/// What one of Blazer's own connectors found where it runs — the key, the file
/// or the helper binaries — or the places that were looked at and came back
/// empty (decisions of 11-12, questions 26.1 and 26.4).
///
/// `None` for a name that is not one of them, and for a build without extras:
/// there is no connector to ask.
#[cfg(feature = "extras")]
pub fn connector_found(id: &str) -> Option<blazer_common::connectors::ConnectorFound> {
    blazer_extras::presence::found(id)
}

/// What one of Blazer's own connectors found where it runs. A build without
/// extras has none of them, so there is nothing to report.
#[cfg(not(feature = "extras"))]
pub fn connector_found(_id: &str) -> Option<blazer_common::connectors::ConnectorFound> {
    None
}
