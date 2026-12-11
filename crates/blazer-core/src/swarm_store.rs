use crate::session::blazer_dir;
use crate::{
    AgentLifecycleStatus, AgentRuntimeProvenance, AgentSessionId, CoordinatorRequestId,
    OwnershipGeneration, PermissionMode, ResolvedAgentRuntime, SwarmId,
};
use blazer_common::llm::ToolMode;
use chrono::{DateTime, Duration, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

pub const SWARM_STORE_SCHEMA_VERSION: u32 = 1;
pub const SWARM_RECORD_SCHEMA_VERSION: u32 = 1;
pub const MEMBER_RECORD_SCHEMA_VERSION: u32 = 1;
pub const AGENT_LAUNCH_SPEC_SCHEMA_VERSION: u32 = 2;
pub const LEASE_SCHEMA_VERSION: u32 = 1;
pub const ASK_RECORD_SCHEMA_VERSION: u32 = 1;
pub const LEGACY_UNKNOWN_RUNTIME_VALUE: &str = "legacy_unknown";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacySidecarMigrationReport {
    pub migrated: usize,
    pub skipped: usize,
    pub damaged: Vec<String>,
    pub already_completed: bool,
}

#[derive(Serialize, Deserialize)]
struct LegacySidecarMigrationMarker {
    version: u32,
    source_root: PathBuf,
    completed_at: DateTime<Utc>,
    report: LegacySidecarMigrationReport,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum SwarmStatus {
    #[default]
    Active,
    Closing,
    Closed,
    Unknown(String),
}

impl SwarmStatus {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Active => "active",
            Self::Closing => "closing",
            Self::Closed => "closed",
            Self::Unknown(value) => value,
        }
    }
}

