use chrono::{DateTime, Utc};
use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

macro_rules! uuid_id {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub String);

        impl $name {
            pub fn new() -> Self {
                Self(uuid::Uuid::new_v4().to_string())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl From<uuid::Uuid> for $name {
            fn from(value: uuid::Uuid) -> Self {
                Self(value.to_string())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(formatter)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                let uuid = uuid::Uuid::parse_str(value)?;
                Ok(Self(uuid.to_string()))
            }
        }

        impl Serialize for $name {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                value.parse().map_err(D::Error::custom)
            }
        }
    };
}

uuid_id!(SwarmId);
uuid_id!(AgentSessionId);
uuid_id!(AgentEventId);
uuid_id!(CoordinatorRequestId);

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct OwnershipGeneration(pub u64);

impl fmt::Display for OwnershipGeneration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for OwnershipGeneration {
    type Err = std::num::ParseIntError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse().map(Self)
    }
}

macro_rules! string_enum {
    (
        $name:ident {
            $( $(#[$variant_meta:meta])* $variant:ident => $wire:literal ),+ $(,)?
        }
    ) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $( $(#[$variant_meta])* $variant, )+
            Unknown(String),
        }

        impl $name {
            pub fn as_str(&self) -> &str {
                match self {
                    $( Self::$variant => $wire, )+
                    Self::Unknown(value) => value,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                Ok(match value.as_str() {
                    $( $wire => Self::$variant, )+
                    _ => Self::Unknown(value),
                })
            }
        }
    };
}

string_enum!(EndpointKind {
    User => "user",
    Agent => "agent",
    Runtime => "runtime",
});

string_enum!(AgentEventKind {
    Message => "message",
    UserMessage => "user_message",
    Completion => "completion",
    Failure => "failure",
    CoordinatorQuestion => "coordinator_question",
    CoordinatorReply => "coordinator_reply",
    MembershipChanged => "membership_changed",
    PauseRequested => "pause_requested",
    Closed => "closed",
});

string_enum!(WakePolicy {
    NeverWake => "never_wake",
    IfIdleStartTurn => "if_idle_start_turn",
    InterruptAndRestart => "interrupt_and_restart",
});

/// Explicit delivery mode chosen by the caller of a message tool. Semantics
/// are never inferred from message wording: the same text in two modes keeps
/// the caller's chosen behaviour.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DeliveryMode {
    /// Safe-boundary delivery; wake an idle recipient.
    Message,
    /// Safe-boundary delivery; never wake an idle recipient.
    Reminder,
    /// Cleanly cancel the recipient's current provider call and restart.
    Steer,
}

impl DeliveryMode {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Message => "message",
            Self::Reminder => "reminder",
            Self::Steer => "steer",
        }
    }

    pub fn default_wake_policy(&self) -> WakePolicy {
        match self {
            Self::Message => WakePolicy::IfIdleStartTurn,
            Self::Reminder => WakePolicy::NeverWake,
            Self::Steer => WakePolicy::InterruptAndRestart,
        }
    }
}

impl fmt::Display for DeliveryMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Resolve the explicit `delivery`/`wake` choices from a tool call. Unknown
/// values are errors — there is deliberately no content heuristic here.
///
/// Defaults follow the contract: an ordinary message wakes if idle, a reminder
/// never wakes, a steer interrupts and restarts. `wake` overrides the default
/// when the caller is allowed to choose it.
pub fn resolve_delivery_policy(
    delivery: Option<&str>,
    wake: Option<&str>,
) -> Result<(DeliveryMode, WakePolicy), String> {
    let mode = match delivery.map(str::trim).filter(|value| !value.is_empty()) {
        None | Some("message") | Some("queue") => DeliveryMode::Message,
        Some("reminder") => DeliveryMode::Reminder,
        Some("steer") => DeliveryMode::Steer,
        Some(other) => {
            return Err(format!(
                "unknown delivery mode '{other}' (message|reminder|steer)"
            ))
        }
    };
    let policy = match wake.map(str::trim).filter(|value| !value.is_empty()) {
        None | Some("auto") => mode.default_wake_policy(),
        Some("never") => WakePolicy::NeverWake,
        Some("if_idle") => WakePolicy::IfIdleStartTurn,
        Some("always") => WakePolicy::InterruptAndRestart,
        Some(other) => {
            return Err(format!(
                "unknown wake policy '{other}' (auto|never|if_idle|always)"
            ))
        }
    };
    Ok((mode, policy))
}

