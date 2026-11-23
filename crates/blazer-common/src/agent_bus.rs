//! The wire protocol between the agent host and its clients.
//!
//! The host is the process that keeps agents alive without a screen. `blazer
//! run`, `blazer agents …` and `blazer mcp` are its clients; so are the Fenix
//! Deck plugin, FenixPad and Nexus, which is why this module is public and
//! documented here rather than being an agreement between files of one binary.
//!
//! # Transport
//!
//! One JSON object per line, tagged by `type`, in both directions.
//!
//! The agents folder is `~/.blazer/agents`, or whatever `BLAZER_AGENTS_DIR`
//! names. On Unix the socket does **not** live under it: a Unix socket path
//! holds about 108 bytes and a person's folder can be deeper than that, so the
//! real host derives a short one from the folder — `<hash>.sock` under
//! `$XDG_RUNTIME_DIR/blazer`, or under `<temp>/blazer-<uid>` when there is no
//! session runtime directory. The hash is FNV-1a of the folder's canonical
//! path, so every client of one host computes the same socket. A `host.sock`
//! inside the folder itself is what an embedded host given an explicit
//! directory uses (tests, a host kept inside another program), never the
//! installed one.
//! On Windows there is no path at all: a named pipe, `\\.\pipe\blazer-agents-
//! <user>` (`USERNAME`, or `default` when the variable is unset).
//!
//! A client connects, writes one line and reads one line back. When nothing
//! answers, `blazer` starts the host itself (`blazer agents serve --daemon`,
//! with `BLAZER_AGENTS_DIR` naming the folder); a client outside `blazer` does
//! the same or waits for one already running. **One request per connection**,
//! with one exception: `watch` keeps its connection open and streams lines on
//! it.
//!
//! # Requests and their answers
//!
//! | Request | Answer |
//! |---|---|
//! | `start` | `started` (the agent's real name, its session, whether it is queued) once the agent exists — not when it finishes. `error` when the order is refused (bad origin, missing folder, unknown profile). |
//! | `list` | `agents`: every agent with its summary, the concurrency limit and today's spend. |
//! | `show` | `agent`: one summary plus its trace lines. `error` when there is no such agent. |
//! | `watch` | `ok`, then `event` per stop, `state` per agent change (only with `states`) and `trace` (only with `events`), until the client closes. The same connection carries the client's `ack_stop` lines. |
//! | `next_stop` | `event` with the oldest queued stop, or `timed_out` after `timeout_ms`. The stop stays queued until `ack_stop`. |
//! | `ack_stop` | `ack`. Without it the stop is delivered again. |
//! | `reply` | `ack`, or `error` when the agent is not waiting on that id. |
//! | `send` | `ack`: the message joins the agent's queue. |
//! | `stop` | `ack`: the agent's turn is cancelled. |
//! | `ping` | `ok`. |
//! | `shutdown` | `ack`, and then the host stops every agent and closes. |
//! | `profiles` | `profiles`: the `[agents.<name>]` profiles this machine can run, for `cwd` and the person's global config. |
//!
//! Every line the host cannot answer as asked is an `error` with a message
//! meant to be read by a person, not a dropped connection.
//!
//! # What is optional
//!
//! A client must survive a host that does not know a field yet, so the fields
//! a screen reads are optional on the wire and their absence has a meaning:
//!
//! * `origin` (in `start` and in an agent summary) — the short name of the
//!   surface that launched the agent. A summary without it is shown with no
//!   badge rather than as "cli"; a `start` without it is refused with a reason,
//!   because the badge would be a lie either way.
//! * `states` in `watch` — absent means no `state` lines: ask `list` instead.
//! * `context_window` — absent means the size of the model's window is not
//!   known, so show the token count and no percentage.
//! * `profile` — absent means the agent runs on its provider's own model.
//! * `spend_today_usd` / `spend_today_unpriced` — absent means nothing is
//!   known about today's spending; show nothing rather than zero.
//!
//! The rest of the summary is required: a client that cannot read it should
//! say so instead of drawing a half agent.
//!
//! # Two rules that are the protocol's, not one plugin's
//!
//! 1. **An observer that only watches never sends `ack_stop`.** Only the
//!    surface that actually drives the agent — the one that will answer its
//!    permissions and questions — confirms a stop, because confirming takes it
//!    out of the queue for everyone else. A Deck panel or a status bar shows
//!    stops and acks none of them. It also opens `watch` with `ack: true`: a
//!    watch without it has each stop counted as delivered the moment it is
//!    written, which takes it from the surface that does drive the agent.
//! 2. **A client that approves a permission for a human must require a
//!    deliberate act** — a long press, a confirm, a second key — never a
//!    default, a timeout or the release of a press that started by accident.
//!    `reply` is the same authority as answering the permission on the machine
//!    the agent runs on; a screen that answers it on a brush of the sleeve
//!    hands the agent a tool nobody chose.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The wire default for `Request::Start::coauthor`: an agent that says nothing
/// about it keeps the environment's answer.
pub fn coauthor_default() -> bool {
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
        #[serde(default)]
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
    /// The `[agents.<name>]` profiles this machine can run, so a launcher can
    /// offer them instead of guessing a name. `cwd` adds the project's own
    /// config; without it only the person's global one is read.
    Profiles {
        #[serde(default)]
        cwd: Option<String>,
    },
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
    /// The `[agents.<name>]` profiles this machine can run. It carries no key
    /// and no token: whoever asks may print it.
    Profiles { profiles: Vec<ProfileSummary> },
}