impl fmt::Display for SwarmStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Serialize for SwarmStatus {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SwarmStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "active" => Self::Active,
            "closing" => Self::Closing,
            "closed" => Self::Closed,
            _ => Self::Unknown(value),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LaunchGenerationConfig {
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub top_k: Option<u32>,
    #[serde(default)]
    pub presence_penalty: Option<f32>,
    #[serde(default)]
    pub min_p: Option<f32>,
    #[serde(default)]
    pub enable_thinking: Option<bool>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentLaunchSpec {
    #[serde(default = "default_launch_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub builtin_role: String,
    #[serde(default)]
    pub profile_name: Option<String>,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub system_prompt_version: String,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub provider_kind: String,
    #[serde(default)]
    pub api_format: String,
    #[serde(default)]
    pub endpoint_identity: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub generation: LaunchGenerationConfig,
    #[serde(default)]
    pub tool_mode: ToolMode,
    #[serde(default)]
    pub context_window_tokens: usize,
    #[serde(default)]
    pub output_reserve_tokens: usize,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    /// The step ceiling this agent was launched under. Absent or zero (a record
    /// from before the decision of 10-12) means none.
    #[serde(default)]
    pub max_iterations: Option<usize>,
    #[serde(default)]
    pub tools_blocked: Vec<String>,
    #[serde(default)]
    pub provenance: AgentRuntimeProvenance,
    #[serde(default)]
    pub workspace_path: PathBuf,
    #[serde(default)]
    pub session_store_path: PathBuf,
    #[serde(default)]
    pub parent_session_id: Option<AgentSessionId>,
    #[serde(default)]
    pub coordinator_session_id: Option<AgentSessionId>,
    #[serde(default)]
    pub swarm_id: Option<SwarmId>,
}

impl Default for AgentLaunchSpec {
    fn default() -> Self {
        Self {
            schema_version: AGENT_LAUNCH_SPEC_SCHEMA_VERSION,
            builtin_role: String::new(),
            profile_name: None,
            system_prompt: String::new(),
            system_prompt_version: String::new(),
            provider_id: String::new(),
            provider_kind: String::new(),
            api_format: String::new(),
            endpoint_identity: String::new(),
            model: String::new(),
            generation: LaunchGenerationConfig::default(),
            tool_mode: ToolMode::default(),
            context_window_tokens: 0,
            output_reserve_tokens: 0,
            permission_mode: PermissionMode::default(),
            max_iterations: None,
            tools_blocked: Vec::new(),
            provenance: AgentRuntimeProvenance::default(),
            workspace_path: PathBuf::new(),
            session_store_path: PathBuf::new(),
            parent_session_id: None,
            coordinator_session_id: None,
            swarm_id: None,
        }
    }
}

impl AgentLaunchSpec {
    /// Rehydrate the secret-free, operational part of a persisted launch spec.
    /// Provider credentials remain host-owned and are looked up by provider ID
    /// when the member is resumed.
    pub fn resolved_runtime(&self) -> ResolvedAgentRuntime {
        ResolvedAgentRuntime {
            provider_id: self.provider_id.clone(),
            model: self.model.clone(),
            generation: crate::GenerationConfig {
                temperature: self.generation.temperature,
                top_p: self.generation.top_p,
                top_k: self.generation.top_k,
                presence_penalty: self.generation.presence_penalty,
                min_p: self.generation.min_p,
                enable_thinking: self.generation.enable_thinking,
                reasoning_effort: self.generation.reasoning_effort.clone(),
            },
            system_prompt: self.system_prompt.clone(),
            // A record written before the field became optional carries `0` for
            // "nobody set one"; zero steps is not a ceiling, it is a form left
            // half-filled.
            max_iterations: self.max_iterations.filter(|steps| *steps > 0),
            permission_mode: self.permission_mode.clone(),
            tools_blocked: self.tools_blocked.clone(),
            tool_mode: self.tool_mode,
            context_window_tokens: self.context_window_tokens,
            output_reserve_tokens: self.output_reserve_tokens,
            provenance: self.provenance.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleTransition {
    #[serde(default)]
    pub from: Option<AgentLifecycleStatus>,
    pub to: AgentLifecycleStatus,
    #[serde(default)]
    pub reason: Option<String>,
    pub at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmRecord {
    #[serde(default = "default_swarm_schema_version")]
    pub schema_version: u32,
    pub swarm_id: SwarmId,
    pub coordinator_session_id: AgentSessionId,
    #[serde(default)]
    pub status: SwarmStatus,
    #[serde(default)]
    pub member_ids: Vec<AgentSessionId>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default = "default_contract_version")]
    pub contract_version: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemberRecord {
    #[serde(default = "default_member_schema_version")]
    pub schema_version: u32,
    pub session_id: AgentSessionId,
    #[serde(default)]
    pub swarm_id: Option<SwarmId>,
    #[serde(default)]
    pub original_swarm_id: Option<SwarmId>,
    #[serde(default)]
    pub coordinator_session_id: Option<AgentSessionId>,
    #[serde(default)]
    pub original_coordinator_session_id: Option<AgentSessionId>,
    pub state: AgentLifecycleStatus,
    #[serde(default)]
    pub objective: String,
    #[serde(default)]
    pub last_report: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    pub launch: AgentLaunchSpec,
    pub created_at: DateTime<Utc>,
    pub last_active_at: DateTime<Utc>,
    #[serde(default)]
    pub resume_count: u32,
    #[serde(default)]
    pub transition_history: Vec<LifecycleTransition>,
}

impl MemberRecord {
    /// A live-looking state from a previous process is recoverable as a crash.
    /// Idle, paused, waiting, completed, failed, and closed records retain their
    /// semantic state and are not rewritten as crashes during catalog loading.
    pub fn should_reconstruct_as_crashed(&self) -> bool {
        matches!(
            self.state,
            AgentLifecycleStatus::Spawning
                | AgentLifecycleStatus::Running
                | AgentLifecycleStatus::Closing
        )
    }
}

pub type PersistedMemberState = AgentLifecycleStatus;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskStatus {
    Open,
    Answered,
    Closed,
}

/// One durable child→coordinator question. Persisted so an unanswered ask
/// survives either process restarting; the coordinator's `swarm_reply`
/// resolves the exact request, and `swarm_close` closes the ones it owns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersistedAsk {
    #[serde(default = "default_ask_schema_version")]
    pub schema_version: u32,
    pub request_id: CoordinatorRequestId,
    pub child_session_id: AgentSessionId,
    pub swarm_id: Option<SwarmId>,
    pub coordinator_session_id: AgentSessionId,
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub allow_freeform: bool,
    #[serde(default)]
    pub context: Option<String>,
    pub status: AskStatus,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub answered_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub closed_reason: Option<String>,
}

impl PersistedAsk {
    pub fn is_open(&self) -> bool {
        self.status == AskStatus::Open
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveAskResult {
    Resolved,
    AlreadyResolved,
    NotFound,
    AlreadyClosed,
}

fn default_ask_schema_version() -> u32 {
    ASK_RECORD_SCHEMA_VERSION
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmScope {
    CurrentSwarm(SwarmId),
    /// Every team this session is attached to: the ones it coordinates AND
    /// the ones it merely belongs to. This is "what can I address".
    CurrentSession(AgentSessionId),
    /// Only the teams this session runs. Narrower than `CurrentSession` on
    /// purpose: a session that is a worker on somebody else's team is
    /// attached to it but does not coordinate it.
    CoordinatedBy(AgentSessionId),
    All,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SwarmFilter {
    pub status: Option<SwarmStatus>,
    pub provider_id: Option<String>,
    /// Alias accepted by callers that use the tool-level `provider` name.
    pub provider: Option<String>,
    pub model: Option<String>,
    pub profile: Option<String>,
    pub workspace: Option<PathBuf>,
    pub include_closed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseIdentity {
    pub host_instance_id: String,
    pub pid: u32,
    pub process_start_marker: String,
}

impl LeaseIdentity {
    pub fn new(
        host_instance_id: impl Into<String>,
        pid: u32,
        process_start_marker: impl Into<String>,
    ) -> Self {
        Self {
            host_instance_id: host_instance_id.into(),
            pid,
            process_start_marker: process_start_marker.into(),
        }
    }

    pub fn for_current_process() -> Self {
        let pid = std::process::id();
        // Not `$HOSTNAME`: zsh — the default shell on macOS — never sets it, so
        // every lease written from a zsh launch said "unknown-host" and no
        // second process on the same machine could tell it was the same box.
        // `machine_hostname` asks the OS. A lease written before this fix keeps
        // its old `host_instance_id`; it is not this process's, so it is left
        // to expire instead of being released, which is what a takeover
        // already handles.
        let host = blazer_common::client_identity::machine_hostname()
            .unwrap_or_else(|| "unknown-host".to_string());
        let start_marker = process_start_marker(pid);
        Self::new(host, pid, start_marker)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseOwnerMetadata {
    pub host_instance_id: String,
    pub pid: u32,
    pub process_start_marker: String,
    pub coordinator_session_id: AgentSessionId,
    pub swarm_id: SwarmId,
    pub generation: OwnershipGeneration,
    pub heartbeat_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipLease {
    #[serde(default = "default_lease_schema_version")]
    pub schema_version: u32,
    pub host_instance_id: String,
    pub pid: u32,
    pub process_start_marker: String,
    pub coordinator_session_id: AgentSessionId,
    pub swarm_id: SwarmId,
    pub generation: OwnershipGeneration,
    pub heartbeat_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub previous_owner: Option<LeaseOwnerMetadata>,
    #[serde(default)]
    pub takeover_at: Option<DateTime<Utc>>,
}

impl OwnershipLease {
    fn owner_metadata(&self) -> LeaseOwnerMetadata {
        LeaseOwnerMetadata {
            host_instance_id: self.host_instance_id.clone(),
            pid: self.pid,
            process_start_marker: self.process_start_marker.clone(),
            coordinator_session_id: self.coordinator_session_id.clone(),
            swarm_id: self.swarm_id.clone(),
            generation: self.generation,
            heartbeat_at: self.heartbeat_at,
            expires_at: self.expires_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaseAcquireResult {
    Acquired(OwnershipLease),
    /// Someone is holding this member and is still heartbeating. No claim can
    /// displace them, explicit or otherwise.
    AlreadyOwned {
        owner: LeaseOwnerMetadata,
    },
    /// A previous owner is recorded but has gone quiet, and it never released
    /// the member. Ownership lasts until it is given up, so this is *not* a
    /// free member: claiming it needs [`SwarmStore::takeover_lease`].
    ///
    /// A quiet lease is weak evidence of a dead owner. A long reasoning call, a
    /// paused turn or a suspended machine all stop the heartbeat while the
    /// process is perfectly alive, and treating that as abandonment lets two
    /// coordinators drive one conversation — the thing the lease exists to stop.
    StaleOwner {
        owner: LeaseOwnerMetadata,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaseHeartbeatResult {
    /// Boxed because the lease dwarfs the other variants, and this value is
    /// returned on every heartbeat of every member: the enum would otherwise
    /// cost its largest variant on each one.
    Renewed(Box<OwnershipLease>),
    StaleGeneration {
        current: OwnershipGeneration,
    },
    NotFound,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaseReleaseResult {
    Released,
    AlreadyReleased,
    StaleGeneration { current: OwnershipGeneration },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaseCleanupResult {
    Cleaned,
    AlreadyCleaned,
    NotExpired,
    StaleGeneration { current: OwnershipGeneration },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseAudit {
    pub previous_owner: LeaseOwnerMetadata,
    pub new_owner: LeaseOwnerMetadata,
    pub at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct LeaseGenerationRecord {
    #[serde(default = "default_lease_schema_version")]
    schema_version: u32,
    generation: OwnershipGeneration,
}

pub trait StoreClock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

pub use StoreClock as Clock;

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl StoreClock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

#[derive(Clone, Debug)]
pub struct ManualClock {
    now: Arc<Mutex<DateTime<Utc>>>,
}

impl ManualClock {
    pub fn new(now: DateTime<Utc>) -> Self {
        Self {
            now: Arc::new(Mutex::new(now)),
        }
    }

    pub fn advance(&self, duration: Duration) {
        let mut now = self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *now = now
            .checked_add_signed(duration)
            .expect("manual clock overflow");
    }

    pub fn set(&self, now: DateTime<Utc>) {
        *self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = now;
    }
}

impl StoreClock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// What one [`SwarmStore::prune_closed`] pass removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub members: usize,
    pub swarms: usize,
    pub asks: usize,
}

impl PruneReport {
    pub fn is_empty(&self) -> bool {
        self.members == 0 && self.swarms == 0 && self.asks == 0
    }
}

/// What a listing could read, plus what it could not.
///
/// One unreadable file must never hide its healthy siblings: at startup that
/// leaves a coordinator blind to every team it owns because of a single
/// unrelated record. Dropping it in silence is worse than the crash, though —
/// an unreadable member record may still be a running process nobody can now
/// see — so the damage travels with the result, and throwing it away has to be
/// something the caller does on purpose.
#[derive(Clone, Debug)]
pub struct SwarmListing<T> {
    records: Vec<T>,
    damaged: Vec<DamagedRecord>,
}

impl<T> SwarmListing<T> {
    fn new(records: Vec<T>, damaged: Vec<DamagedRecord>) -> Self {
        Self { records, damaged }
    }

    pub fn records(&self) -> &[T] {
        &self.records
    }

    /// Records that were skipped. Empty on a healthy store.
    pub fn damaged(&self) -> &[DamagedRecord] {
        &self.damaged
    }

    pub fn is_intact(&self) -> bool {
        self.damaged.is_empty()
    }

    pub fn into_parts(self) -> (Vec<T>, Vec<DamagedRecord>) {
        (self.records, self.damaged)
    }

    /// Keep the records and discard the damage report. Only for callers that
    /// have somewhere else to surface it, or genuinely nothing to do with it.
    pub fn into_records(self) -> Vec<T> {
        self.records
    }
}

impl<T> Default for SwarmListing<T> {
    fn default() -> Self {
        Self::new(Vec::new(), Vec::new())
    }
}

/// A record a listing could not use, and what happened to it.
#[derive(Clone, Debug)]
pub struct DamagedRecord {
    /// `"swarms"`, `"members"` or `"leases"`.
    pub kind: &'static str,
    /// Where the record was when the listing found it.
    pub path: PathBuf,
    /// Where it was moved for inspection — when it was moved at all.
    pub quarantine_path: Option<PathBuf>,
    pub reason: DamageReason,
}

impl DamagedRecord {
    /// The id the file name carries: a swarm id or a member session id.
    pub fn record_id(&self) -> Option<&str> {
        self.path.file_stem().and_then(|stem| stem.to_str())
    }
}

impl fmt::Display for DamagedRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} record {} skipped: {}",
            self.kind,
            self.record_id().unwrap_or("<unnamed>"),
            self.reason
        )?;
        if let Some(quarantine_path) = self.quarantine_path.as_ref() {
            write!(formatter, " (moved to {})", quarantine_path.display())?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub enum DamageReason {
    /// The file did not parse into a record. It has been quarantined.
    Unreadable(String),
    /// Written by a newer Blazer than this one, and therefore left untouched:
    /// quarantining it would take a live team away from the process that owns
    /// it.
    NewerSchema { found: u32, supported: u32 },
}

impl fmt::Display for DamageReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(reason) => write!(formatter, "unreadable ({reason})"),
            Self::NewerSchema { found, supported } => write!(
                formatter,
                "schema {found} is newer than the supported {supported}"
            ),
        }
    }
}

/// How a single-record failure is handled while reading many records.
enum ListingFailure {
    /// Not damage. The file went away between listing the directory and
    /// reading it, which two processes listing at once do to each other every
    /// time one of them quarantines a bad record.
    Vanished,
    /// Damage: report it and keep reading the rest.
    Skip {
        quarantine_path: Option<PathBuf>,
        reason: DamageReason,
    },
    /// Not about one record — the store itself is not trustworthy. Stop.
    Fatal(SwarmStoreError),
}

fn classify_listing_failure(error: SwarmStoreError) -> ListingFailure {
    match error {
        SwarmStoreError::Io(error) if error.kind() == io::ErrorKind::NotFound => {
            ListingFailure::Vanished
        }
        SwarmStoreError::CorruptRecord {
            quarantine_path,
            reason,
            ..
        } => ListingFailure::Skip {
            quarantine_path: Some(quarantine_path),
            reason: DamageReason::Unreadable(reason),
        },
        // Quarantining the file is what failed; the record is still unusable.
        SwarmStoreError::Json(error) => ListingFailure::Skip {
            quarantine_path: None,
            reason: DamageReason::Unreadable(error.to_string()),
        },
        SwarmStoreError::UnsupportedSchema {
            found, supported, ..
        } => ListingFailure::Skip {
            quarantine_path: None,
            reason: DamageReason::NewerSchema { found, supported },
        },
        other => ListingFailure::Fatal(other),
    }
}

#[derive(Debug)]
pub enum SwarmStoreError {
    Io(io::Error),
    Json(serde_json::Error),
    InvalidIdentifier {
        field: &'static str,
        value: String,
    },
    UnsafeLayout {
        path: PathBuf,
        reason: String,
    },
    CorruptRecord {
        path: PathBuf,
        quarantine_path: PathBuf,
        reason: String,
    },
    UnsupportedSchema {
        path: PathBuf,
        found: u32,
        supported: u32,
    },
    NotFound {
        kind: &'static str,
        id: String,
    },
    InvalidLeaseDuration,
    GenerationOverflow,
    AskConflict {
        request_id: String,
        detail: String,
    },
    InvalidTransition {
        from: String,
        to: String,
    },
}

impl fmt::Display for SwarmStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "swarm store I/O error: {error}"),
            Self::Json(error) => write!(formatter, "swarm store JSON error: {error}"),
            Self::InvalidIdentifier { field, value } => {
                write!(formatter, "invalid {field} identifier: {value:?}")
            }
            Self::UnsafeLayout { path, reason } => {
                write!(
                    formatter,
                    "unsafe swarm store layout at {}: {reason}",
                    path.display()
                )
            }
            Self::CorruptRecord {
                path,
                quarantine_path,
                reason,
            } => write!(
                formatter,
                "corrupt swarm record at {} (quarantined as {}): {reason}",
                path.display(),
                quarantine_path.display()
            ),
            Self::UnsupportedSchema {
                path,
                found,
                supported,
            } => write!(
                formatter,
                "unsupported swarm record schema {found} at {} (supported through {supported})",
                path.display()
            ),
            Self::NotFound { kind, id } => write!(formatter, "{kind} {id} was not found"),
            Self::InvalidLeaseDuration => write!(formatter, "lease duration must be positive"),
            Self::GenerationOverflow => write!(formatter, "ownership generation overflowed"),
            Self::AskConflict { request_id, detail } => {
                write!(formatter, "ask {request_id}: {detail}")
            }
            Self::InvalidTransition { from, to } => write!(
                formatter,
                "invalid member lifecycle transition {from} → {to}"
            ),
        }
    }
}

impl std::error::Error for SwarmStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for SwarmStoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for SwarmStoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[derive(Clone)]
pub struct SwarmStore {
    runtime_root: PathBuf,
    clock: Arc<dyn StoreClock>,
    identity: LeaseIdentity,
}

#[derive(Deserialize)]
struct LegacySubagentSidecar {
    #[serde(default)]
    agent_type: Option<String>,
    #[serde(default)]
    objective: Option<String>,
}

fn read_legacy_sidecar(path: &Path) -> Result<LegacySubagentSidecar, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("agent.json is not a regular file".into());
    }
    let file = File::open(path).map_err(|error| error.to_string())?;
    serde_json::from_reader(file).map_err(|error| error.to_string())
}

fn read_legacy_session_start(path: &Path) -> Option<(PathBuf, DateTime<Utc>)> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let entries = crate::session::load_entries_from_path(path).ok()?;
    entries.into_iter().find_map(|entry| match entry {
        crate::session::SessionEntry::SessionStart {
            project_dir, ts, ..
        } => {
            let workspace = project_dir.map(PathBuf::from).unwrap_or_default();
            let created_at = DateTime::parse_from_rfc3339(&ts).ok()?.with_timezone(&Utc);
            Some((workspace, created_at))
        }
        _ => None,
    })
}

impl fmt::Debug for SwarmStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SwarmStore")
            .field("runtime_root", &self.runtime_root)
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

impl SwarmStore {
    pub fn new(path: impl AsRef<Path>) -> Result<Self, SwarmStoreError> {
        Self::new_in_dir(path)
    }

    pub fn new_in_dir(path: impl AsRef<Path>) -> Result<Self, SwarmStoreError> {
        Self::with_clock_and_identity(
            path,
            Arc::new(SystemClock),
            LeaseIdentity::for_current_process(),
        )
    }

    pub fn for_default() -> Result<Self, SwarmStoreError> {
        Self::new_in_dir(blazer_dir().join("swarm-runtime"))
    }

    pub fn with_clock_and_identity(
        path: impl AsRef<Path>,
        clock: Arc<dyn StoreClock>,
        identity: LeaseIdentity,
    ) -> Result<Self, SwarmStoreError> {
        let requested_root = path.as_ref().to_path_buf();
        ensure_directory_tree_durable(&requested_root)?;
        let runtime_root = fs::canonicalize(&requested_root)?;
        let metadata = fs::symlink_metadata(&runtime_root)?;
        if !metadata.is_dir() {
            return Err(unsafe_layout(
                &runtime_root,
                "runtime root is not a directory",
            ));
        }
        let store = Self {
            runtime_root,
            clock,
            identity,
        };
        store.ensure_layout()?;
        Ok(store)
    }

    pub fn runtime_root(&self) -> &Path {
        &self.runtime_root
    }

    pub fn identity(&self) -> &LeaseIdentity {
        &self.identity
    }

    /// Import the pre-runtime `sessions/subagent/<uuid>/agent.json` catalog.
    ///
    /// This is a one-window, versioned migration. Only metadata present in the
    /// sidecar/transcript is copied; provider, model, prompt and effort are
    /// explicitly marked `legacy_unknown` so resume code cannot silently use a
    /// current parent configuration as if it were the historical one.
    pub fn migrate_legacy_subagent_sidecars(
        &self,
        legacy_root: &Path,
    ) -> Result<LegacySidecarMigrationReport, SwarmStoreError> {
        const VERSION: u32 = 1;
        let migrations =
            ensure_child_directory(&self.runtime_root, "migrations", &self.runtime_root)?;
        let marker_path = migrations.join(format!("legacy-subagent-sidecars-v{VERSION}.json"));
        if path_exists(&marker_path)? {
            let metadata = fs::symlink_metadata(&marker_path)?;
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(unsafe_layout(
                    &marker_path,
                    "migration marker is not a regular file",
                ));
            }
            let marker: LegacySidecarMigrationMarker =
                serde_json::from_reader(File::open(&marker_path)?)?;
            let mut report = marker.report;
            report.already_completed = true;
            return Ok(report);
        }
        let source_metadata = match fs::symlink_metadata(legacy_root) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(LegacySidecarMigrationReport::default());
            }
            Err(error) => return Err(error.into()),
        };
        if source_metadata.file_type().is_symlink() || !source_metadata.is_dir() {
            return Err(unsafe_layout(
                legacy_root,
                "legacy sidecar root is not a regular directory",
            ));
        }

        let mut report = LegacySidecarMigrationReport::default();
        let mut directories = Vec::new();
        for entry in fs::read_dir(legacy_root)? {
            let entry = entry?;
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                report.skipped += 1;
                continue;
            }
            directories.push(path);
        }
        directories.sort();

        for directory in directories {
            let Some(raw_id) = directory.file_name().and_then(|name| name.to_str()) else {
                report.skipped += 1;
                continue;
            };
            let session_id: AgentSessionId = match raw_id.parse() {
                Ok(session_id) => session_id,
                Err(_) => {
                    report.skipped += 1;
                    continue;
                }
            };
            if self.get_member(&session_id)?.is_some() {
                report.skipped += 1;
                continue;
            }

            let sidecar_path = directory.join("agent.json");
            let sidecar = match read_legacy_sidecar(&sidecar_path) {
                Ok(sidecar) => sidecar,
                Err(reason) => {
                    report.damaged.push(format!("{raw_id}: {reason}"));
                    continue;
                }
            };
            let (workspace_path, created_at) =
                read_legacy_session_start(&directory.join("conversation.jsonl"))
                    .unwrap_or_else(|| (PathBuf::new(), self.clock.now()));
            let now = self.clock.now();
            let unknown = LEGACY_UNKNOWN_RUNTIME_VALUE.to_string();
            let record = MemberRecord {
                schema_version: MEMBER_RECORD_SCHEMA_VERSION,
                session_id: session_id.clone(),
                swarm_id: None,
                original_swarm_id: None,
                coordinator_session_id: None,
                original_coordinator_session_id: None,
                state: AgentLifecycleStatus::Unknown(unknown.clone()),
                objective: sidecar.objective.unwrap_or_default(),
                last_report: None,
                last_error: None,
                launch: AgentLaunchSpec {
                    schema_version: AGENT_LAUNCH_SPEC_SCHEMA_VERSION,
                    builtin_role: sidecar.agent_type.unwrap_or_else(|| unknown.clone()),
                    profile_name: None,
                    system_prompt: unknown.clone(),
                    system_prompt_version: unknown.clone(),
                    provider_id: unknown.clone(),
                    provider_kind: unknown.clone(),
                    api_format: unknown.clone(),
                    endpoint_identity: unknown.clone(),
                    model: unknown.clone(),
                    generation: LaunchGenerationConfig {
                        reasoning_effort: Some(unknown),
                        ..LaunchGenerationConfig::default()
                    },
                    tool_mode: ToolMode::default(),
                    context_window_tokens: 0,
                    output_reserve_tokens: 0,
                    permission_mode: PermissionMode::default(),
                    max_iterations: None,
                    tools_blocked: Vec::new(),
                    provenance: AgentRuntimeProvenance::default(),
                    workspace_path,
                    session_store_path: legacy_root.to_path_buf(),
                    parent_session_id: None,
                    coordinator_session_id: None,
                    swarm_id: None,
                },
                created_at,
                last_active_at: now,
                resume_count: 0,
                transition_history: Vec::new(),
            };
            self.save_member(&record)?;
            report.migrated += 1;
        }

        let marker = LegacySidecarMigrationMarker {
            version: VERSION,
            source_root: legacy_root.to_path_buf(),
            completed_at: self.clock.now(),
            report: report.clone(),
        };
        write_json_atomic(&marker_path, &marker)?;
        Ok(report)
    }

    pub fn save_swarm(&self, record: &SwarmRecord) -> Result<(), SwarmStoreError> {
        self.ensure_layout()?;
        validate_swarm_record(record)?;
        let mut record = record.clone();
        record.schema_version = SWARM_RECORD_SCHEMA_VERSION;
        let path = self.swarms_dir().join(format!("{}.json", record.swarm_id));
        write_json_atomic(&path, &record)
    }

    pub fn get_swarm(&self, swarm_id: &SwarmId) -> Result<Option<SwarmRecord>, SwarmStoreError> {
        self.ensure_layout()?;
        validate_swarm_id("swarm_id", swarm_id)?;
        let path = self.swarms_dir().join(format!("{swarm_id}.json"));
        if !path_exists(&path)? {
            return Ok(None);
        }
        let mut record: SwarmRecord =
            self.read_record(&path, RecordKind::Swarms, SWARM_RECORD_SCHEMA_VERSION)?;
        record.schema_version = SWARM_RECORD_SCHEMA_VERSION;
        Ok(Some(record))
    }

    pub fn list_swarms(
        &self,
        scope: SwarmScope,
        filter: &SwarmFilter,
    ) -> Result<SwarmListing<SwarmRecord>, SwarmStoreError> {
        self.ensure_layout()?;
        let mut damaged = Vec::new();
        let candidates: Vec<SwarmRecord> = self.read_all(
            RecordKind::Swarms,
            SWARM_RECORD_SCHEMA_VERSION,
            &mut damaged,
        )?;

        // Members are read at most once for the whole listing, and only if a
        // swarm actually needs them. Reading them per swarm was
        // O(swarms x members) file reads and reported the same broken member
        // once per swarm; reading them up front made a coordinator listing its
        // own teams — the common call — pay for every member on the host.
        let mut members: Option<Vec<MemberRecord>> = None;

        let mut records = Vec::new();
        for mut record in candidates {
            record.schema_version = SWARM_RECORD_SCHEMA_VERSION;
            if !filter.matches_swarm(&record) {
                continue;
            }
            let in_scope_directly = scope_matches_directly(&record, &scope);
            let consults_members = filter.requires_member_match()
                || (!in_scope_directly
                    && matches!(
                        scope,
                        SwarmScope::CurrentSession(_) | SwarmScope::CoordinatedBy(_)
                    ));
            if consults_members && members.is_none() {
                let (loaded, member_damage) = self.list_members()?.into_parts();
                damaged.extend(member_damage);
                members = Some(loaded);
            }
            let known_members = members.as_deref().unwrap_or_default();

            if !in_scope_directly && !scope_matches_through_members(&record, &scope, known_members)
            {
                continue;
            }
            if filter.requires_member_match()
                && !known_members.iter().any(|member| {
                    member.swarm_id.as_ref() == Some(&record.swarm_id)
                        && filter.matches_member(member)
                })
            {
                continue;
            }
            records.push(record);
        }
        records.sort_by(|left, right| left.swarm_id.cmp(&right.swarm_id));
        Ok(SwarmListing::new(records, damaged))
    }

    /// Create a fresh swarm owned by `coordinator_session_id`.
    pub fn create_swarm(
        &self,
        coordinator_session_id: &AgentSessionId,
    ) -> Result<SwarmRecord, SwarmStoreError> {
        validate_session_id("coordinator_session_id", coordinator_session_id)?;
        let now = self.clock.now();
        let record = SwarmRecord {
            schema_version: SWARM_RECORD_SCHEMA_VERSION,
            swarm_id: SwarmId::new(),
            coordinator_session_id: coordinator_session_id.clone(),
            status: SwarmStatus::Active,
            member_ids: Vec::new(),
            created_at: now,
            updated_at: now,
            contract_version: 0,
        };
        self.save_swarm(&record)?;
        Ok(record)
    }

    /// Atomically move one member into another swarm. The member's single
    /// `swarm_id` is rewritten in one file write, so no member is ever owned
    /// by two live teams. `original_swarm_id` and `original_coordinator`
    /// are preserved for audit. Errors (missing member/target) leave the
    /// member exactly where it was.
    pub fn move_member(
        &self,
        member_id: &AgentSessionId,
        target_swarm_id: &SwarmId,
    ) -> Result<MemberRecord, SwarmStoreError> {
        validate_session_id("member_id", member_id)?;
        let mut member = self
            .get_member(member_id)?
            .ok_or_else(|| SwarmStoreError::NotFound {
                kind: "member",
                id: member_id.to_string(),
            })?;
        let target = self
            .get_swarm(target_swarm_id)?
            .ok_or_else(|| SwarmStoreError::NotFound {
                kind: "swarm",
                id: target_swarm_id.to_string(),
            })?;
        if target.status == SwarmStatus::Closed {
            return Err(SwarmStoreError::InvalidIdentifier {
                field: "target swarm",
                value: target_swarm_id.to_string(),
            });
        }
        let previous_swarm = member.swarm_id.clone();
        if member.original_swarm_id.is_none() {
            member.original_swarm_id = member.swarm_id.clone();
        }
        if member.original_coordinator_session_id.is_none() {
            member.original_coordinator_session_id = member.coordinator_session_id.clone();
        }
        member.swarm_id = Some(target_swarm_id.clone());
        // A move that left the member reporting to its old coordinator would
        // be cosmetic: its completions would still go to the team it left.
        member.coordinator_session_id = Some(target.coordinator_session_id.clone());
        member.last_active_at = self.clock.now();
        // The old team's roster is pruned FIRST, and `save_member` adds the
        // member to the new one. A crash between the two writes leaves the
        // member in the old swarm by its own record — the authority — with one
        // name missing from a roster the member records can rebuild. The other
        // order would leave two teams naming it at once, which is the single
        // state this operation exists to prevent.
        if let Some(previous) = previous_swarm.filter(|id| id != target_swarm_id) {
            if let Some(mut old) = self.get_swarm(&previous)? {
                old.member_ids.retain(|id| id != member_id);
                old.updated_at = self.clock.now();
                self.save_swarm(&old)?;
            }
        }
        self.save_member(&member)?;
        Ok(member)
    }

    /// Merge `source` into `target`: every member of the source swarm becomes
    /// a member of the target, then the source swarm is recorded `Closed`.
    /// Validation happens before any write, so a missing/invalid target leaves
    /// both swarms untouched. Member records are the ownership authority: each
    /// carries exactly one `swarm_id`, so no member is ever in two live teams.
    pub fn merge_swarms(
        &self,
        source_swarm_id: &SwarmId,
        target_swarm_id: &SwarmId,
    ) -> Result<usize, SwarmStoreError> {
        if source_swarm_id == target_swarm_id {
            return Err(SwarmStoreError::InvalidIdentifier {
                field: "swarm merge",
                value: "source and target are the same swarm".into(),
            });
        }
        let source = self
            .get_swarm(source_swarm_id)?
            .ok_or_else(|| SwarmStoreError::NotFound {
                kind: "swarm",
                id: source_swarm_id.to_string(),
            })?;
        let target = self
            .get_swarm(target_swarm_id)?
            .ok_or_else(|| SwarmStoreError::NotFound {
                kind: "swarm",
                id: target_swarm_id.to_string(),
            })?;
        if source.status == SwarmStatus::Closed || target.status == SwarmStatus::Closed {
            return Err(SwarmStoreError::InvalidIdentifier {
                field: "swarm merge",
                value: "a closed swarm cannot merge".into(),
            });
        }
        let (members, _damaged) = self.members_for_swarm(source_swarm_id)?.into_parts();
        let mut moved = 0usize;
        for member in members {
            self.move_member(&member.session_id, target_swarm_id)?;
            moved += 1;
        }
        // The source is closed AFTER every member moved.
        let mut source = source;
        source.status = SwarmStatus::Closed;
        source.updated_at = self.clock.now();
        let mut target = target;
        target.updated_at = self.clock.now();
        self.save_swarm(&source)?;
        self.save_swarm(&target)?;
        Ok(moved)
    }

    /// Drop records for work that finished longer ago than `older_than`.
    ///
    /// Bounded and observable: it only ever considers TERMINAL records — a
    /// closed member, a swarm whose catalog entry says closed, a resolved ask
    /// — and it reports what it removed. Anything running, idle, paused or
    /// waiting is untouched however old it looks, because "old" is not
    /// "finished": a member can sit idle for days and still be somebody's
    /// worker.
    ///
    /// Session history is not touched at all. This prunes the runtime's own
    /// bookkeeping, not the record of what was said.
    pub fn prune_closed(&self, older_than: Duration) -> Result<PruneReport, SwarmStoreError> {
        self.ensure_layout()?;
        let cutoff = self.clock.now() - older_than;
        let mut report = PruneReport::default();

        let (members, _damaged) = self.list_members()?.into_parts();
        // A member that is still on a live swarm's roster stays, whatever its
        // own state says: the roster is what `swarm_list` counts.
        let (swarms, _swarm_damage) = self
            .list_swarms(
                SwarmScope::All,
                &SwarmFilter {
                    include_closed: true,
                    ..Default::default()
                },
            )?
            .into_parts();
        let live_rosters: std::collections::HashSet<AgentSessionId> = swarms
            .iter()
            .filter(|swarm| swarm.status != SwarmStatus::Closed)
            .flat_map(|swarm| swarm.member_ids.iter().cloned())
            .collect();

        for member in &members {
            let terminal = matches!(
                member.state,
                AgentLifecycleStatus::Closed
                    | AgentLifecycleStatus::ForceClosed
                    | AgentLifecycleStatus::Completed
                    | AgentLifecycleStatus::Failed
            );
            if !terminal || member.last_active_at > cutoff {
                continue;
            }
            if live_rosters.contains(&member.session_id) {
                continue;
            }
            let path = self
                .members_dir()
                .join(format!("{}.json", member.session_id));
            if fs::remove_file(&path).is_ok() {
                report.members += 1;
            }
        }

        for swarm in &swarms {
            if swarm.status != SwarmStatus::Closed || swarm.updated_at > cutoff {
                continue;
            }
            // A closed swarm whose members are still on disk stays readable:
            // dropping the catalog entry first would orphan them.
            let still_has_members = members
                .iter()
                .any(|member| member.swarm_id.as_ref() == Some(&swarm.swarm_id));
            if still_has_members {
                continue;
            }
            let path = self.swarms_dir().join(format!("{}.json", swarm.swarm_id));
            if fs::remove_file(&path).is_ok() {
                report.swarms += 1;
            }
        }

        let mut ask_damage = Vec::new();
        let asks: Vec<PersistedAsk> =
            self.read_all(RecordKind::Asks, ASK_RECORD_SCHEMA_VERSION, &mut ask_damage)?;
        for ask in &asks {
            if ask.status == AskStatus::Open {
                continue;
            }
            let settled = ask.answered_at.unwrap_or(ask.created_at);
            if settled > cutoff {
                continue;
            }
            let path = self.asks_dir().join(format!("{}.json", ask.request_id));
            if fs::remove_file(&path).is_ok() {
                report.asks += 1;
            }
        }

        Ok(report)
    }

    pub fn save_member(&self, record: &MemberRecord) -> Result<(), SwarmStoreError> {
        self.ensure_layout()?;
        validate_member_record(record)?;
        let mut record = record.clone();
        record.schema_version = MEMBER_RECORD_SCHEMA_VERSION;
        record.launch.schema_version = AGENT_LAUNCH_SPEC_SCHEMA_VERSION;
        let path = self
            .members_dir()
            .join(format!("{}.json", record.session_id));
        write_json_atomic(&path, &record)?;

        if let Some(swarm_id) = record.swarm_id.as_ref() {
            if let Some(mut swarm) = self.get_swarm(swarm_id)? {
                if !swarm.member_ids.contains(&record.session_id) {
                    swarm.member_ids.push(record.session_id.clone());
                }
                swarm.updated_at = self.clock.now();
                self.save_swarm(&swarm)?;
            }
        }
        Ok(())
    }

    pub fn get_member(
        &self,
        session_id: &AgentSessionId,
    ) -> Result<Option<MemberRecord>, SwarmStoreError> {
        self.ensure_layout()?;
        validate_session_id("session_id", session_id)?;
        let path = self.members_dir().join(format!("{session_id}.json"));
        if !path_exists(&path)? {
            return Ok(None);
        }
        let mut record: MemberRecord =
            self.read_record(&path, RecordKind::Members, MEMBER_RECORD_SCHEMA_VERSION)?;
        record.schema_version = MEMBER_RECORD_SCHEMA_VERSION;
        record.launch.schema_version = AGENT_LAUNCH_SPEC_SCHEMA_VERSION;
        Ok(Some(record))
    }

    pub fn list_members(&self) -> Result<SwarmListing<MemberRecord>, SwarmStoreError> {
        self.ensure_layout()?;
        let mut damaged = Vec::new();
        let mut records: Vec<MemberRecord> = self.read_all(
            RecordKind::Members,
            MEMBER_RECORD_SCHEMA_VERSION,
            &mut damaged,
        )?;
        for record in &mut records {
            record.schema_version = MEMBER_RECORD_SCHEMA_VERSION;
            record.launch.schema_version = AGENT_LAUNCH_SPEC_SCHEMA_VERSION;
        }
        records.sort_by(|left, right| left.session_id.cmp(&right.session_id));
        Ok(SwarmListing::new(records, damaged))
    }

    /// Damage from members of *other* swarms is reported here too: an
    /// unreadable record no longer says which swarm it belonged to.
    pub fn members_for_swarm(
        &self,
        swarm_id: &SwarmId,
    ) -> Result<SwarmListing<MemberRecord>, SwarmStoreError> {
        validate_swarm_id("swarm_id", swarm_id)?;
        let (members, damaged) = self.list_members()?.into_parts();
        Ok(SwarmListing::new(
            members
                .into_iter()
                .filter(|member| member.swarm_id.as_ref() == Some(swarm_id))
                .collect(),
            damaged,
        ))
    }

    pub fn members_for_session(
        &self,
        session_id: &AgentSessionId,
    ) -> Result<SwarmListing<MemberRecord>, SwarmStoreError> {
        validate_session_id("session_id", session_id)?;
        let (members, damaged) = self.list_members()?.into_parts();
        Ok(SwarmListing::new(
            members
                .into_iter()
                .filter(|member| {
                    member.coordinator_session_id.as_ref() == Some(session_id)
                        || member.original_coordinator_session_id.as_ref() == Some(session_id)
                        || &member.session_id == session_id
                })
                .collect(),
            damaged,
        ))
    }

    pub fn transition_member(
        &self,
        session_id: &AgentSessionId,
        state: AgentLifecycleStatus,
        reason: Option<String>,
    ) -> Result<MemberRecord, SwarmStoreError> {
        let mut member = self
            .get_member(session_id)?
            .ok_or_else(|| SwarmStoreError::NotFound {
                kind: "member",
                id: session_id.to_string(),
            })?;
        validate_lifecycle_transition(&member.state, &state)?;
        let now = self.clock.now();
        member.transition_history.push(LifecycleTransition {
            from: Some(member.state.clone()),
            to: state.clone(),
            reason,
            at: now,
        });
        member.state = state;
        member.last_active_at = now;
        member.schema_version = MEMBER_RECORD_SCHEMA_VERSION;
        self.save_member(&member)?;
        Ok(member)
    }

    // ---------------------------------------------------------------------
    // Durable child→coordinator questions
    // ---------------------------------------------------------------------

    pub fn save_ask(&self, record: &PersistedAsk) -> Result<(), SwarmStoreError> {
        self.ensure_layout()?;
        validate_request_id("request_id", &record.request_id)?;
        validate_session_id("child_session_id", &record.child_session_id)?;
        validate_session_id("coordinator_session_id", &record.coordinator_session_id)?;
        let mut record = record.clone();
        record.schema_version = ASK_RECORD_SCHEMA_VERSION;
        let path = self.asks_dir().join(format!("{}.json", record.request_id));
        write_json_atomic(&path, &record)?;
        Ok(())
    }

    pub fn get_ask(
        &self,
        request_id: &CoordinatorRequestId,
    ) -> Result<Option<PersistedAsk>, SwarmStoreError> {
        self.ensure_layout()?;
        validate_request_id("request_id", request_id)?;
        let path = self.asks_dir().join(format!("{request_id}.json"));
        if !path_exists(&path)? {
            return Ok(None);
        }
        let mut record: PersistedAsk =
            self.read_record(&path, RecordKind::Asks, ASK_RECORD_SCHEMA_VERSION)?;
        record.schema_version = ASK_RECORD_SCHEMA_VERSION;
        Ok(Some(record))
    }

    /// Every ask a coordinator can still answer, newest first. A restarted
    /// coordinator finds its open questions here even after the in-process
    /// waiters are gone.
    pub fn open_asks_for_coordinator(
        &self,
        coordinator_session_id: &AgentSessionId,
    ) -> Result<Vec<PersistedAsk>, SwarmStoreError> {
        self.ensure_layout()?;
        let mut damaged = Vec::new();
        let mut asks: Vec<PersistedAsk> =
            self.read_all(RecordKind::Asks, ASK_RECORD_SCHEMA_VERSION, &mut damaged)?;
        asks.retain(|ask| ask.is_open() && ask.coordinator_session_id == *coordinator_session_id);
        asks.sort_by_key(|ask| std::cmp::Reverse(ask.created_at));
        Ok(asks)
    }

    /// Record the coordinator's answer for one open ask. Duplicate replies are
    /// idempotent: the same answer re-applied is `AlreadyResolved` (not an
    /// error); a different answer to a resolved ask is an error; a closed ask
    /// rejects any answer.
    pub fn resolve_ask(
        &self,
        request_id: &CoordinatorRequestId,
        answer: &str,
    ) -> Result<ResolveAskResult, SwarmStoreError> {
        let Some(mut ask) = self.get_ask(request_id)? else {
            return Ok(ResolveAskResult::NotFound);
        };
        match ask.status {
            AskStatus::Answered => {
                if ask.answer.as_deref() == Some(answer) {
                    Ok(ResolveAskResult::AlreadyResolved)
                } else {
                    Err(SwarmStoreError::AskConflict {
                        request_id: request_id.to_string(),
                        detail: "ask already answered with a different answer".into(),
                    })
                }
            }
            AskStatus::Closed => Ok(ResolveAskResult::AlreadyClosed),
            AskStatus::Open => {
                ask.status = AskStatus::Answered;
                ask.answer = Some(answer.to_string());
                ask.answered_at = Some(self.clock.now());
                self.save_ask(&ask)?;
                Ok(ResolveAskResult::Resolved)
            }
        }
    }

    /// Close every open ask of one member (`swarm_close`). Returns the closed
    /// ask records so the caller can notify their waiters and the member.
    pub fn close_open_asks_for_child(
        &self,
        child_session_id: &AgentSessionId,
        reason: &str,
    ) -> Result<Vec<PersistedAsk>, SwarmStoreError> {
        self.ensure_layout()?;
        let mut damaged = Vec::new();
        let mut asks: Vec<PersistedAsk> =
            self.read_all(RecordKind::Asks, ASK_RECORD_SCHEMA_VERSION, &mut damaged)?;
        let mut closed = Vec::new();
        for ask in &mut asks {
            if ask.child_session_id == *child_session_id && ask.is_open() {
                ask.status = AskStatus::Closed;
                ask.closed_reason = Some(reason.to_string());
                ask.answered_at = Some(self.clock.now());
                self.save_ask(ask)?;
                closed.push(ask.clone());
            }
        }
        Ok(closed)
    }

    /// Take ownership of a member that nobody owns.
    ///
    /// Ownership ends when it is *released*, not when a clock runs out, so a
    /// recorded owner blocks this call whether or not its lease has gone quiet.
    /// Reclaiming a quiet owner is [`Self::takeover_lease`], deliberately a
    /// different call: claiming someone else's member is always an explicit act.
    pub fn acquire_lease(
        &self,
        member_id: &AgentSessionId,
        coordinator_session_id: &AgentSessionId,
        swarm_id: &SwarmId,
        ttl: Duration,
    ) -> Result<LeaseAcquireResult, SwarmStoreError> {
        self.acquire_lease_inner(
            member_id,
            coordinator_session_id,
            swarm_id,
            ttl,
            Claim::Acquire,
        )
    }

    /// Reclaim a member whose owner has gone quiet without releasing it — a
    /// crashed coordinator, or one that vanished with the session.
    ///
    /// Still refuses an owner that is heartbeating: expiry is the precondition
    /// for a claim, so this can rescue an abandoned member but never steal a
    /// live one.
    pub fn takeover_lease(
        &self,
        member_id: &AgentSessionId,
        coordinator_session_id: &AgentSessionId,
        swarm_id: &SwarmId,
        ttl: Duration,
    ) -> Result<LeaseAcquireResult, SwarmStoreError> {
        self.acquire_lease_inner(
            member_id,
            coordinator_session_id,
            swarm_id,
            ttl,
            Claim::Takeover,
        )
    }

    pub fn read_lease(
        &self,
        member_id: &AgentSessionId,
    ) -> Result<Option<OwnershipLease>, SwarmStoreError> {
        let lock = self.lock_lease(member_id)?;
        let lease = self.read_lease_locked(&lock.owner_path)?;
        drop(lock);
        Ok(lease)
    }

    pub fn heartbeat(
        &self,
        member_id: &AgentSessionId,
        generation: OwnershipGeneration,
        ttl: Duration,
    ) -> Result<LeaseHeartbeatResult, SwarmStoreError> {
        validate_duration(ttl)?;
        let lock = self.lock_lease(member_id)?;
        let Some(mut lease) = self.read_lease_locked(&lock.owner_path)? else {
            return Ok(LeaseHeartbeatResult::NotFound);
        };
        if lease.generation != generation {
            return Ok(LeaseHeartbeatResult::StaleGeneration {
                current: lease.generation,
            });
        }
        // Deliberately no expiry check. Expiry no longer frees a member, so a
        // lease that lapsed while its owner was busy, paused or asleep is still
        // that owner's: letting it renew is what makes closing a laptop
        // survivable. Anyone who legitimately took the member over bumped the
        // generation, and that is caught above.
        let now = self.clock.now();
        lease.heartbeat_at = now;
        lease.expires_at = checked_expiry(now, ttl)?;
        write_json_atomic(&lock.owner_path, &lease)?;
        Ok(LeaseHeartbeatResult::Renewed(Box::new(lease)))
    }

    pub fn release_lease(
        &self,
        member_id: &AgentSessionId,
        generation: OwnershipGeneration,
    ) -> Result<LeaseReleaseResult, SwarmStoreError> {
        let lock = self.lock_lease(member_id)?;
        let Some(lease) = self.read_lease_locked(&lock.owner_path)? else {
            return Ok(LeaseReleaseResult::AlreadyReleased);
        };
        if lease.generation != generation {
            return Ok(LeaseReleaseResult::StaleGeneration {
                current: lease.generation,
            });
        }
        remove_file_durable(&lock.owner_path)?;
        Ok(LeaseReleaseResult::Released)
    }

    pub fn cleanup_expired_lease(
        &self,
        member_id: &AgentSessionId,
        generation: OwnershipGeneration,
    ) -> Result<LeaseCleanupResult, SwarmStoreError> {
        let lock = self.lock_lease(member_id)?;
        let Some(lease) = self.read_lease_locked(&lock.owner_path)? else {
            return Ok(LeaseCleanupResult::AlreadyCleaned);
        };
        if lease.generation != generation {
            return Ok(LeaseCleanupResult::StaleGeneration {
                current: lease.generation,
            });
        }
        if self.clock.now() < lease.expires_at {
            return Ok(LeaseCleanupResult::NotExpired);
        }
        remove_file_durable(&lock.owner_path)?;
        Ok(LeaseCleanupResult::Cleaned)
    }

    /// Reads the ownership handover trail. Test-only, like the other
    /// `_for_test` helpers here: the trail is written for forensics, and
    /// nothing in production reads it back yet. Wire a real reader when a
    /// caller needs it rather than leaving a test hook in the public API.
    #[cfg(test)]
    fn lease_audit_for_test(
        &self,
        member_id: &AgentSessionId,
    ) -> Result<Vec<LeaseAudit>, SwarmStoreError> {
        let (_, audit_dir, _) = self.lease_paths(member_id)?;
        let mut audits = Vec::new();
        let mut paths = Vec::new();
        for entry in fs::read_dir(audit_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) == Some("json") {
                paths.push(path);
            }
        }
        paths.sort();
        for path in paths {
            audits.push(self.read_record(&path, RecordKind::Leases, LEASE_SCHEMA_VERSION)?);
        }
        Ok(audits)
    }

    fn acquire_lease_inner(
        &self,
        member_id: &AgentSessionId,
        coordinator_session_id: &AgentSessionId,
        swarm_id: &SwarmId,
        ttl: Duration,
        claim: Claim,
    ) -> Result<LeaseAcquireResult, SwarmStoreError> {
        validate_duration(ttl)?;
        validate_session_id("member_id", member_id)?;
        validate_session_id("coordinator_session_id", coordinator_session_id)?;
        validate_swarm_id("swarm_id", swarm_id)?;
        let lock = self.lock_lease(member_id)?;
        let previous = self.read_lease_locked(&lock.owner_path)?;
        let generation_floor = self.read_generation_locked(&lock.generation_path)?;
        let now = self.clock.now();
        if let Some(current) = previous.as_ref() {
            if now < current.expires_at {
                // Live owner: nothing displaces it, explicit or otherwise.
                return Ok(LeaseAcquireResult::AlreadyOwned {
                    owner: current.owner_metadata(),
                });
            }
            if claim == Claim::Acquire {
                // Quiet, but never released. A missed heartbeat is weak evidence
                // of a dead owner — a long reasoning call, a paused turn or a
                // sleeping machine all look exactly like this — so the member
                // stays owned until someone asks for it by name.
                return Ok(LeaseAcquireResult::StaleOwner {
                    owner: current.owner_metadata(),
                });
            }
        }
        let previous_generation = previous
            .as_ref()
            .map(|lease| lease.generation)
            .unwrap_or_default();
        let generation = previous_generation
            .0
            .max(generation_floor.0)
            .checked_add(1)
            .map(OwnershipGeneration)
            .ok_or(SwarmStoreError::GenerationOverflow)?;
        let lease = OwnershipLease {
            schema_version: LEASE_SCHEMA_VERSION,
            host_instance_id: self.identity.host_instance_id.clone(),
            pid: self.identity.pid,
            process_start_marker: self.identity.process_start_marker.clone(),
            coordinator_session_id: coordinator_session_id.clone(),
            swarm_id: swarm_id.clone(),
            generation,
            heartbeat_at: now,
            expires_at: checked_expiry(now, ttl)?,
            previous_owner: previous.as_ref().map(OwnershipLease::owner_metadata),
            takeover_at: previous.as_ref().map(|_| now),
        };
        write_json_atomic(
            &lock.generation_path,
            &LeaseGenerationRecord {
                schema_version: LEASE_SCHEMA_VERSION,
                generation,
            },
        )?;
        if let Some(previous) = previous.as_ref() {
            let audit = LeaseAudit {
                previous_owner: previous.owner_metadata(),
                new_owner: lease.owner_metadata(),
                at: now,
            };
            let audit_path = lock.audit_dir.join(format!(
                "{:020}-{}.json",
                lease.generation.0,
                uuid::Uuid::new_v4()
            ));
            write_json_atomic(&audit_path, &audit)?;
        }
        write_json_atomic(&lock.owner_path, &lease)?;
        Ok(LeaseAcquireResult::Acquired(lease))
    }

    fn ensure_layout(&self) -> Result<(), SwarmStoreError> {
        let swarms = ensure_child_directory(&self.runtime_root, "swarms", &self.runtime_root)?;
        let members = ensure_child_directory(&self.runtime_root, "members", &self.runtime_root)?;
        let leases = ensure_child_directory(&self.runtime_root, "leases", &self.runtime_root)?;
        let asks = ensure_child_directory(&self.runtime_root, "asks", &self.runtime_root)?;
        let quarantine =
            ensure_child_directory(&self.runtime_root, "quarantine", &self.runtime_root)?;
        ensure_child_directory(&quarantine, "swarms", &self.runtime_root)?;
        ensure_child_directory(&quarantine, "members", &self.runtime_root)?;
        ensure_child_directory(&quarantine, "leases", &self.runtime_root)?;
        let _ = (swarms, members, leases, asks);
        Ok(())
    }

    fn swarms_dir(&self) -> PathBuf {
        self.runtime_root.join("swarms")
    }

    fn members_dir(&self) -> PathBuf {
        self.runtime_root.join("members")
    }

    fn leases_dir(&self) -> PathBuf {
        self.runtime_root.join("leases")
    }

    fn asks_dir(&self) -> PathBuf {
        self.runtime_root.join("asks")
    }

    fn quarantine_dir(&self) -> PathBuf {
        self.runtime_root.join("quarantine")
    }

    fn record_paths(&self, kind: RecordKind) -> Result<Vec<PathBuf>, SwarmStoreError> {
        let directory = self.record_directory(kind);
        let mut paths = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) == Some("json") {
                paths.push(path);
            }
        }
        paths.sort();
        Ok(paths)
    }

    fn record_directory(&self, kind: RecordKind) -> PathBuf {
        match kind {
            RecordKind::Swarms => self.swarms_dir(),
            RecordKind::Members => self.members_dir(),
            RecordKind::Leases => self.leases_dir(),
            RecordKind::Asks => self.asks_dir(),
        }
    }

    /// Read every record of one kind. The single place that decides what a
    /// bad neighbour costs the rest of the listing.
    fn read_all<T: DeserializeOwned>(
        &self,
        kind: RecordKind,
        supported_schema: u32,
        damaged: &mut Vec<DamagedRecord>,
    ) -> Result<Vec<T>, SwarmStoreError> {
        let mut records = Vec::new();
        for path in self.record_paths(kind)? {
            match self.read_record(&path, kind, supported_schema) {
                Ok(record) => records.push(record),
                Err(error) => match classify_listing_failure(error) {
                    ListingFailure::Vanished => {}
                    ListingFailure::Skip {
                        quarantine_path,
                        reason,
                    } => damaged.push(DamagedRecord {
                        kind: kind.directory_name(),
                        path,
                        quarantine_path,
                        reason,
                    }),
                    ListingFailure::Fatal(error) => return Err(error),
                },
            }
        }
        Ok(records)
    }

    fn read_record<T: DeserializeOwned>(
        &self,
        path: &Path,
        kind: RecordKind,
        supported_schema: u32,
    ) -> Result<T, SwarmStoreError> {
        let metadata = fs::symlink_metadata(path)?;
        if metadata.file_type().is_symlink() {
            return Err(unsafe_layout(path, "record symlink is forbidden"));
        }
        if !metadata.is_file() {
            return Err(unsafe_layout(path, "record path is not a regular file"));
        }
        let bytes = fs::read(path)?;
        let value: serde_json::Value = match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(error) => return Err(self.corrupt_record(path, kind, error.to_string())?),
        };
        let found = value
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        if found > supported_schema {
            return Err(SwarmStoreError::UnsupportedSchema {
                path: path.to_path_buf(),
                found,
                supported: supported_schema,
            });
        }
        serde_json::from_value(value).map_err(|error| {
            self.corrupt_record(path, kind, error.to_string())
                .unwrap_or(error.into())
        })
    }

    fn corrupt_record(
        &self,
        path: &Path,
        kind: RecordKind,
        reason: String,
    ) -> Result<SwarmStoreError, SwarmStoreError> {
        let quarantine_path = self.quarantine_file(path, kind)?;
        Ok(SwarmStoreError::CorruptRecord {
            path: path.to_path_buf(),
            quarantine_path,
            reason,
        })
    }

    fn quarantine_file(&self, path: &Path, kind: RecordKind) -> Result<PathBuf, SwarmStoreError> {
        let metadata = fs::symlink_metadata(path)?;
        if metadata.file_type().is_symlink() {
            return Err(unsafe_layout(
                path,
                "corrupt record symlink cannot be quarantined",
            ));
        }
        if !metadata.is_file() {
            return Err(unsafe_layout(path, "corrupt record is not a regular file"));
        }
        let quarantine_dir = self.quarantine_dir().join(kind.directory_name());
        ensure_child_directory(
            &self.quarantine_dir(),
            kind.directory_name(),
            &self.runtime_root,
        )?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("record.json");
        let destination = quarantine_dir.join(format!("{name}.{}", uuid::Uuid::new_v4()));
        fs::rename(path, &destination)?;
        sync_parent_directory(path)?;
        sync_directory(&quarantine_dir)?;
        Ok(destination)
    }

    fn lease_paths(
        &self,
        member_id: &AgentSessionId,
    ) -> Result<(PathBuf, PathBuf, PathBuf), SwarmStoreError> {
        validate_session_id("member_id", member_id)?;
        self.ensure_layout()?;
        let member_dir =
            ensure_child_directory(&self.leases_dir(), member_id.as_str(), &self.runtime_root)?;
        let audit_dir = ensure_child_directory(&member_dir, "audit", &self.runtime_root)?;
        let lock_path = member_dir.join(".lease.lock");
        Ok((member_dir, audit_dir, lock_path))
    }

    fn lock_lease(&self, member_id: &AgentSessionId) -> Result<LeaseFileLock, SwarmStoreError> {
        let (member_dir, audit_dir, lock_path) = self.lease_paths(member_id)?;
        let existed = match fs::symlink_metadata(&lock_path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(unsafe_layout(&lock_path, "lease lock symlink is forbidden"));
                }
                if !metadata.is_file() {
                    return Err(unsafe_layout(
                        &lock_path,
                        "lease lock is not a regular file",
                    ));
                }
                true
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        if !existed {
            sync_directory(&member_dir)?;
        }
        file.lock()?;
        Ok(LeaseFileLock {
            file,
            owner_path: member_dir.join("owner.json"),
            generation_path: member_dir.join("generation.json"),
            audit_dir,
        })
    }

    fn read_lease_locked(
        &self,
        owner_path: &Path,
    ) -> Result<Option<OwnershipLease>, SwarmStoreError> {
        if !path_exists(owner_path)? {
            return Ok(None);
        }
        let mut lease: OwnershipLease =
            self.read_record(owner_path, RecordKind::Leases, LEASE_SCHEMA_VERSION)?;
        lease.schema_version = LEASE_SCHEMA_VERSION;
        Ok(Some(lease))
    }

    fn read_generation_locked(
        &self,
        generation_path: &Path,
    ) -> Result<OwnershipGeneration, SwarmStoreError> {
        if !path_exists(generation_path)? {
            return Ok(OwnershipGeneration::default());
        }
        let record: LeaseGenerationRecord =
            self.read_record(generation_path, RecordKind::Leases, LEASE_SCHEMA_VERSION)?;
        Ok(record.generation)
    }

    #[cfg(test)]
    fn swarms_dir_for_test(&self) -> PathBuf {
        self.swarms_dir()
    }

    #[cfg(test)]
    fn members_dir_for_test(&self) -> PathBuf {
        self.members_dir()
    }

    #[cfg(test)]
    fn quarantine_dir_for_test(&self) -> PathBuf {
        self.quarantine_dir()
    }
}

struct LeaseFileLock {
    file: File,
    owner_path: PathBuf,
    generation_path: PathBuf,
    audit_dir: PathBuf,
}

impl Drop for LeaseFileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Whether a caller is taking an unowned member or reclaiming a quiet one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Claim {
    Acquire,
    Takeover,
}

#[derive(Clone, Copy, Debug)]
enum RecordKind {
    Swarms,
    Members,
    Leases,
    Asks,
}

impl RecordKind {
    fn directory_name(self) -> &'static str {
        match self {
            Self::Swarms => "swarms",
            Self::Members => "members",
            Self::Leases => "leases",
            Self::Asks => "asks",
        }
    }
}

