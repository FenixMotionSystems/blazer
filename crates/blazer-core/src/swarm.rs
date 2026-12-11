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

impl SwarmContext {
    /// Persist the pre-redesign in-memory context without pretending to know
    /// the historical provider/model/prompt. Existing member records win, so
    /// calling this at every store lookup is safe and repairs partial imports.
    pub fn migrate_to_store(
        &self,
        store: &crate::swarm_store::SwarmStore,
    ) -> Result<usize, crate::swarm_store::SwarmStoreError> {
        use crate::swarm_store::{
            AgentLaunchSpec, LaunchGenerationConfig, MemberRecord,
            AGENT_LAUNCH_SPEC_SCHEMA_VERSION, LEGACY_UNKNOWN_RUNTIME_VALUE,
            MEMBER_RECORD_SCHEMA_VERSION,
        };

        let coordinator: crate::AgentSessionId = match self.coordinator_session_id.parse() {
            Ok(session_id) => session_id,
            Err(_) => return Ok(0),
        };
        let mut missing = Vec::new();
        let mut known_swarm = None;
        for member in &self.members {
            let Ok(session_id) = member.session_id.parse::<crate::AgentSessionId>() else {
                continue;
            };
            if let Some(record) = store.get_member(&session_id)? {
                known_swarm = known_swarm.or(record.swarm_id);
            } else {
                missing.push((session_id, member));
            }
        }
        if missing.is_empty() {
            return Ok(0);
        }

        let swarm_id = if let Some(swarm_id) = known_swarm {
            swarm_id
        } else {
            store.create_swarm(&coordinator)?.swarm_id
        };

        let now = chrono::Utc::now();
        let unknown = LEGACY_UNKNOWN_RUNTIME_VALUE.to_string();
        let session_store_path = crate::session::blazer_dir()
            .join("sessions")
            .join("subagent");
        let count = missing.len();
        for (session_id, member) in missing {
            let record = MemberRecord {
                schema_version: MEMBER_RECORD_SCHEMA_VERSION,
                session_id,
                swarm_id: Some(swarm_id.clone()),
                original_swarm_id: Some(swarm_id.clone()),
                coordinator_session_id: Some(coordinator.clone()),
                original_coordinator_session_id: Some(coordinator.clone()),
                state: member.status.as_lifecycle_status(),
                objective: member.objective.clone(),
                last_report: None,
                last_error: None,
                launch: AgentLaunchSpec {
                    schema_version: AGENT_LAUNCH_SPEC_SCHEMA_VERSION,
                    builtin_role: member.agent_type.clone(),
                    profile_name: None,
                    system_prompt: unknown.clone(),
                    system_prompt_version: unknown.clone(),
                    provider_id: unknown.clone(),
                    provider_kind: unknown.clone(),
                    api_format: unknown.clone(),
                    endpoint_identity: unknown.clone(),
                    model: unknown.clone(),
                    generation: LaunchGenerationConfig {
                        reasoning_effort: Some(unknown.clone()),
                        ..LaunchGenerationConfig::default()
                    },
                    tool_mode: blazer_common::llm::ToolMode::default(),
                    context_window_tokens: 0,
                    output_reserve_tokens: 0,
                    permission_mode: crate::PermissionMode::Swarm,
                    max_iterations: None,
                    tools_blocked: Vec::new(),
                    provenance: crate::AgentRuntimeProvenance::default(),
                    workspace_path: member.workspace.clone(),
                    session_store_path: session_store_path.clone(),
                    parent_session_id: Some(coordinator.clone()),
                    coordinator_session_id: Some(coordinator.clone()),
                    swarm_id: Some(swarm_id.clone()),
                },
                created_at: now,
                last_active_at: now,
                resume_count: 0,
                transition_history: Vec::new(),
            };
            store.save_member(&record)?;
        }
        Ok(count)
    }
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

    #[test]
    fn legacy_swarm_context_migrates_idempotently_with_unknown_runtime_fields() {
        let runtime = tempfile::TempDir::new().unwrap();
        let store = crate::swarm_store::SwarmStore::new(runtime.path()).unwrap();
        let coordinator = crate::AgentSessionId::new();
        let member = crate::AgentSessionId::new();
        let unrelated = store.create_swarm(&coordinator).unwrap();
        let context = SwarmContext {
            coordinator_session_id: coordinator.to_string(),
            members: vec![SwarmMember {
                session_id: member.to_string(),
                agent_type: "execute".into(),
                workspace: PathBuf::from("/legacy/workspace"),
                objective: "finish old work".into(),
                status: SwarmMemberStatus::Done,
            }],
        };

        assert_eq!(context.migrate_to_store(&store).unwrap(), 1);
        assert_eq!(context.migrate_to_store(&store).unwrap(), 0);
        let record = store.get_member(&member).unwrap().unwrap();
        assert_eq!(record.state, AgentLifecycleStatus::Idle);
        assert_eq!(record.launch.provider_id, "legacy_unknown");
        assert_eq!(record.launch.model, "legacy_unknown");
        assert_eq!(record.coordinator_session_id, Some(coordinator));
        assert!(record.swarm_id.is_some());
        assert_ne!(record.swarm_id.as_ref(), Some(&unrelated.swarm_id));
    }
}
