use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmMemberStatus {
    Running,
    Done,
    Blocked,
    Crashed,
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
}