impl SwarmFilter {
    fn matches_swarm(&self, record: &SwarmRecord) -> bool {
        if !self.include_closed && record.status == SwarmStatus::Closed {
            return false;
        }
        self.status
            .as_ref()
            .is_none_or(|status| status == &record.status)
    }

    fn requires_member_match(&self) -> bool {
        self.provider_id.is_some()
            || self.provider.is_some()
            || self.model.is_some()
            || self.profile.is_some()
            || self.workspace.is_some()
    }

    fn matches_member(&self, member: &MemberRecord) -> bool {
        let provider_matches = self
            .provider_id
            .as_ref()
            .or(self.provider.as_ref())
            .is_none_or(|provider| &member.launch.provider_id == provider);
        let model_matches = self
            .model
            .as_ref()
            .is_none_or(|model| &member.launch.model == model);
        let profile_matches = self
            .profile
            .as_ref()
            .is_none_or(|profile| member.launch.profile_name.as_ref() == Some(profile));
        let workspace_matches = self
            .workspace
            .as_ref()
            .is_none_or(|workspace| &member.launch.workspace_path == workspace);
        provider_matches && model_matches && profile_matches && workspace_matches
    }
}

/// Whether the scope is settled by the swarm record alone. Split from the
/// member fallback so a listing can tell, before reading anything, whether it
/// needs the member records at all.
fn scope_matches_directly(record: &SwarmRecord, scope: &SwarmScope) -> bool {
    match scope {
        SwarmScope::All => true,
        SwarmScope::CurrentSwarm(swarm_id) => &record.swarm_id == swarm_id,
        SwarmScope::CurrentSession(session_id) => {
            &record.coordinator_session_id == session_id || record.member_ids.contains(session_id)
        }
        SwarmScope::CoordinatedBy(session_id) => &record.coordinator_session_id == session_id,
    }
}