/// One `[agents.<name>]` profile as a launcher may pick it.
///
/// `provider` and `model` are optional because a profile inherits them when it
/// does not name them, and saying which it is beats an empty string that reads
/// like a provider called "".
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileSummary {
    /// The name to pass back in `start.profile`.
    pub name: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// What the person wrote about it in the config, if anything.
    #[serde(default)]
    pub description: Option<String>,
    /// The reasoning effort the profile pins, when it pins one.
    #[serde(default)]
    pub reasoning_effort: Option<String>,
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
    #[serde(default)]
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

    /// The JSON is the contract: these strings are what the Deck and every
    /// other client reads. A renamed key, a key that disappears when it is
    /// empty or a new required field shows up here first.
    fn round_trip<T>(value: T, line: &str)
    where
        T: Serialize + serde::de::DeserializeOwned,
    {
        let encoded = serde_json::to_string(&value).expect("encodes");
        assert_eq!(encoded, line, "the encoder no longer writes the agreed JSON");
        let decoded: T = serde_json::from_str(line).expect("reads the agreed JSON");
        assert_eq!(
            serde_json::to_string(&decoded).expect("re-encodes"),
            line,
            "a decoded line no longer encodes back to itself"
        );
    }

    const AGREED_AGENT: &str = r#"{"name":"agente-1","session_id":"s-1","status":"waiting_permission","model":"gpt-5","provider":"openai","cwd":"/home/j/trabajo","mode":"auto","origin":"deck","started_at":"2026-11-23T10:00:00Z","updated_at":"2026-11-23T10:01:00Z","current":"leyendo src/main.rs","cost_usd":0.5,"input_tokens":1200,"output_tokens":300,"context_tokens":1500,"context_window":200000,"profile":"barato","connection":"direct","queued":false,"pending":{"id":"p1","kind":"permission","tool":"bash","args":{"command":"ls"},"question":null,"options":[],"risk_warning":null},"report":null,"children":[{"name":"hijo","session_id":"s-2","agent_type":"execute","objective":"arregla el build","status":"running","current":null}]}"#;

    const AGREED_TRACE: &str = r#"{"agent":"agente-1","seq":3,"ts":"2026-11-23T10:00:30Z","kind":"tool_started","tool":"bash","text":"ls"}"#;

    #[test]
    fn every_request_round_trips_through_the_agreed_json() {
        let requests: Vec<(Request, &str)> = vec![
            (
                Request::Start {
                    prompt: "revisa el PR".into(),
                    cwd: "/home/j/trabajo".into(),
                    model: Some("gpt-5".into()),
                    provider: Some("openai".into()),
                    mode: Some("auto".into()),
                    profile: Some("barato".into()),
                    connection: Some("direct".into()),
                    name: Some("revision".into()),
                    max_cost: Some(2.5),
                    max_steps: Some(40),
                    origin: "deck".into(),
                    wait_replies: true,
                    coauthor: false,
                },
                r#"{"type":"start","prompt":"revisa el PR","cwd":"/home/j/trabajo","model":"gpt-5","provider":"openai","mode":"auto","profile":"barato","connection":"direct","name":"revision","max_cost":2.5,"max_steps":40,"origin":"deck","wait_replies":true,"coauthor":false}"#,
            ),
            (Request::List, r#"{"type":"list"}"#),
            (
                Request::Show {
                    name: "agente-1".into(),
                    since: Some(7),
                },
                r#"{"type":"show","name":"agente-1","since":7}"#,
            ),
            (
                Request::Watch {
                    names: vec!["agente-1".into()],
                    events: true,
                    ack: true,
                    states: true,
                },
                r#"{"type":"watch","names":["agente-1"],"events":true,"ack":true,"states":true}"#,
            ),
            (
                Request::NextStop {
                    names: vec!["agente-1".into()],
                    timeout_ms: Some(30_000),
                },
                r#"{"type":"next_stop","names":["agente-1"],"timeout_ms":30000}"#,
            ),
            (
                Request::AckStop {
                    name: "agente-1".into(),
                    seq: 7,
                },
                r#"{"type":"ack_stop","name":"agente-1","seq":7}"#,
            ),
            (
                Request::Reply {
                    name: "agente-1".into(),
                    id: "p1".into(),
                    decision: "allow".into(),
                    reason: Some("lo pediste".into()),
                    answer: None,
                },
                r#"{"type":"reply","name":"agente-1","id":"p1","decision":"allow","reason":"lo pediste","answer":null}"#,
            ),
            (
                Request::Send {
                    name: "agente-1".into(),
                    message: "hola".into(),
                },
                r#"{"type":"send","name":"agente-1","message":"hola"}"#,
            ),
            (
                Request::Stop {
                    name: "agente-1".into(),
                },
                r#"{"type":"stop","name":"agente-1"}"#,
            ),
            (Request::Ping, r#"{"type":"ping"}"#),
            (Request::Shutdown, r#"{"type":"shutdown"}"#),
            (
                Request::Profiles {
                    cwd: Some("/home/j/trabajo".into()),
                },
                r#"{"type":"profiles","cwd":"/home/j/trabajo"}"#,
            ),
            (
                Request::Profiles { cwd: None },
                r#"{"type":"profiles","cwd":null}"#,
            ),
        ];
        for (request, line) in requests {
            round_trip(request, line);
        }
    }

    #[test]
    fn every_response_round_trips_through_the_agreed_json() {
        let responses: Vec<(Response, String)> = vec![
            (Response::Ok, r#"{"type":"ok"}"#.into()),
            (Response::Ack, r#"{"type":"ack"}"#.into()),
            (
                Response::Started {
                    name: "agente-1".into(),
                    session_id: "s-1".into(),
                    queued: false,
                },
                r#"{"type":"started","name":"agente-1","session_id":"s-1","queued":false}"#.into(),
            ),
            (
                Response::Agents {
                    agents: vec![serde_json::from_str(AGREED_AGENT).unwrap()],
                    max_concurrent: 3,
                    spend_today_usd: Some(1.25),
                    spend_today_unpriced: 2,
                },
                format!(
                    r#"{{"type":"agents","agents":[{AGREED_AGENT}],"max_concurrent":3,"spend_today_usd":1.25,"spend_today_unpriced":2}}"#
                ),
            ),
            (
                Response::Agent {
                    agent: serde_json::from_str(AGREED_AGENT).unwrap(),
                    events: vec![serde_json::from_str(AGREED_TRACE).unwrap()],
                },
                format!(
                    r#"{{"type":"agent","agent":{AGREED_AGENT},"events":[{AGREED_TRACE}]}}"#
                ),
            ),
            (
                Response::State {
                    agent: serde_json::from_str(AGREED_AGENT).unwrap(),
                },
                format!(r#"{{"type":"state","agent":{AGREED_AGENT}}}"#),
            ),
            (Response::TimedOut, r#"{"type":"timed_out"}"#.into()),
            (
                Response::Trace {
                    record: serde_json::from_str(AGREED_TRACE).unwrap(),
                },
                format!(r#"{{"type":"trace","record":{AGREED_TRACE}}}"#),
            ),
            (
                Response::Error {
                    message: "no hay un agente llamado «agente-1»".into(),
                },
                r#"{"type":"error","message":"no hay un agente llamado «agente-1»"}"#.into(),
            ),
            (
                Response::Profiles {
                    profiles: vec![
                        ProfileSummary {
                            name: "barato".into(),
                            provider: Some("opencode-go".into()),
                            model: Some("deepseek-v4.1-flash".into()),
                            description: Some("rápido y barato".into()),
                            reasoning_effort: Some("low".into()),
                        },
                        ProfileSummary {
                            name: "hereda".into(),
                            provider: None,
                            model: None,
                            description: None,
                            reasoning_effort: None,
                        },
                    ],
                },
                r#"{"type":"profiles","profiles":[{"name":"barato","provider":"opencode-go","model":"deepseek-v4.1-flash","description":"rápido y barato","reasoning_effort":"low"},{"name":"hereda","provider":null,"model":null,"description":null,"reasoning_effort":null}]}"#.into(),
            ),
        ];
        let event = StopEvent {
            seq: 7,
            agent: "agente-1".into(),
            ts: "2026-11-23T10:02:00Z".into(),
            body: StopKind::Stopped,
        };
        let mut all = responses;
        all.push((
            Response::Event { event },
            r#"{"type":"event","event":{"seq":7,"agent":"agente-1","ts":"2026-11-23T10:02:00Z","kind":"stopped"}}"#.into(),
        ));
        for (response, line) in all {
            round_trip(response, &line);
        }
    }

    #[test]
    fn every_stop_event_round_trips_through_the_agreed_json() {
        let events: Vec<(StopEvent, &str)> = vec![
            (
                StopEvent {
                    seq: 7,
                    agent: "agente-1".into(),
                    ts: "2026-11-23T10:02:00Z".into(),
                    body: StopKind::Finished {
                        report: RunReport {
                            response: "hecho".into(),
                            changed_files: vec!["src/main.rs".into()],
                            diff_stat: Some("1 file changed".into()),
                            outside_paths: vec![],
                            permissions: vec![PermissionNote {
                                id: "p1".into(),
                                tool: "bash".into(),
                                args: serde_json::json!({"command": "ls"}),
                                decision: "allow".into(),
                                reason: None,
                            }],
                            questions: vec![QuestionNote {
                                id: "q1".into(),
                                question: "¿sigo?".into(),
                                options: vec!["sí".into(), "no".into()],
                                answer: Some("sí".into()),
                                answered: true,
                            }],
                            cost_usd: Some(0.5),
                            input_tokens: 1200,
                            output_tokens: 300,
                            stop_reason: None,
                            error: None,
                        },
                    },
                },
                r#"{"seq":7,"agent":"agente-1","ts":"2026-11-23T10:02:00Z","kind":"finished","report":{"response":"hecho","changed_files":["src/main.rs"],"diff_stat":"1 file changed","outside_paths":[],"permissions":[{"id":"p1","tool":"bash","args":{"command":"ls"},"decision":"allow","reason":null}],"questions":[{"id":"q1","question":"¿sigo?","options":["sí","no"],"answer":"sí","answered":true}],"cost_usd":0.5,"input_tokens":1200,"output_tokens":300,"stop_reason":null,"error":null}}"#,
            ),
            (
                StopEvent {
                    seq: 8,
                    agent: "agente-1".into(),
                    ts: "2026-11-23T10:02:00Z".into(),
                    body: StopKind::Permission {
                        id: "p1".into(),
                        tool: "bash".into(),
                        args: serde_json::json!({"command": "rm -rf build"}),
                        risk_warning: Some("borra cosas".into()),
                        answerable: true,
                    },
                },
                r#"{"seq":8,"agent":"agente-1","ts":"2026-11-23T10:02:00Z","kind":"permission","id":"p1","tool":"bash","args":{"command":"rm -rf build"},"risk_warning":"borra cosas","answerable":true}"#,
            ),
            (
                StopEvent {
                    seq: 9,
                    agent: "agente-1".into(),
                    ts: "2026-11-23T10:02:00Z".into(),
                    body: StopKind::Question {
                        id: "q1".into(),
                        question: "¿sigo?".into(),
                        options: vec!["sí".into(), "no".into()],
                        allow_freeform: false,
                        answerable: true,
                    },
                },
                r#"{"seq":9,"agent":"agente-1","ts":"2026-11-23T10:02:00Z","kind":"question","id":"q1","question":"¿sigo?","options":["sí","no"],"allow_freeform":false,"answerable":true}"#,
            ),
            (
                StopEvent {
                    seq: 10,
                    agent: "agente-1".into(),
                    ts: "2026-11-23T10:02:00Z".into(),
                    body: StopKind::ContextFull {
                        context_tokens: 190_000,
                        max_context_tokens: 200_000,
                    },
                },
                r#"{"seq":10,"agent":"agente-1","ts":"2026-11-23T10:02:00Z","kind":"context_full","context_tokens":190000,"max_context_tokens":200000}"#,
            ),
            (
                StopEvent {
                    seq: 11,
                    agent: "agente-1".into(),
                    ts: "2026-11-23T10:02:00Z".into(),
                    body: StopKind::Budget {
                        cost_usd: Some(2.5),
                        max_cost: Some(2.5),
                        reason: "tope de gasto".into(),
                    },
                },
                r#"{"seq":11,"agent":"agente-1","ts":"2026-11-23T10:02:00Z","kind":"budget","cost_usd":2.5,"max_cost":2.5,"reason":"tope de gasto"}"#,
            ),
            (
                StopEvent {
                    seq: 12,
                    agent: "agente-1".into(),
                    ts: "2026-11-23T10:02:00Z".into(),
                    body: StopKind::Error {
                        message: "se rompió".into(),
                    },
                },
                r#"{"seq":12,"agent":"agente-1","ts":"2026-11-23T10:02:00Z","kind":"error","message":"se rompió"}"#,
            ),
            (
                StopEvent {
                    seq: 13,
                    agent: "agente-1".into(),
                    ts: "2026-11-23T10:02:00Z".into(),
                    body: StopKind::Stopped,
                },
                r#"{"seq":13,"agent":"agente-1","ts":"2026-11-23T10:02:00Z","kind":"stopped"}"#,
            ),
            (
                StopEvent {
                    seq: 14,
                    agent: "agente-1".into(),
                    ts: "2026-11-23T10:02:00Z".into(),
                    body: StopKind::Crashed {
                        message: "murió".into(),
                    },
                },
                r#"{"seq":14,"agent":"agente-1","ts":"2026-11-23T10:02:00Z","kind":"crashed","message":"murió"}"#,
            ),
        ];
        for (event, line) in events {
            round_trip(event, line);
        }
    }
}