string_enum!(AgentLifecycleStatus {
    Spawning => "spawning",
    Running => "running",
    Idle => "idle",
    WaitingCoordinator => "waiting_coordinator",
    Paused => "paused",
    Closing => "closing",
    Closed => "closed",
    /// Somebody stopped this member by hand — double-ESC on the coordinator,
    /// or quitting Blazer with the team still running. Deliberately NOT what a
    /// close through the tool becomes when the member's runtime is slow to
    /// stop: that is still an ordinary close. This one says a person pulled
    /// the plug mid-work, which is what anyone deciding what to resume needs
    /// to know.
    ForceClosed => "force_closed",
    Crashed => "crashed",
    Completed => "completed",
    Failed => "failed",
});

pub type LifecycleStatus = AgentLifecycleStatus;

string_enum!(AgentStopCode {
    UserPause => "user_pause",
    CoordinatorPause => "coordinator_pause",
    UserClose => "user_close",
    CoordinatorClose => "coordinator_close",
    SwarmClose => "swarm_close",
    ApplicationShutdown => "application_shutdown",
    OwnershipTransferred => "ownership_transferred",
    ForceClose => "force_close",
});

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEndpoint {
    pub kind: EndpointKind,
    #[serde(default)]
    pub session_id: Option<AgentSessionId>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStopReason {
    pub code: AgentStopCode,
    #[serde(default)]
    pub detail: Option<String>,
    pub requested_by: AgentEndpoint,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    Failed { error: String },
    Paused { reason: AgentStopReason },
    Closed { reason: AgentStopReason },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEventEnvelope {
    pub version: u32,
    pub event_id: AgentEventId,
    #[serde(default)]
    pub swarm_id: Option<SwarmId>,
    pub from: AgentEndpoint,
    pub to_session_id: AgentSessionId,
    pub kind: AgentEventKind,
    pub body: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub correlation_id: Option<String>,
    #[serde(default)]
    pub reason: Option<AgentStopReason>,
    pub wake_policy: WakePolicy,
    pub created_at: DateTime<Utc>,
    pub sequence: u64,
}

impl AgentEventEnvelope {
    /// Project the semantic event into a provider-portable, sender-labelled
    /// prompt block. Persistence and UI transport retain the typed envelope.
    pub fn project_for_model(&self) -> String {
        let mut attributes = vec![
            format!("kind=\"{}\"", xml_escape(self.kind.as_str())),
            format!("from_kind=\"{}\"", xml_escape(self.from.kind.as_str())),
        ];
        if let Some(session_id) = self.from.session_id.as_ref() {
            attributes.push(format!(
                "from_session=\"{}\"",
                xml_escape(session_id.as_str())
            ));
        }
        if let Some(display_name) = self.from.display_name.as_deref() {
            attributes.push(format!("from_name=\"{}\"", xml_escape(display_name)));
        }
        if let Some(role) = self.from.role.as_deref() {
            attributes.push(format!("from_role=\"{}\"", xml_escape(role)));
        }
        if let Some(swarm_id) = self.swarm_id.as_ref() {
            attributes.push(format!("swarm_id=\"{}\"", xml_escape(swarm_id.as_str())));
        }
        if let Some(correlation_id) = self.correlation_id.as_deref() {
            attributes.push(format!("correlation_id=\"{}\"", xml_escape(correlation_id)));
        }
        format!(
            "<agent_event {}>\n{}\n</agent_event>",
            attributes.join(" "),
            xml_escape(&self.body)
        )
    }
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::any::TypeId;

    #[test]
    fn ids_are_uuid_backed_and_not_interchangeable() {
        let swarm_id = SwarmId::new();
        let session_id = AgentSessionId::new();
        let event_id = AgentEventId::new();
        let request_id = CoordinatorRequestId::new();

        assert_eq!(swarm_id, swarm_id.to_string().parse().unwrap());
        assert_eq!(session_id, session_id.to_string().parse().unwrap());
        assert_eq!(event_id, event_id.to_string().parse().unwrap());
        assert_eq!(request_id, request_id.to_string().parse().unwrap());
        assert_eq!(
            serde_json::to_value(&swarm_id).unwrap(),
            swarm_id.to_string()
        );
        assert_eq!(
            serde_json::to_value(&event_id).unwrap(),
            event_id.to_string()
        );
        assert!("not-a-uuid".parse::<SwarmId>().is_err());
        assert_ne!(TypeId::of::<SwarmId>(), TypeId::of::<AgentSessionId>());
        assert_ne!(
            TypeId::of::<AgentEventId>(),
            TypeId::of::<CoordinatorRequestId>()
        );
    }

    #[test]
    fn every_domain_enum_round_trips() {
        for kind in [
            AgentEventKind::Message,
            AgentEventKind::UserMessage,
            AgentEventKind::Completion,
            AgentEventKind::Failure,
            AgentEventKind::CoordinatorQuestion,
            AgentEventKind::CoordinatorReply,
            AgentEventKind::MembershipChanged,
            AgentEventKind::PauseRequested,
            AgentEventKind::Closed,
        ] {
            let encoded = serde_json::to_value(&kind).unwrap();
            assert_eq!(
                serde_json::from_value::<AgentEventKind>(encoded).unwrap(),
                kind
            );
        }

        for policy in [
            WakePolicy::NeverWake,
            WakePolicy::IfIdleStartTurn,
            WakePolicy::InterruptAndRestart,
        ] {
            let encoded = serde_json::to_value(&policy).unwrap();
            assert_eq!(
                serde_json::from_value::<WakePolicy>(encoded).unwrap(),
                policy
            );
        }

        for endpoint_kind in [
            EndpointKind::User,
            EndpointKind::Agent,
            EndpointKind::Runtime,
        ] {
            let encoded = serde_json::to_value(&endpoint_kind).unwrap();
            assert_eq!(
                serde_json::from_value::<EndpointKind>(encoded).unwrap(),
                endpoint_kind
            );
        }

        for status in [
            AgentLifecycleStatus::Spawning,
            AgentLifecycleStatus::Running,
            AgentLifecycleStatus::Idle,
            AgentLifecycleStatus::WaitingCoordinator,
            AgentLifecycleStatus::Paused,
            AgentLifecycleStatus::Closing,
            AgentLifecycleStatus::Closed,
            AgentLifecycleStatus::Crashed,
            AgentLifecycleStatus::Completed,
            AgentLifecycleStatus::Failed,
        ] {
            let encoded = serde_json::to_value(&status).unwrap();
            assert_eq!(
                serde_json::from_value::<AgentLifecycleStatus>(encoded).unwrap(),
                status
            );
        }

        let endpoint = AgentEndpoint {
            kind: EndpointKind::Agent,
            session_id: Some(AgentSessionId::new()),
            display_name: Some("researcher-luna".into()),
            role: Some("investigate".into()),
        };
        let stop_reason = AgentStopReason {
            code: AgentStopCode::CoordinatorClose,
            detail: Some("finished".into()),
            requested_by: endpoint.clone(),
        };
        for outcome in [
            TurnOutcome::Completed,
            TurnOutcome::Failed {
                error: "provider failed".into(),
            },
            TurnOutcome::Paused {
                reason: stop_reason.clone(),
            },
            TurnOutcome::Closed {
                reason: stop_reason.clone(),
            },
        ] {
            let encoded = serde_json::to_value(&outcome).unwrap();
            assert_eq!(
                serde_json::from_value::<TurnOutcome>(encoded).unwrap(),
                outcome
            );
        }

        for code in [
            AgentStopCode::UserPause,
            AgentStopCode::CoordinatorPause,
            AgentStopCode::UserClose,
            AgentStopCode::CoordinatorClose,
            AgentStopCode::SwarmClose,
            AgentStopCode::ApplicationShutdown,
            AgentStopCode::OwnershipTransferred,
            AgentStopCode::ForceClose,
        ] {
            let encoded = serde_json::to_value(&code).unwrap();
            assert_eq!(
                serde_json::from_value::<AgentStopCode>(encoded).unwrap(),
                code
            );
        }
    }

    #[test]
    fn unknown_future_wire_variants_use_explicit_unknown_values() {
        macro_rules! preserves_unknown_wire_value {
            ($type:ty, $wire:literal) => {{
                let value: $type = serde_json::from_str(&format!("\"{}\"", $wire)).unwrap();
                assert_eq!(value.as_str(), $wire);
                assert_eq!(
                    serde_json::to_string(&value).unwrap(),
                    format!("\"{}\"", $wire)
                );
            }};
        }

        preserves_unknown_wire_value!(EndpointKind, "future_endpoint");
        preserves_unknown_wire_value!(AgentEventKind, "future_event");
        preserves_unknown_wire_value!(WakePolicy, "future_wake");
        preserves_unknown_wire_value!(AgentLifecycleStatus, "future_status");
        preserves_unknown_wire_value!(AgentStopCode, "future_stop_code");
    }

    #[test]
    fn delivery_mode_defaults_follow_the_explicit_contract() {
        assert_eq!(
            resolve_delivery_policy(None, None).unwrap(),
            (DeliveryMode::Message, WakePolicy::IfIdleStartTurn)
        );
        assert_eq!(
            resolve_delivery_policy(Some("message"), None).unwrap(),
            (DeliveryMode::Message, WakePolicy::IfIdleStartTurn)
        );
        assert_eq!(
            resolve_delivery_policy(Some("reminder"), None).unwrap(),
            (DeliveryMode::Reminder, WakePolicy::NeverWake)
        );
        assert_eq!(
            resolve_delivery_policy(Some("steer"), None).unwrap(),
            (DeliveryMode::Steer, WakePolicy::InterruptAndRestart)
        );
        // The legacy `queue` name is a message alias, never a separate mode.
        assert_eq!(
            resolve_delivery_policy(Some("queue"), None).unwrap(),
            (DeliveryMode::Message, WakePolicy::IfIdleStartTurn)
        );
    }

    #[test]
    fn an_explicit_wake_choice_overrides_the_mode_default() {
        assert_eq!(
            resolve_delivery_policy(Some("message"), Some("never")).unwrap(),
            (DeliveryMode::Message, WakePolicy::NeverWake)
        );
        assert_eq!(
            resolve_delivery_policy(Some("reminder"), Some("if_idle")).unwrap(),
            (DeliveryMode::Reminder, WakePolicy::IfIdleStartTurn)
        );
        assert_eq!(
            resolve_delivery_policy(Some("message"), Some("always")).unwrap(),
            (DeliveryMode::Message, WakePolicy::InterruptAndRestart)
        );
        assert_eq!(
            resolve_delivery_policy(None, Some("auto")).unwrap(),
            (DeliveryMode::Message, WakePolicy::IfIdleStartTurn)
        );
    }

    #[test]
    fn the_same_text_in_two_explicit_modes_keeps_the_callers_choice() {
        // "stop" is a steer only when the caller SAYS so; as a reminder it
        // queues without interrupting, and as a message it wakes if idle.
        let (_reminder_mode, reminder_wake) =
            resolve_delivery_policy(Some("reminder"), None).unwrap();
        let (_message_mode, message_wake) =
            resolve_delivery_policy(Some("message"), None).unwrap();
        let (_steer_mode, steer_wake) = resolve_delivery_policy(Some("steer"), None).unwrap();
        assert_eq!(reminder_wake, WakePolicy::NeverWake);
        assert_eq!(message_wake, WakePolicy::IfIdleStartTurn);
        assert_eq!(steer_wake, WakePolicy::InterruptAndRestart);
    }

    #[test]
    fn unknown_delivery_and_wake_values_are_errors_not_heuristics() {
        assert!(resolve_delivery_policy(Some("urgent"), None).is_err());
        assert!(resolve_delivery_policy(None, Some("sometimes")).is_err());
        assert!(resolve_delivery_policy(Some("steer"), Some("urgent")).is_err());
    }

    #[test]
    fn turn_outcome_rejects_unknown_future_variant() {
        assert!(serde_json::from_str::<TurnOutcome>("\"future_outcome\"").is_err());
    }

    #[test]
    fn event_envelope_round_trips_and_model_projection_keeps_sender_identity() {
        let first = AgentEventEnvelope {
            version: 1,
            event_id: AgentEventId::new(),
            swarm_id: Some(SwarmId::new()),
            from: AgentEndpoint {
                kind: EndpointKind::Agent,
                session_id: Some(AgentSessionId::new()),
                display_name: Some("researcher-luna".into()),
                role: Some("investigate".into()),
            },
            to_session_id: AgentSessionId::new(),
            kind: AgentEventKind::Message,
            body: "same text".into(),
            description: Some("finding".into()),
            correlation_id: None,
            reason: None,
            wake_policy: WakePolicy::IfIdleStartTurn,
            created_at: Utc::now(),
            sequence: 7,
        };
        let mut second = first.clone();
        second.event_id = AgentEventId::new();
        second.from.session_id = Some(AgentSessionId::new());
        second.from.display_name = Some("builder-terra".into());

        let encoded = serde_json::to_value(&first).unwrap();
        assert_eq!(
            serde_json::from_value::<AgentEventEnvelope>(encoded).unwrap(),
            first
        );
        let first_projection = first.project_for_model();
        let second_projection = second.project_for_model();
        assert_ne!(first_projection, second_projection);
        assert!(first_projection.contains("researcher-luna"));
        assert!(second_projection.contains("builder-terra"));
        assert!(first_projection.contains("same text"));
    }

    /// What the model is shown must let it answer "who is this from, which
    /// team, and what is it about". The sender's KIND separates a peer from
    /// the user or the host, and the correlation id is the only way to tell
    /// which of two open questions a reply belongs to once the in-process
    /// waiter is gone — after a restart, or across processes.
    #[test]
    fn the_projection_names_the_sender_kind_and_what_it_answers() {
        let event = AgentEventEnvelope {
            version: 1,
            event_id: AgentEventId::new(),
            swarm_id: Some(SwarmId::new()),
            from: AgentEndpoint {
                kind: EndpointKind::User,
                session_id: Some(AgentSessionId::new()),
                display_name: Some("javiju".into()),
                role: None,
            },
            to_session_id: AgentSessionId::new(),
            kind: AgentEventKind::CoordinatorReply,
            body: "use the second option".into(),
            description: None,
            correlation_id: Some("req-42".into()),
            reason: None,
            wake_policy: WakePolicy::IfIdleStartTurn,
            created_at: Utc::now(),
            sequence: 1,
        };

        let projected = event.project_for_model();
        assert!(
            projected.contains(&format!("from_kind=\"{}\"", EndpointKind::User.as_str())),
            "the sender kind must be projected: {projected}"
        );
        assert!(
            projected.contains("correlation_id=\"req-42\""),
            "a reply must say which request it answers: {projected}"
        );
    }

    #[test]
    fn event_ids_are_not_session_ids() {
        fn takes_event_id(_: AgentEventId) {}

        takes_event_id(AgentEventId::new());
        let _: fn(AgentEventId) = takes_event_id;
        assert_ne!(TypeId::of::<AgentEventId>(), TypeId::of::<AgentSessionId>());
    }
}