/// The `CurrentSession` fallback: a swarm whose catalog entry does not name
/// this session, but whose members point back at it — a team inherited from
/// another coordinator, or one this session is a member of.
fn scope_matches_through_members(
    record: &SwarmRecord,
    scope: &SwarmScope,
    members: &[MemberRecord],
) -> bool {
    // A rescued team still names its original coordinator in the catalog while
    // its members already report to whoever took it over, so both scopes have
    // to be able to find a team through its members — `CoordinatedBy` only
    // through the one field that means "this session runs it".
    match scope {
        SwarmScope::CurrentSession(session_id) => members.iter().any(|member| {
            member.swarm_id.as_ref() == Some(&record.swarm_id)
                && (member.session_id == *session_id
                    || member.coordinator_session_id.as_ref() == Some(session_id)
                    || member.original_coordinator_session_id.as_ref() == Some(session_id))
        }),
        SwarmScope::CoordinatedBy(session_id) => members.iter().any(|member| {
            member.swarm_id.as_ref() == Some(&record.swarm_id)
                && member.coordinator_session_id.as_ref() == Some(session_id)
        }),
        _ => false,
    }
}

fn validate_swarm_record(record: &SwarmRecord) -> Result<(), SwarmStoreError> {
    validate_swarm_id("swarm_id", &record.swarm_id)?;
    validate_session_id("coordinator_session_id", &record.coordinator_session_id)?;
    for member_id in &record.member_ids {
        validate_session_id("member_id", member_id)?;
    }
    Ok(())
}

