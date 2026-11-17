//! Wire types shared by the headless agent host and its clients.
//!
//! The host, `blazer run`, `blazer agents …` and `blazer mcp` all live in this
//! binary, so this is a private protocol: one JSON object per line over a Unix
//! socket (a named pipe on Windows). Keeping it in its own module is what lets
//! the socket layer, the CLI and the MCP wrapper agree without importing each
//! other.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The wire default for `Request::Start::coauthor`: an agent that says nothing
/// about it keeps the environment's answer.
pub(crate) fn coauthor_default() -> bool {
    true
}

/// What a client asks the host to do.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Start an agent. The host answers once the agent has a name and a
    /// session, not when it finishes.
    Start {
        prompt: String,
        cwd: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        profile: Option<String>,
        /// `direct` or `server`: the connection this agent runs on, whatever
        /// `client.toml` says. Absent follows the file.
        #[serde(default)]
        connection: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        max_cost: Option<f64>,
        #[serde(default)]
        max_steps: Option<usize>,
        /// `cli` or `mcp`. Persisted with the session so the TUI can badge it.
        origin: String,
        /// MCP (and `blazer run --wait-replies`) answer permissions and
        /// questions. Plain CLI runs reject them with a reason.
        #[serde(default)]
        wait_replies: bool,
        /// Whether the commits this agent makes carry the Blazer co-author
        /// line. Default true: the environment (`BLAZER_COAUTHOR`) decides.
        #[serde(default = "coauthor_default")]
        coauthor: bool,
    },
    List,
    Show {
        name: String,
        #[serde(default)]
        since: Option<u64>,
    },
    /// Block until one agent stops. The host streams events; the client is
    /// expected to read until the process is interrupted.
    Watch {
        #[serde(default)]
        names: Vec<String>,
        #[serde(default)]
        events: bool,
        /// The client confirms each stop it really showed with an `AckStop`
        /// line on this same connection, and only those leave the queue. A
        /// client that leaves this false (one built before it existed) has
        /// each stop counted as delivered once it is written to the socket.
        #[serde(default)]
        ack: bool,
        /// Also send a `state` line for every agent whose status, step or
        /// pending request changes, and one per agent when the watch opens:
        /// a screen that shows the agents reads them from here instead of
        /// asking for `list` every second. It takes no stop out of the queue.
        #[serde(default)]
        states: bool,
    },
    /// Answer with the oldest stop still queued for these agents (all when
    /// `names` is empty), waiting up to `timeout_ms` for one. The stop stays
    /// queued until the client sends `AckStop`: a client that dies between
    /// the two gets it again on its next call instead of losing it.
    NextStop {
        #[serde(default)]
        names: Vec<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    /// The client showed this stop to whoever drives the agent; take it out
    /// of the queue.
    AckStop {
        name: String,
        seq: u64,
    },
    Reply {
        name: String,
        id: String,
        /// `allow`, `deny` or `answer`.
        decision: String,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        answer: Option<String>,
    },
    Send {
        name: String,
        message: String,
    },
    Stop {
        name: String,
    },
    Ping,
    /// Test/maintenance hook: stop every agent and close the host.
    Shutdown,
}

