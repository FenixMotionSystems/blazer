use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::swarm_event::AgentLifecycleStatus;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmMemberStatus {
    Running,
    Done,
    Blocked,
    Crashed,
}

impl SwarmMemberStatus {
    /// Compatibility projection for the pre-redesign in-memory status. The
    /// operational state machine is intentionally unchanged in Task 1; new
    /// protocol and persistence code uses the typed lifecycle vocabulary.
    pub fn as_lifecycle_status(&self) -> AgentLifecycleStatus {
        match self {
            Self::Running => AgentLifecycleStatus::Running,
            Self::Done => AgentLifecycleStatus::Idle,
            Self::Blocked => AgentLifecycleStatus::WaitingCoordinator,
            Self::Crashed => AgentLifecycleStatus::Crashed,
        }
    }

    /// Project a persisted typed lifecycle state into the legacy in-memory
    /// view. The store remains authoritative; this is only a compatibility
    /// projection for callers that still render `SwarmContext`.
    pub fn from_lifecycle_status(status: &AgentLifecycleStatus) -> Self {
        match status {
            AgentLifecycleStatus::Running | AgentLifecycleStatus::Spawning => Self::Running,
            AgentLifecycleStatus::Idle | AgentLifecycleStatus::Completed => Self::Done,
            AgentLifecycleStatus::WaitingCoordinator | AgentLifecycleStatus::Paused => {
                Self::Blocked
            }
            AgentLifecycleStatus::Crashed | AgentLifecycleStatus::Failed => Self::Crashed,
            AgentLifecycleStatus::Closing | AgentLifecycleStatus::Closed => Self::Done,
            // Stopped by hand mid-work. The legacy view cannot say that — which
            // is why the typed state exists — and of the four readings it does
            // offer, "Done" is the one that claims work finished when it did
            // not. Same principle as `Unknown` below.
            AgentLifecycleStatus::ForceClosed => Self::Crashed,
            // A state this build does not recognise is not a success. The legacy
            // view has no "unknown", and of the four it offers, announcing the
            // member finished is the reading that loses information a user would
            // act on.
            AgentLifecycleStatus::Unknown(_) => Self::Blocked,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SwarmMember {
    pub session_id: String,
    pub agent_type: String,
    pub workspace: PathBuf,
    pub objective: String,
    pub status: SwarmMemberStatus,
}

impl SwarmMember {
    pub fn from_persisted(record: &crate::swarm_store::MemberRecord) -> Self {
        Self {
            session_id: record.session_id.to_string(),
            agent_type: record.launch.builtin_role.clone(),
            workspace: record.launch.workspace_path.clone(),
            objective: record.objective.clone(),
            status: SwarmMemberStatus::from_lifecycle_status(&record.state),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SwarmContext {
    pub coordinator_session_id: String,
    pub members: Vec<SwarmMember>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swarm_context_serde_roundtrip() {
        let ctx = SwarmContext {
            coordinator_session_id: "coord-123".into(),
            members: vec![SwarmMember {
                session_id: "sub-456".into(),
                agent_type: "execute".into(),
                workspace: PathBuf::from("/tmp/work"),
                objective: "Fix the bug".into(),
                status: SwarmMemberStatus::Running,
            }],
        };
        let json = serde_json::to_string(&ctx).unwrap();
        let back: SwarmContext = serde_json::from_str(&json).unwrap();
        assert_eq!(back.coordinator_session_id, "coord-123");
        assert_eq!(back.members[0].session_id, "sub-456");
        assert_eq!(back.members[0].status, SwarmMemberStatus::Running);
    }

    #[test]
    fn legacy_member_status_projects_to_typed_lifecycle_status() {
        assert_eq!(
            SwarmMemberStatus::Done.as_lifecycle_status(),
            AgentLifecycleStatus::Idle
        );
        assert_eq!(
            SwarmMemberStatus::Blocked.as_lifecycle_status(),
            AgentLifecycleStatus::WaitingCoordinator
        );
    }

    #[test]
    fn persisted_member_projects_to_legacy_swarm_view() {
        let session_id = crate::AgentSessionId::new();
        let record = crate::swarm_store::MemberRecord {
            schema_version: crate::swarm_store::MEMBER_RECORD_SCHEMA_VERSION,
            session_id: session_id.clone(),
            swarm_id: None,
            original_swarm_id: None,
            coordinator_session_id: None,
            original_coordinator_session_id: None,
            state: AgentLifecycleStatus::Idle,
            objective: "resume this work".into(),
            last_report: None,
            last_error: None,
            launch: crate::swarm_store::AgentLaunchSpec {
                builtin_role: "execute".into(),
                workspace_path: PathBuf::from("/workspace"),
                ..Default::default()
            },
            created_at: chrono::Utc::now(),
            last_active_at: chrono::Utc::now(),
            resume_count: 0,
            transition_history: Vec::new(),
        };
        let projected = SwarmMember::from_persisted(&record);
        assert_eq!(projected.session_id, session_id.to_string());
        assert_eq!(projected.workspace, PathBuf::from("/workspace"));
        assert_eq!(projected.status, SwarmMemberStatus::Done);
    }
}