fn validate_member_record(record: &MemberRecord) -> Result<(), SwarmStoreError> {
    validate_session_id("session_id", &record.session_id)?;
    if let Some(swarm_id) = record.swarm_id.as_ref() {
        validate_swarm_id("swarm_id", swarm_id)?;
    }
    if let Some(swarm_id) = record.original_swarm_id.as_ref() {
        validate_swarm_id("original_swarm_id", swarm_id)?;
    }
    if let Some(session_id) = record.coordinator_session_id.as_ref() {
        validate_session_id("coordinator_session_id", session_id)?;
    }
    if let Some(session_id) = record.original_coordinator_session_id.as_ref() {
        validate_session_id("original_coordinator_session_id", session_id)?;
    }
    Ok(())
}

fn validate_swarm_id(field: &'static str, id: &SwarmId) -> Result<(), SwarmStoreError> {
    let parsed =
        SwarmId::from_str(id.as_str()).map_err(|_| SwarmStoreError::InvalidIdentifier {
            field,
            value: id.to_string(),
        })?;
    if parsed.as_str() != id.as_str() {
        return Err(SwarmStoreError::InvalidIdentifier {
            field,
            value: id.to_string(),
        });
    }
    Ok(())
}

fn validate_request_id(
    field: &'static str,
    id: &CoordinatorRequestId,
) -> Result<(), SwarmStoreError> {
    let parsed = CoordinatorRequestId::from_str(id.as_str()).map_err(|_| {
        SwarmStoreError::InvalidIdentifier {
            field,
            value: id.to_string(),
        }
    })?;
    if parsed.as_str() != id.as_str() {
        return Err(SwarmStoreError::InvalidIdentifier {
            field,
            value: id.to_string(),
        });
    }
    Ok(())
}

