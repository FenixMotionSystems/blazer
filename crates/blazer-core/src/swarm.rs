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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SwarmMember {
    pub session_id: String,
    pub agent_type: String,
    pub workspace: PathBuf,
    pub objective: String,
    pub status: SwarmMemberStatus,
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
}