/// What the host answers.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Ack,
    Started {
        name: String,
        session_id: String,
        queued: bool,
    },
    Agents {
        agents: Vec<AgentSummary>,
        #[serde(default)]
        max_concurrent: usize,
        /// What the day has cost in total, from the spending ledger — every
        /// program's calls, not only this host's. `None` when the ledger is
        /// not active.
        #[serde(default)]
        spend_today_usd: Option<f64>,
        /// Calls of the day nobody could price. They are not in the total, so
        /// a nonzero count means the real figure is higher.
        #[serde(default)]
        spend_today_unpriced: u64,
    },
    Agent {
        agent: AgentSummary,
        events: Vec<TraceRecord>,
    },
    /// One stop event, in `watch` streams and as the answer to `agent_wait`.
    Event { event: StopEvent },
    /// One agent as it is now (`watch` with `states`). The summary `List`
    /// shows, children aside: these lines are frequent and a directory scan
    /// per line is not worth it.
    State { agent: AgentSummary },
    /// `NextStop` waited its whole timeout and no stop came.
    TimedOut,
    /// One live trace line (`watch --events`).
    Trace { record: TraceRecord },
    Error { message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentSummary {
    pub name: String,
    pub session_id: String,
    /// `queued`, `running`, `waiting_permission`, `waiting_question`,
    /// `finished`, `budget`, `context_full`, `error`, `stopped`, `crashed`.
    pub status: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub cwd: String,
    pub mode: String,
    pub origin: String,
    pub started_at: String,
    pub updated_at: String,
    /// What the agent is doing right now, for `list`/`show`.
    pub current: Option<String>,
    pub cost_usd: Option<f64>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub context_tokens: u64,
    /// The model's window for this agent, when it is known: the ring that
    /// shows how full the context is needs a percentage, not a count.
    #[serde(default)]
    pub context_window: Option<u64>,
    /// The profile the agent runs, when it was launched with one.
    #[serde(default)]
    pub profile: Option<String>,
    /// `direct` or `server`: the connection the agent resolved when it
    /// started, so `list` and the Deck know where its model calls go.
    #[serde(default)]
    pub connection: Option<String>,
    pub queued: bool,
    /// The permission or question it is waiting on, if any.
    pub pending: Option<PendingInfo>,
    /// The last finished-turn report, kept so `list` can show the outcome.
    pub report: Option<RunReport>,
    /// Children this agent launched (sub-agents and swarm members), hung under
    /// their parent. Live ones come from the core registry; finished ones from
    /// their on-disk sidecar.
    #[serde(default)]
    pub children: Vec<ChildSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChildSummary {
    pub name: String,
    pub session_id: String,
    pub agent_type: String,
    #[serde(default)]
    pub objective: String,
    pub status: String,
    #[serde(default)]
    pub current: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingInfo {
    pub id: String,
    /// `permission` or `question`.
    pub kind: String,
    pub tool: Option<String>,
    pub args: Option<Value>,
    pub question: Option<String>,
    pub options: Vec<String>,
    pub risk_warning: Option<String>,
}

/// What `finished` carries: enough for the launching agent to review the work
/// without reading the whole transcript.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunReport {
    pub response: String,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub diff_stat: Option<String>,
    #[serde(default)]
    pub outside_paths: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<PermissionNote>,
    #[serde(default)]
    pub questions: Vec<QuestionNote>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    /// Why the turn ended when it was not a plain finish.
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PermissionNote {
    pub id: String,
    pub tool: String,
    pub args: Value,
    /// `allow`, `deny`, `denied_by_policy`, or `auto_rejected_no_one_to_ask`.
    pub decision: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuestionNote {
    pub id: String,
    pub question: String,
    pub options: Vec<String>,
    #[serde(default)]
    pub answer: Option<String>,
    /// False when nobody was there to answer and the agent was told to decide.
    pub answered: bool,
}

/// Every event that stops an agent, with the detail its surface needs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StopKind {
    Finished { report: RunReport },
    Permission {
        id: String,
        tool: String,
        args: Value,
        #[serde(default)]
        risk_warning: Option<String>,
        /// False when nobody could answer and the host already rejected it.
        #[serde(default)]
        answerable: bool,
    },
    Question {
        id: String,
        question: String,
        options: Vec<String>,
        allow_freeform: bool,
        /// False when nobody could answer and the host told the model to decide.
        #[serde(default)]
        answerable: bool,
    },
    ContextFull {
        context_tokens: u64,
        max_context_tokens: u64,
    },
    Budget {
        cost_usd: Option<f64>,
        max_cost: Option<f64>,
        reason: String,
    },
    Error {
        message: String,
    },
    Stopped,
    Crashed {
        message: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StopEvent {
    pub seq: u64,
    pub agent: String,
    pub ts: String,
    #[serde(flatten)]
    pub body: StopKind,
}

/// A line of the live trace (`agents show`, `watch --events`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceRecord {
    /// Which agent wrote this line. One host runs several agents, so a
    /// surface following one of them has to know whose line it is (encargo
    /// 44, point 4).
    #[serde(default)]
    pub agent: String,
    pub seq: u64,
    pub ts: String,
    /// `text`, `tool_started`, `tool_finished`, `permission`, `question`,
    /// `notice`.
    pub kind: String,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_event_is_one_flat_json_object() {
        // `watch --jsonl` prints one object per line, so the kind has to sit
        // beside the envelope rather than nested under it.
        let event = StopEvent {
            seq: 7,
            agent: "agente-1".into(),
            ts: "2026-11-15T00:00:00Z".into(),
            body: StopKind::Finished {
                report: RunReport {
                    response: "hecho".into(),
                    ..Default::default()
                },
            },
        };
        let encoded = serde_json::to_value(&event).unwrap();
        assert_eq!(encoded["kind"], "finished");
        assert_eq!(encoded["seq"], 7);
        assert_eq!(encoded["report"]["response"], "hecho");
        assert!(encoded.get("body").is_none());
    }

    #[test]
    fn an_old_request_without_optional_fields_still_parses() {
        let parsed: Request = serde_json::from_str(
            r#"{"type":"start","prompt":"hola","cwd":"/tmp","origin":"cli"}"#,
        )
        .unwrap();
        match parsed {
            Request::Start {
                wait_replies,
                max_cost,
                ..
            } => {
                assert!(!wait_replies);
                assert_eq!(max_cost, None);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// The connection is chosen per agent, so it travels in the start order.
    /// An order written before it existed means "whatever `client.toml` says".
    #[test]
    fn a_start_request_carries_the_connection_it_was_given() {
        let with: Request = serde_json::from_str(
            r#"{"type":"start","prompt":"hola","cwd":"/tmp","origin":"cli","connection":"server"}"#,
        )
        .unwrap();
        match with {
            Request::Start { connection, .. } => assert_eq!(connection.as_deref(), Some("server")),
            other => panic!("unexpected {other:?}"),
        }
        let without: Request = serde_json::from_str(
            r#"{"type":"start","prompt":"hola","cwd":"/tmp","origin":"cli"}"#,
        )
        .unwrap();
        match without {
            Request::Start { connection, .. } => assert_eq!(connection, None),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// The fields the Deck needed are additive on both sides: an old client
    /// reads an answer from this host, and this host reads an old request.
    #[test]
    fn the_new_fields_do_not_break_either_side_of_the_protocol() {
        let list: Response =
            serde_json::from_str(r#"{"type":"agents","agents":[],"max_concurrent":3}"#).unwrap();
        match list {
            Response::Agents {
                spend_today_usd,
                spend_today_unpriced,
                ..
            } => {
                assert_eq!(spend_today_usd, None);
                assert_eq!(spend_today_unpriced, 0);
            }
            other => panic!("unexpected {other:?}"),
        }
        // A watch built before `states` existed asks for none.
        let watch: Request = serde_json::from_str(r#"{"type":"watch","ack":true}"#).unwrap();
        match watch {
            Request::Watch { states, ack, .. } => {
                assert!(ack);
                assert!(!states);
            }
            other => panic!("unexpected {other:?}"),
        }
        // An agent summary from this host, read by a client that ignores what
        // it does not know: the extra fields are simply not there for it.
        let summary = serde_json::json!({
            "name": "agente-1",
            "session_id": "s",
            "status": "finished",
            "model": null,
            "provider": null,
            "cwd": "/tmp",
            "mode": "auto",
            "origin": "deck",
            "started_at": "t",
            "updated_at": "t",
            "current": null,
            "cost_usd": null,
            "input_tokens": 0,
            "output_tokens": 0,
            "context_tokens": 0,
            "queued": false,
            "pending": null,
            "report": null,
        });
        let parsed: AgentSummary = serde_json::from_value(summary).unwrap();
        assert_eq!(parsed.origin, "deck");
        assert_eq!(parsed.context_window, None);
        assert_eq!(parsed.profile, None);
    }
}