/// The member lifecycle: `Spawning → Running ↔ Idle/WaitingCoordinator/Paused
/// → Closing → Closed`, plus `Crashed` from any live state and an explicit
/// relaunch back to `Running`. `Closed` and `Failed` are terminal; anything
/// else is an invalid transition and leaves the persisted state unchanged.
pub fn validate_lifecycle_transition(
    from: &AgentLifecycleStatus,
    to: &AgentLifecycleStatus,
) -> Result<(), SwarmStoreError> {
    use AgentLifecycleStatus as S;
    // A hand stop reaches a member in ANY live state, including one that was
    // already closing — the person pressing the key is not asking, and the
    // record has to be able to say what happened to it.
    if matches!(to, S::ForceClosed) {
        return match from {
            S::Closed | S::Failed | S::Completed | S::ForceClosed => {
                Err(SwarmStoreError::InvalidTransition {
                    from: from.as_str().to_string(),
                    to: to.as_str().to_string(),
                })
            }
            _ => Ok(()),
        };
    }
    let allowed = match from {
        S::Spawning => matches!(to, S::Running | S::Closing | S::Crashed),
        S::Running => matches!(
            to,
            S::Idle
                | S::WaitingCoordinator
                | S::Paused
                | S::Closing
                | S::Crashed
                | S::Failed
                | S::Completed
        ),
        S::Idle => matches!(
            to,
            S::Running | S::WaitingCoordinator | S::Paused | S::Closing | S::Crashed
        ),
        S::WaitingCoordinator => matches!(
            to,
            S::Running | S::Idle | S::Paused | S::Closing | S::Crashed
        ),
        S::Paused => matches!(
            to,
            S::Running | S::WaitingCoordinator | S::Closing | S::Crashed
        ),
        S::Closing => matches!(to, S::Closed | S::Crashed),
        // Terminal states only leave by an explicit relaunch (a fresh record
        // for a resumed member), never by an in-place transition.
        S::Closed | S::Failed | S::Completed | S::ForceClosed => matches!(to, S::Crashed),
        S::Crashed => matches!(to, S::Running | S::Closed),
        S::Unknown(_) => true,
    };
    if allowed {
        Ok(())
    } else {
        Err(SwarmStoreError::InvalidTransition {
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }
}

fn validate_session_id(field: &'static str, id: &AgentSessionId) -> Result<(), SwarmStoreError> {
    let parsed =
        AgentSessionId::from_str(id.as_str()).map_err(|_| SwarmStoreError::InvalidIdentifier {
            field,
            value: id.to_string(),
        })?;
    if parsed.as_str() != id.as_str() {
        return Err(SwarmStoreError::InvalidIdentifier {
            field,
            value: id.to_string(),
        });
    }
    Ok(())
}

fn ensure_directory_tree_durable(path: &Path) -> Result<(), SwarmStoreError> {
    let mut missing = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        match fs::symlink_metadata(&current) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(current.clone());
                let Some(parent) = current.parent() else {
                    break;
                };
                if parent.as_os_str().is_empty() {
                    break;
                }
                current = parent.to_path_buf();
            }
            Err(error) => return Err(error.into()),
        }
    }
    for directory in missing.into_iter().rev() {
        match fs::create_dir(&directory) {
            Ok(()) => sync_parent_directory(&directory)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn ensure_child_directory(
    parent: &Path,
    name: &str,
    runtime_root: &Path,
) -> Result<PathBuf, SwarmStoreError> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return Err(unsafe_layout(parent, "directory component is unsafe"));
    }
    let path = parent.join(name);
    let created = match fs::create_dir(&path) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(error.into()),
    };
    let metadata = fs::symlink_metadata(&path)?;
    if metadata.file_type().is_symlink() {
        return Err(unsafe_layout(&path, "symlink directory is forbidden"));
    }
    if !metadata.is_dir() {
        return Err(unsafe_layout(&path, "catalog path is not a directory"));
    }
    let canonical = fs::canonicalize(&path)?;
    if !canonical.starts_with(runtime_root) {
        return Err(unsafe_layout(&path, "directory escapes the runtime root"));
    }
    if created {
        sync_parent_directory(&path)?;
    }
    Ok(canonical)
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), SwarmStoreError> {
    let parent = path.parent().ok_or_else(|| {
        SwarmStoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "record path has no parent",
        ))
    })?;
    // The destination is only inspected to reject a symlink or a non-file; the
    // metadata itself is not needed past that check.
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(unsafe_layout(
                    path,
                    "record destination symlink is forbidden",
                ));
            }
            if !metadata.is_file() {
                return Err(unsafe_layout(
                    path,
                    "record destination is not a regular file",
                ));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let payload = serde_json::to_vec_pretty(value)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| unsafe_layout(path, "record filename is not valid UTF-8"))?;
    let temp_path = parent.join(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);
        sync_directory(parent)?;
        fs::rename(&temp_path, path)?;
        sync_directory(parent)?;
        Ok::<(), SwarmStoreError>(())
    })();
    if result.is_err() {
        let _ = remove_file_durable(&temp_path);
    }
    result
}

fn remove_file_durable(path: &Path) -> Result<(), SwarmStoreError> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let parent = path.parent().ok_or_else(|| {
        SwarmStoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "removed file has no parent directory",
        ))
    })?;
    sync_directory(parent)
}

fn path_exists(path: &Path) -> Result<bool, SwarmStoreError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn sync_parent_directory(path: &Path) -> Result<(), SwarmStoreError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    sync_directory(parent)
}

fn sync_directory(path: &Path) -> Result<(), SwarmStoreError> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn validate_duration(duration: Duration) -> Result<(), SwarmStoreError> {
    if duration <= Duration::zero() {
        Err(SwarmStoreError::InvalidLeaseDuration)
    } else {
        Ok(())
    }
}

fn checked_expiry(now: DateTime<Utc>, ttl: Duration) -> Result<DateTime<Utc>, SwarmStoreError> {
    now.checked_add_signed(ttl)
        .ok_or(SwarmStoreError::InvalidLeaseDuration)
}

/// A value that changes when a PID is reused, so a recorded owner can be told
/// apart from an unrelated process that later inherited its number.
///
/// **Linux only.** Elsewhere this falls back to the PID itself, which defeats
/// the purpose: two different processes sharing a number look identical, so a
/// dead owner can be mistaken for a live one. The swarm runtime targets Linux
/// today and the fallback keeps it building everywhere, but a macOS or Windows
/// host needs its own implementation (`sysinfo`, `proc_pidinfo`,
/// `GetProcessTimes`) before that check can be trusted there. Not demonstrated
/// on those platforms.
fn process_start_marker(pid: u32) -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) {
            if let Some(marker) = stat
                .rsplit_once(") ")
                .and_then(|(_, rest)| rest.split_whitespace().nth(19))
            {
                return marker.to_string();
            }
        }
    }
    format!("pid-{pid}")
}

fn unsafe_layout(path: &Path, reason: impl Into<String>) -> SwarmStoreError {
    SwarmStoreError::UnsafeLayout {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

fn default_launch_schema_version() -> u32 {
    0
}

fn default_swarm_schema_version() -> u32 {
    0
}

fn default_member_schema_version() -> u32 {
    0
}

fn default_lease_schema_version() -> u32 {
    0
}

fn default_contract_version() -> u32 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AgentLifecycleStatus, AgentSessionId, OwnershipGeneration, PermissionMode, SwarmId,
    };
    use blazer_common::llm::ToolMode;
    use chrono::{Duration, TimeZone, Utc};
    use std::path::PathBuf;
    use std::sync::{Arc, Barrier};
    use std::thread;
    use tempfile::TempDir;

    /// Only the test below touches the process environment; holding this keeps
    /// two runs of it from seeing each other's `$HOSTNAME`.
    static HOSTNAME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn timestamp(seconds: i64) -> chrono::DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).unwrap()
    }

    /// The lease says which machine holds it, so two processes on one computer
    /// have to agree on the name even when their shells disagree. zsh — the
    /// default on macOS — does not set `$HOSTNAME`, and the lease used to be
    /// written as "unknown-host" there.
    #[test]
    fn the_lease_names_this_machine_not_the_shell_variable() {
        struct ShellVariable(Option<std::ffi::OsString>);
        impl Drop for ShellVariable {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var("HOSTNAME", value),
                    None => std::env::remove_var("HOSTNAME"),
                }
            }
        }

        let _guard = HOSTNAME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = ShellVariable(std::env::var_os("HOSTNAME"));
        // A lie a shell would never tell: whatever it is, it is not the name
        // this machine answers to.
        std::env::set_var("HOSTNAME", "not-the-machines-name");

        let identity = LeaseIdentity::for_current_process();

        assert_ne!(identity.host_instance_id, "not-the-machines-name");
        assert_ne!(identity.host_instance_id, "unknown-host");
        assert_eq!(
            Some(identity.host_instance_id),
            blazer_common::client_identity::machine_hostname()
        );
    }

    #[test]
    fn legacy_subagent_sidecars_migrate_once_without_guessing_runtime_identity() {
        let runtime = TempDir::new().unwrap();
        let sessions = TempDir::new().unwrap();
        let member = AgentSessionId::new();
        let member_dir = sessions.path().join(member.to_string());
        std::fs::create_dir_all(&member_dir).unwrap();
        std::fs::write(
            member_dir.join("agent.json"),
            r#"{"agent_type":"research","objective":"trace the old flow"}"#,
        )
        .unwrap();
        std::fs::write(
            member_dir.join("conversation.jsonl"),
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "session_start",
                    "session_id": member.to_string(),
                    "project_dir": "/legacy/workspace",
                    "ts": "2026-08-01T12:00:00Z"
                })
            ),
        )
        .unwrap();

        let store = SwarmStore::new(runtime.path()).unwrap();
        let first = store
            .migrate_legacy_subagent_sidecars(sessions.path())
            .unwrap();
        let second = store
            .migrate_legacy_subagent_sidecars(sessions.path())
            .unwrap();
        assert_eq!(first.migrated, 1);
        assert!(second.already_completed);

        let record = store.get_member(&member).unwrap().unwrap();
        assert_eq!(
            record.state,
            AgentLifecycleStatus::Unknown("legacy_unknown".into())
        );
        assert_eq!(record.objective, "trace the old flow");
        assert_eq!(record.launch.builtin_role, "research");
        assert_eq!(record.launch.provider_id, "legacy_unknown");
        assert_eq!(record.launch.model, "legacy_unknown");
        assert_eq!(record.launch.system_prompt, "legacy_unknown");
        assert_eq!(
            record.launch.workspace_path,
            PathBuf::from("/legacy/workspace")
        );
        assert!(record.swarm_id.is_none());
        assert!(record.coordinator_session_id.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn legacy_sidecar_migration_rejects_a_symlinked_marker() {
        use std::os::unix::fs::symlink;

        let runtime = TempDir::new().unwrap();
        let sessions = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let store = SwarmStore::new(runtime.path()).unwrap();
        let migrations = runtime.path().join("migrations");
        std::fs::create_dir_all(&migrations).unwrap();
        let outside_marker = outside.path().join("marker.json");
        std::fs::write(&outside_marker, "{}").unwrap();
        symlink(
            outside_marker,
            migrations.join("legacy-subagent-sidecars-v1.json"),
        )
        .unwrap();

        let error = store
            .migrate_legacy_subagent_sidecars(sessions.path())
            .unwrap_err();
        assert!(matches!(error, SwarmStoreError::UnsafeLayout { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn legacy_sidecar_migration_rejects_a_symlinked_source_root() {
        use std::os::unix::fs::symlink;

        let runtime = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let container = TempDir::new().unwrap();
        let linked_source = container.path().join("subagent");
        symlink(outside.path(), &linked_source).unwrap();
        let store = SwarmStore::new(runtime.path()).unwrap();

        let error = store
            .migrate_legacy_subagent_sidecars(&linked_source)
            .unwrap_err();
        assert!(matches!(error, SwarmStoreError::UnsafeLayout { .. }));
    }

    fn launch_spec(coordinator: &AgentSessionId, swarm_id: &SwarmId) -> AgentLaunchSpec {
        AgentLaunchSpec {
            schema_version: AGENT_LAUNCH_SPEC_SCHEMA_VERSION,
            builtin_role: "execute".into(),
            profile_name: Some("luna-max".into()),
            system_prompt: "resolved prompt".into(),
            system_prompt_version: "swarm-coordinator@1".into(),
            provider_id: "openai".into(),
            provider_kind: "openai".into(),
            api_format: "chat_completions".into(),
            endpoint_identity: "openai-production".into(),
            model: "gpt-5.6-luna".into(),
            generation: LaunchGenerationConfig {
                temperature: Some(0.2),
                top_p: Some(0.9),
                top_k: Some(40),
                presence_penalty: Some(0.1),
                min_p: Some(0.05),
                enable_thinking: Some(true),
                reasoning_effort: Some("max".into()),
            },
            tool_mode: ToolMode::Text,
            context_window_tokens: 128_000,
            output_reserve_tokens: 16_000,
            permission_mode: PermissionMode::Swarm,
            max_iterations: Some(400),
            tools_blocked: vec!["dangerous_tool".into()],
            provenance: AgentRuntimeProvenance::default(),
            workspace_path: PathBuf::from("/workspace/project"),
            session_store_path: PathBuf::from("/sessions/member"),
            parent_session_id: Some(coordinator.clone()),
            coordinator_session_id: Some(coordinator.clone()),
            swarm_id: Some(swarm_id.clone()),
        }
    }

    fn swarm_record(
        coordinator: &AgentSessionId,
        swarm_id: &SwarmId,
        created_at: chrono::DateTime<Utc>,
    ) -> SwarmRecord {
        SwarmRecord {
            schema_version: SWARM_RECORD_SCHEMA_VERSION,
            swarm_id: swarm_id.clone(),
            coordinator_session_id: coordinator.clone(),
            status: SwarmStatus::Active,
            member_ids: Vec::new(),
            created_at,
            updated_at: created_at,
            contract_version: 1,
        }
    }

    fn member_record(
        coordinator: &AgentSessionId,
        swarm_id: &SwarmId,
        session_id: &AgentSessionId,
        state: AgentLifecycleStatus,
    ) -> MemberRecord {
        MemberRecord {
            schema_version: MEMBER_RECORD_SCHEMA_VERSION,
            session_id: session_id.clone(),
            swarm_id: Some(swarm_id.clone()),
            original_swarm_id: Some(swarm_id.clone()),
            coordinator_session_id: Some(coordinator.clone()),
            original_coordinator_session_id: Some(coordinator.clone()),
            state,
            objective: "investigate the durable store".into(),
            last_report: Some("idle and reusable".into()),
            last_error: None,
            launch: launch_spec(coordinator, swarm_id),
            created_at: timestamp(1_000),
            last_active_at: timestamp(1_010),
            resume_count: 2,
            transition_history: vec![LifecycleTransition {
                from: Some(AgentLifecycleStatus::Running),
                to: AgentLifecycleStatus::Idle,
                reason: Some("turn completed".into()),
                at: timestamp(1_010),
            }],
        }
    }

    /// "The teams I run" and "the teams I can talk to" are different questions
    /// and a picker has to be able to ask each one. A session can be a member
    /// of somebody else's team: that team is attached to it, but it does not
    /// coordinate it, and listing them together makes the difference invisible
    /// exactly where somebody is choosing what to address.
    #[test]
    fn the_teams_i_run_are_not_the_same_set_as_the_teams_i_am_in() {
        let root = TempDir::new().unwrap();
        let me = AgentSessionId::new();
        let somebody_else = AgentSessionId::new();
        let mine = SwarmId::new();
        let theirs = SwarmId::new();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();

        store
            .save_swarm(&swarm_record(&me, &mine, timestamp(1_000)))
            .unwrap();
        store
            .save_swarm(&swarm_record(&somebody_else, &theirs, timestamp(1_001)))
            .unwrap();
        // I am a worker on their team.
        store
            .save_member(&member_record(
                &somebody_else,
                &theirs,
                &me,
                AgentLifecycleStatus::Idle,
            ))
            .unwrap();

        let coordinated = store
            .list_swarms(
                SwarmScope::CoordinatedBy(me.clone()),
                &SwarmFilter::default(),
            )
            .unwrap();
        assert_eq!(
            coordinated
                .records()
                .iter()
                .map(|swarm| swarm.swarm_id.clone())
                .collect::<Vec<_>>(),
            vec![mine.clone()],
            "only the team I coordinate"
        );

        let attached = store
            .list_swarms(
                SwarmScope::CurrentSession(me.clone()),
                &SwarmFilter::default(),
            )
            .unwrap();
        assert_eq!(attached.records().len(), 2, "both teams are attached to me");
    }

    /// Pruning is for the runtime's own bookkeeping, and its whole risk is
    /// deleting something still in use. So it only ever considers TERMINAL
    /// records, and "old" is never a reason on its own: a member can sit idle
    /// for days and still be somebody's worker.
    #[test]
    fn pruning_removes_finished_work_and_nothing_else() {
        let root = TempDir::new().unwrap();
        let coordinator = AgentSessionId::new();
        let live_swarm = SwarmId::new();
        let dead_swarm = SwarmId::new();
        let clock = Arc::new(ManualClock::new(timestamp(100_000)));
        let store = SwarmStore::with_clock_and_identity(
            root.path(),
            clock,
            LeaseIdentity::new("prune-host", 7, "start-prune"),
        )
        .unwrap();

        store
            .save_swarm(&swarm_record(&coordinator, &live_swarm, timestamp(1_000)))
            .unwrap();
        let mut closed_swarm = swarm_record(&coordinator, &dead_swarm, timestamp(1_000));
        closed_swarm.status = SwarmStatus::Closed;
        store.save_swarm(&closed_swarm).unwrap();

        // Long finished, on the closed team: prunable.
        let finished = AgentSessionId::new();
        let mut record = member_record(
            &coordinator,
            &dead_swarm,
            &finished,
            AgentLifecycleStatus::Closed,
        );
        record.last_active_at = timestamp(1_010);
        store.save_member(&record).unwrap();

        // Idle since the same moment, but idle is not finished.
        let idle = AgentSessionId::new();
        let mut old_idle =
            member_record(&coordinator, &live_swarm, &idle, AgentLifecycleStatus::Idle);
        old_idle.last_active_at = timestamp(1_010);
        store.save_member(&old_idle).unwrap();

        // Finished, but only just: inside the window.
        let recent = AgentSessionId::new();
        let mut fresh = member_record(
            &coordinator,
            &dead_swarm,
            &recent,
            AgentLifecycleStatus::Completed,
        );
        fresh.last_active_at = timestamp(99_990);
        store.save_member(&fresh).unwrap();

        let report = store.prune_closed(Duration::seconds(3_600)).unwrap();

        assert_eq!(report.members, 1, "only the finished, old member went");
        assert!(
            store.get_member(&finished).unwrap().is_none(),
            "the finished member is gone"
        );
        assert!(
            store.get_member(&idle).unwrap().is_some(),
            "an old IDLE member is not finished work"
        );
        assert!(
            store.get_member(&recent).unwrap().is_some(),
            "a recently finished member is inside the window"
        );
        assert!(
            store.get_swarm(&live_swarm).unwrap().is_some(),
            "an active swarm is never pruned"
        );
        assert!(
            store.get_swarm(&dead_swarm).unwrap().is_some(),
            "and a closed swarm stays while any of its members is still on disk"
        );
    }

    #[test]
    fn two_swarms_under_one_coordinator_are_persisted_and_scoped() {
        let root = TempDir::new().unwrap();
        let coordinator = AgentSessionId::new();
        let first = SwarmId::new();
        let second = SwarmId::new();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();

        store
            .save_swarm(&swarm_record(&coordinator, &first, timestamp(1_000)))
            .unwrap();
        store
            .save_swarm(&swarm_record(&coordinator, &second, timestamp(1_001)))
            .unwrap();

        let current = store
            .list_swarms(
                SwarmScope::CurrentSession(coordinator.clone()),
                &SwarmFilter::default(),
            )
            .unwrap();
        assert_eq!(current.records().len(), 2);
        assert!(current.is_intact());

        let all = store
            .list_swarms(SwarmScope::All, &SwarmFilter::default())
            .unwrap();
        assert_eq!(all.records().len(), 2);

        let scoped = store
            .list_swarms(
                SwarmScope::CurrentSwarm(first.clone()),
                &SwarmFilter::default(),
            )
            .unwrap();
        assert_eq!(scoped.records().len(), 1);
        assert_eq!(scoped.records()[0].swarm_id, first);

        let fresh_store = SwarmStore::new_in_dir(root.path()).unwrap();
        assert_eq!(
            fresh_store
                .list_swarms(
                    SwarmScope::CurrentSession(coordinator),
                    &SwarmFilter::default()
                )
                .unwrap()
                .records()
                .len(),
            2
        );
    }

    #[test]
    fn launch_spec_round_trips_without_secrets_and_idle_member_survives_restart() {
        let root = TempDir::new().unwrap();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();
        let member_id = AgentSessionId::new();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        let member = member_record(
            &coordinator,
            &swarm_id,
            &member_id,
            AgentLifecycleStatus::Idle,
        );
        store.save_member(&member).unwrap();

        drop(store);
        let restarted = SwarmStore::new_in_dir(root.path()).unwrap();
        let loaded = restarted.get_member(&member_id).unwrap().unwrap();
        assert_eq!(loaded.state, AgentLifecycleStatus::Idle);
        assert_eq!(loaded.launch.model, "gpt-5.6-luna");
        assert_eq!(
            loaded.launch.generation.reasoning_effort.as_deref(),
            Some("max")
        );
        assert_eq!(loaded.launch.context_window_tokens, 128_000);
        assert_eq!(
            loaded.launch.workspace_path,
            PathBuf::from("/workspace/project")
        );

        let encoded = serde_json::to_string(&loaded.launch).unwrap();
        assert!(!encoded.contains("api_key"));
        assert!(!encoded.contains("bearer"));
        assert!(!encoded.contains("secret"));
        assert!(!loaded.should_reconstruct_as_crashed());
    }

    #[test]
    fn paused_and_closed_members_are_not_reconstructed_as_crashed() {
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();
        let paused = member_record(
            &coordinator,
            &swarm_id,
            &AgentSessionId::new(),
            AgentLifecycleStatus::Paused,
        );
        let closed = member_record(
            &coordinator,
            &swarm_id,
            &AgentSessionId::new(),
            AgentLifecycleStatus::Closed,
        );
        let running = member_record(
            &coordinator,
            &swarm_id,
            &AgentSessionId::new(),
            AgentLifecycleStatus::Running,
        );
        assert!(!paused.should_reconstruct_as_crashed());
        assert!(!closed.should_reconstruct_as_crashed());
        assert!(running.should_reconstruct_as_crashed());
    }

    /// Replaces an earlier test that asserted one corrupt file aborted the
    /// whole listing. That contract was changed deliberately, not to make a
    /// test pass: at startup it left a coordinator blind to every team it owns
    /// because of one unrelated bad file.
    #[test]
    fn a_corrupt_swarm_does_not_hide_the_healthy_ones() {
        let root = TempDir::new().unwrap();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        let coordinator = AgentSessionId::new();
        let healthy = SwarmId::new();
        store
            .save_swarm(&swarm_record(&coordinator, &healthy, timestamp(1_000)))
            .unwrap();
        let broken = SwarmId::new();
        let broken_path = store.swarms_dir_for_test().join(format!("{broken}.json"));
        std::fs::write(&broken_path, b"{not-json").unwrap();

        let listing = store
            .list_swarms(SwarmScope::All, &SwarmFilter::default())
            .unwrap();

        assert_eq!(listing.records().len(), 1);
        assert_eq!(listing.records()[0].swarm_id, healthy);
        assert_eq!(listing.damaged().len(), 1);
        let damage = &listing.damaged()[0];
        assert_eq!(damage.record_id(), Some(broken.to_string().as_str()));
        assert!(matches!(damage.reason, DamageReason::Unreadable(_)));
        assert!(damage.quarantine_path.is_some());
        assert!(!broken_path.exists());
    }

    #[test]
    fn a_corrupt_member_does_not_hide_the_healthy_ones() {
        let root = TempDir::new().unwrap();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();
        let healthy = AgentSessionId::new();
        store
            .save_member(&member_record(
                &coordinator,
                &swarm_id,
                &healthy,
                AgentLifecycleStatus::Idle,
            ))
            .unwrap();
        let broken = AgentSessionId::new();
        let broken_path = store.members_dir_for_test().join(format!("{broken}.json"));
        std::fs::write(&broken_path, b"{\"session_id\":").unwrap();

        let listing = store.list_members().unwrap();

        assert_eq!(listing.records().len(), 1);
        assert_eq!(listing.records()[0].session_id, healthy);
        assert_eq!(listing.damaged().len(), 1);
        assert!(!broken_path.exists());
    }

    /// A record from a newer Blazer is not damage we may repair. Quarantining
    /// it would take a live team away from the process that owns it, so it is
    /// reported and left exactly where it is.
    #[test]
    fn a_record_written_by_a_newer_blazer_is_reported_but_left_alone() {
        let root = TempDir::new().unwrap();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        let swarm_id = SwarmId::new();
        let path = store.swarms_dir_for_test().join(format!("{swarm_id}.json"));
        std::fs::write(&path, br#"{"schema_version":9999}"#).unwrap();

        let listing = store
            .list_swarms(SwarmScope::All, &SwarmFilter::default())
            .unwrap();

        assert!(listing.records().is_empty());
        assert_eq!(listing.damaged().len(), 1);
        assert!(matches!(
            listing.damaged()[0].reason,
            DamageReason::NewerSchema { found: 9999, .. }
        ));
        assert!(listing.damaged()[0].quarantine_path.is_none());
        assert!(path.exists());
        assert!(store
            .quarantine_dir_for_test()
            .join("swarms")
            .read_dir()
            .unwrap()
            .next()
            .is_none());
    }

    /// Listings degrade; point lookups must not. Answering "no existe" for a
    /// record whose file is right there would be a lie, and callers act on it.
    #[test]
    fn a_direct_lookup_of_a_corrupt_record_still_fails() {
        let root = TempDir::new().unwrap();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        let swarm_id = SwarmId::new();
        let path = store.swarms_dir_for_test().join(format!("{swarm_id}.json"));
        std::fs::write(&path, b"{not-json").unwrap();

        let error = store.get_swarm(&swarm_id).unwrap_err();

        assert!(matches!(error, SwarmStoreError::CorruptRecord { .. }));
        assert!(!path.exists());
    }

    /// Scope and filter matching both consult members. Reading them once per
    /// swarm would report the same broken file once per swarm.
    #[test]
    fn one_unreadable_member_is_reported_once_not_once_per_swarm() {
        let root = TempDir::new().unwrap();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        let coordinator = AgentSessionId::new();
        for index in 0..3 {
            let swarm_id = SwarmId::new();
            store
                .save_swarm(&swarm_record(
                    &coordinator,
                    &swarm_id,
                    timestamp(1_000 + index),
                ))
                .unwrap();
            store
                .save_member(&member_record(
                    &coordinator,
                    &swarm_id,
                    &AgentSessionId::new(),
                    AgentLifecycleStatus::Idle,
                ))
                .unwrap();
        }
        let broken = AgentSessionId::new();
        let broken_path = store.members_dir_for_test().join(format!("{broken}.json"));
        std::fs::write(&broken_path, b"{not-json").unwrap();

        let listing = store
            .list_swarms(
                SwarmScope::All,
                &SwarmFilter {
                    model: Some("gpt-5.6-luna".into()),
                    ..SwarmFilter::default()
                },
            )
            .unwrap();

        assert_eq!(listing.records().len(), 3);
        assert_eq!(listing.damaged().len(), 1);
    }

    /// The other half of the previous test: a listing that never needed the
    /// member records does not read them, so it reports no member damage. A
    /// coordinator listing its own teams is the common call, and it must not
    /// pay for every member file on the host.
    #[test]
    fn a_listing_that_needs_no_members_reads_none() {
        let root = TempDir::new().unwrap();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();
        store
            .save_swarm(&swarm_record(&coordinator, &swarm_id, timestamp(1_000)))
            .unwrap();
        let broken = AgentSessionId::new();
        let broken_path = store.members_dir_for_test().join(format!("{broken}.json"));
        std::fs::write(&broken_path, b"{not-json").unwrap();

        let listing = store
            .list_swarms(
                SwarmScope::CurrentSession(coordinator),
                &SwarmFilter::default(),
            )
            .unwrap();

        assert_eq!(listing.records().len(), 1);
        assert!(listing.is_intact());
        assert!(broken_path.exists(), "an unread member is not quarantined");
    }

    /// A file that disappears between listing the directory and reading it is
    /// not damage: two processes listing at once do exactly this whenever one
    /// of them quarantines a bad record.
    #[test]
    fn a_record_that_vanished_mid_listing_is_not_damage() {
        let vanished = classify_listing_failure(SwarmStoreError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "no such file",
        )));
        assert!(matches!(vanished, ListingFailure::Vanished));

        let unreadable = classify_listing_failure(SwarmStoreError::CorruptRecord {
            path: PathBuf::from("/swarms/a.json"),
            quarantine_path: PathBuf::from("/quarantine/swarms/a.json.1"),
            reason: "expected value".into(),
        });
        assert!(matches!(unreadable, ListingFailure::Skip { .. }));

        let hostile = classify_listing_failure(unsafe_layout(
            Path::new("/swarms/a.json"),
            "record symlink is forbidden",
        ));
        assert!(matches!(hostile, ListingFailure::Fatal(_)));
    }

    #[test]
    fn concurrent_lease_acquisition_has_exactly_one_owner() {
        let root = TempDir::new().unwrap();
        let clock = Arc::new(ManualClock::new(timestamp(2_000)));
        let first = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-a", 101, "start-a"),
        )
        .unwrap();
        let second = SwarmStore::with_clock_and_identity(
            root.path(),
            clock,
            LeaseIdentity::new("host-b", 202, "start-b"),
        )
        .unwrap();
        let member = AgentSessionId::new();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();
        let barrier = Arc::new(Barrier::new(2));
        let first_barrier = barrier.clone();
        let second_barrier = barrier;
        let first_member = member.clone();
        let first_coordinator = coordinator.clone();
        let first_swarm_id = swarm_id.clone();

        let first_thread = thread::spawn(move || {
            first_barrier.wait();
            first.acquire_lease(
                &first_member,
                &first_coordinator,
                &first_swarm_id,
                Duration::seconds(30),
            )
        });
        let second_thread = thread::spawn(move || {
            second_barrier.wait();
            second.acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(30))
        });

        let results = [
            first_thread.join().unwrap().unwrap(),
            second_thread.join().unwrap().unwrap(),
        ];
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, LeaseAcquireResult::Acquired(_)))
                .count(),
            1
        );
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, LeaseAcquireResult::AlreadyOwned { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn stale_takeover_increments_generation_and_audits_previous_owner() {
        let root = TempDir::new().unwrap();
        let clock = Arc::new(ManualClock::new(timestamp(3_000)));
        let first = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-a", 101, "start-a"),
        )
        .unwrap();
        let second = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-b", 202, "start-b"),
        )
        .unwrap();
        let member = AgentSessionId::new();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();

        let first_lease = match first
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap()
        {
            LeaseAcquireResult::Acquired(lease) => lease,
            other => panic!("first owner unexpectedly blocked: {other:?}"),
        };
        clock.advance(Duration::seconds(11));
        // Ownership now lasts until it is released, so reclaiming an owner
        // that merely went quiet is an explicit act, not something an ordinary
        // acquire does behind your back.
        let second_lease = match second
            .takeover_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap()
        {
            LeaseAcquireResult::Acquired(lease) => lease,
            other => panic!("expired lease was not taken over: {other:?}"),
        };

        assert_eq!(first_lease.generation, OwnershipGeneration(1));
        assert_eq!(second_lease.generation, OwnershipGeneration(2));
        assert_eq!(
            second_lease
                .previous_owner
                .as_ref()
                .unwrap()
                .host_instance_id,
            "host-a"
        );
        assert!(second
            .lease_audit_for_test(&member)
            .unwrap()
            .iter()
            .any(|audit| audit.new_owner.generation == OwnershipGeneration(2)));
    }

    /// Ownership lasts until the owner gives it up, not until a clock runs out.
    ///
    /// A lease going quiet does not mean the owner died: a three-minute
    /// reasoning call, a paused turn, or a suspended laptop all stop the
    /// heartbeat while the process is perfectly alive. Treating "expired" as
    /// "free" hands the member to whoever asks next, and for a window both
    /// coordinators believe they drive the same conversation — the exact
    /// situation the lease exists to prevent.
    #[test]
    fn an_expired_lease_is_not_free_for_the_taking() {
        let root = TempDir::new().unwrap();
        let clock = Arc::new(ManualClock::new(timestamp(4_000)));
        let owner = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-a", 101, "start-a"),
        )
        .unwrap();
        let stranger = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-b", 202, "start-b"),
        )
        .unwrap();
        let member = AgentSessionId::new();
        let coordinator = AgentSessionId::new();
        let other_coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();

        owner
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap();
        clock.advance(Duration::seconds(11));

        // Ordinary acquisition must refuse: the owner never released it.
        let result = stranger
            .acquire_lease(
                &member,
                &other_coordinator,
                &swarm_id,
                Duration::seconds(10),
            )
            .unwrap();
        match result {
            LeaseAcquireResult::StaleOwner { owner: previous } => {
                assert_eq!(previous.host_instance_id, "host-a");
                assert_eq!(previous.generation, OwnershipGeneration(1));
            }
            other => panic!("a silent steal is exactly what must not happen: {other:?}"),
        }

        // Claiming it is still possible — but only by asking for it.
        let taken = stranger
            .takeover_lease(
                &member,
                &other_coordinator,
                &swarm_id,
                Duration::seconds(10),
            )
            .unwrap();
        let LeaseAcquireResult::Acquired(lease) = taken else {
            panic!("an explicit takeover of a quiet owner must succeed");
        };
        assert_eq!(lease.generation, OwnershipGeneration(2));
        assert_eq!(lease.previous_owner.unwrap().host_instance_id, "host-a");
    }

    /// A released member has no owner, so picking it up needs no ceremony.
    /// This is the graceful path and it must stay frictionless.
    #[test]
    fn a_released_member_is_acquired_without_a_takeover() {
        let root = TempDir::new().unwrap();
        let clock = Arc::new(ManualClock::new(timestamp(5_000)));
        let owner = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-a", 101, "start-a"),
        )
        .unwrap();
        let next = SwarmStore::with_clock_and_identity(
            root.path(),
            clock,
            LeaseIdentity::new("host-b", 202, "start-b"),
        )
        .unwrap();
        let member = AgentSessionId::new();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();

        let LeaseAcquireResult::Acquired(first) = owner
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(30))
            .unwrap()
        else {
            panic!("first acquisition failed");
        };
        assert_eq!(
            owner.release_lease(&member, first.generation).unwrap(),
            LeaseReleaseResult::Released
        );

        let result = next
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(30))
            .unwrap();
        let LeaseAcquireResult::Acquired(second) = result else {
            panic!("a released member must be acquirable outright: {result:?}");
        };
        // Nothing was taken from anyone, so nothing is recorded as taken.
        assert!(second.previous_owner.is_none());
        assert!(second.takeover_at.is_none());
        // Generation still moves forward, so a stale holder cannot come back.
        assert_eq!(second.generation, OwnershipGeneration(2));
    }

    /// Nobody may take a member from an owner that is still heartbeating —
    /// not even by asking. Expiry is the precondition for a claim.
    #[test]
    fn a_live_owner_cannot_be_taken_over() {
        let root = TempDir::new().unwrap();
        let clock = Arc::new(ManualClock::new(timestamp(6_000)));
        let owner = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-a", 101, "start-a"),
        )
        .unwrap();
        let stranger = SwarmStore::with_clock_and_identity(
            root.path(),
            clock,
            LeaseIdentity::new("host-b", 202, "start-b"),
        )
        .unwrap();
        let member = AgentSessionId::new();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();

        owner
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(30))
            .unwrap();
        let result = stranger
            .takeover_lease(&member, &coordinator, &swarm_id, Duration::seconds(30))
            .unwrap();
        assert!(
            matches!(result, LeaseAcquireResult::AlreadyOwned { .. }),
            "a live owner must survive an explicit takeover: {result:?}"
        );
    }

    /// The suspended-laptop case. Expiry is measured on the wall clock, so a
    /// machine that slept wakes with its own lease already past due. Since
    /// expiry no longer frees anything, the rightful owner simply renews and
    /// carries on — losing a member to a closed lid would be absurd.
    #[test]
    fn the_rightful_owner_can_renew_after_its_lease_went_quiet() {
        let root = TempDir::new().unwrap();
        let clock = Arc::new(ManualClock::new(timestamp(7_000)));
        let owner = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-a", 101, "start-a"),
        )
        .unwrap();
        let member = AgentSessionId::new();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();

        let LeaseAcquireResult::Acquired(lease) = owner
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap()
        else {
            panic!("acquisition failed");
        };
        clock.advance(Duration::seconds(600)); // the lid was closed

        let renewed = owner
            .heartbeat(&member, lease.generation, Duration::seconds(10))
            .unwrap();
        let LeaseHeartbeatResult::Renewed(lease) = renewed else {
            panic!("the owner must keep its own member across a sleep: {renewed:?}");
        };
        assert_eq!(lease.generation, OwnershipGeneration(1), "same ownership");
        assert!(lease.expires_at > clock.now());
    }

    /// …but only the rightful owner. Once someone has legitimately taken the
    /// member over, the old holder's renewal must fail rather than resurrect a
    /// second writer.
    #[test]
    fn a_superseded_owner_cannot_renew_itself_back() {
        let root = TempDir::new().unwrap();
        let clock = Arc::new(ManualClock::new(timestamp(8_000)));
        let first = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-a", 101, "start-a"),
        )
        .unwrap();
        let second = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-b", 202, "start-b"),
        )
        .unwrap();
        let member = AgentSessionId::new();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();

        let LeaseAcquireResult::Acquired(old) = first
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap()
        else {
            panic!("acquisition failed");
        };
        clock.advance(Duration::seconds(11));
        second
            .takeover_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap();

        let result = first
            .heartbeat(&member, old.generation, Duration::seconds(10))
            .unwrap();
        assert_eq!(
            result,
            LeaseHeartbeatResult::StaleGeneration {
                current: OwnershipGeneration(2)
            },
            "the superseded owner must be told it lost the member"
        );
    }

    #[test]
    fn old_generation_cannot_modify_a_new_owner() {
        let root = TempDir::new().unwrap();
        let clock = Arc::new(ManualClock::new(timestamp(4_000)));
        let first = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-a", 101, "start-a"),
        )
        .unwrap();
        let second = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-b", 202, "start-b"),
        )
        .unwrap();
        let member = AgentSessionId::new();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();
        let first_lease = match first
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap()
        {
            LeaseAcquireResult::Acquired(lease) => lease,
            other => panic!("first owner unexpectedly blocked: {other:?}"),
        };
        clock.advance(Duration::seconds(11));
        // Ownership now lasts until it is released, so reclaiming an owner
        // that merely went quiet is an explicit act, not something an ordinary
        // acquire does behind your back.
        let second_lease = match second
            .takeover_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap()
        {
            LeaseAcquireResult::Acquired(lease) => lease,
            other => panic!("expired lease was not taken over: {other:?}"),
        };

        assert!(matches!(
            first.heartbeat(&member, first_lease.generation, Duration::seconds(10)),
            Ok(LeaseHeartbeatResult::StaleGeneration { .. })
        ));
        assert!(matches!(
            first.release_lease(&member, first_lease.generation),
            Ok(LeaseReleaseResult::StaleGeneration { .. })
        ));
        assert!(matches!(
            first.cleanup_expired_lease(&member, first_lease.generation),
            Ok(LeaseCleanupResult::StaleGeneration { .. })
        ));
        assert_eq!(
            second.read_lease(&member).unwrap().unwrap().generation,
            second_lease.generation
        );
    }

    #[test]
    fn released_generation_cannot_modify_a_reacquired_lease() {
        let root = TempDir::new().unwrap();
        let clock = Arc::new(ManualClock::new(timestamp(4_500)));
        let first = SwarmStore::with_clock_and_identity(
            root.path(),
            clock.clone(),
            LeaseIdentity::new("host-a", 101, "start-a"),
        )
        .unwrap();
        let second = SwarmStore::with_clock_and_identity(
            root.path(),
            clock,
            LeaseIdentity::new("host-b", 202, "start-b"),
        )
        .unwrap();
        let member = AgentSessionId::new();
        let coordinator = AgentSessionId::new();
        let swarm_id = SwarmId::new();
        let first_lease = match first
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap()
        {
            LeaseAcquireResult::Acquired(lease) => lease,
            other => panic!("first owner unexpectedly blocked: {other:?}"),
        };
        assert!(matches!(
            first.release_lease(&member, first_lease.generation),
            Ok(LeaseReleaseResult::Released)
        ));

        let second_lease = match second
            .acquire_lease(&member, &coordinator, &swarm_id, Duration::seconds(10))
            .unwrap()
        {
            LeaseAcquireResult::Acquired(lease) => lease,
            other => panic!("second owner unexpectedly blocked: {other:?}"),
        };
        assert_eq!(second_lease.generation, OwnershipGeneration(2));
        assert!(matches!(
            first.heartbeat(&member, first_lease.generation, Duration::seconds(10)),
            Ok(LeaseHeartbeatResult::StaleGeneration { .. })
        ));
        assert!(matches!(
            first.release_lease(&member, first_lease.generation),
            Ok(LeaseReleaseResult::StaleGeneration { .. })
        ));
        assert!(matches!(
            first.cleanup_expired_lease(&member, first_lease.generation),
            Ok(LeaseCleanupResult::StaleGeneration { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn catalog_directories_cannot_be_symlinked_outside_runtime_root() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        std::fs::remove_dir(store.swarms_dir_for_test()).unwrap();
        symlink(outside.path(), store.swarms_dir_for_test()).unwrap();

        let error = SwarmStore::new_in_dir(root.path()).unwrap_err();
        assert!(matches!(error, SwarmStoreError::UnsafeLayout { .. }));
        assert!(outside.path().read_dir().unwrap().next().is_none());
    }
}
