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
//! On Windows there is no path at all: a named pipe whose name carries the user
//! and the same hash of the folder — `\\.\pipe\blazer-agents-<user>-<hash>`
//! (`USERNAME`, or `default` when the variable is unset). The folder decides
//! the name on both platforms, so two hosts serving different folders never
//! share one; the hash is `folder_hash` in `crates/blazer-client/src/host.rs`,
//! which is where a client that is not `blazer` finds the rule.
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
//! | `reply` | `ack`, or `error` when the agent is not waiting on that id. A published session's answer comes back as `ack` or an `error` with its `code`. |
//! | `send` | `ack`: the message joins the agent's queue. |
//! | `stop` | `ack`: the agent's turn is cancelled. |
//! | `focus` | `ok`: the surface that owns the session brings it on screen. For a published session the host asks its publisher and answers when it says so. |
//! | `set_model` | `ok`: the model and effort the next turn will use. Either field may be absent, and `null` means "leave that one". |
//! | `publish` | `ok`, and then the connection becomes a publisher's (see below). |
//! | `ping` | `ok`. |
//! | `shutdown` | `ack`, and then the host stops every agent and closes. |
//! | `profiles` | `profiles`: the `[agents.<name>]` profiles this machine can run, for `cwd` and the person's global config. |
//!
//! Every line the host cannot answer as asked is an `error` with a message
//! meant to be read by a person, not a dropped connection. The error may also
//! carry a `code` a machine reads without translating anything:
//! `already_answered` (the request was answered by someone else first),
//! `not_found` (no session by that name), `not_focusable` and `not_supported`
//! (the host launched that agent, so it has no screen to bring forward and its
//! model is fixed at launch), `unavailable` (the publisher's connection
//! closed) and `timeout` (the publisher did not answer in time). A client that
//! does not know a code shows the message, as it always did.
//!
//! # Publishers: a TUI's own sessions in the host
//!
//! A surface that has sessions of its own — the TUI, with the ones a person
//! opened in it — opens a long-lived connection with `publish` and keeps it
//! open, like a `watch` in reverse. The host answers `ok` and from then on
//! reads publisher lines and writes orders down the same connection:
//!
//! | Publisher line | Meaning |
//! |---|---|
//! | `session` | This session is here, or this is what it looks like now. It is the same summary `list` shows. |
//! | `session_gone` | The session is over. It leaves `list` at once and a `state` with status `closed` goes out to every `watch` that asked for states. |
//! | `command_result` | What became of one order, by its `cmd_id`: `ok`, or not, with a `code` and a sentence. |
//!
//! | Order (host → publisher) | Body |
//! |---|---|
//! | `command` `kind: reply` | `id`, `decision`, `reason`, `answer` — the same fields as `reply`. |
//! | `command` `kind: stop` | Nothing more. |
//! | `command` `kind: send` | `message`. |
//! | `command` `kind: focus` | Nothing more: bring this session on screen. |
//! | `command` `kind: set_model` | `model` and `reasoning_effort`, either of them `null`. |
//!
//! The host mixes published sessions with its own in `list` and in the
//! `state` lines of `watch`, with `origin` naming the surface that published
//! them (`tui`). Their names are the publishers', and a name another agent
//! already holds gets a `-2`, `-3`… suffix; the summary the host answers with
//! says the name it took, and that is the one orders must use.
//!
//! Three rules a publisher's sessions follow, and why:
//!
//! 1. **They do not use the stop queue.** That queue exists so a session
//!    waiting behind an agent loses nothing; a TUI session is driven by the
//!    person in front of it, and a Deck is an observer of its state. There is
//!    nothing to confirm and nothing to take. The rule that an observer never
//!    sends `ack_stop` is untouched.
//! 2. **The first answer wins.** A permission answered on the TUI and on the
//!    Deck at almost the same moment applies once; the other answer is told
//!    `already_answered` and its key refreshes.
//! 3. **A focus change is two lines.** The session that lost the focus and the
//!    one that took it are both written as `state` at once, so a screen that
//!    follows the focus never shows two of them or none.
//!
//! A publisher that closes its connection takes its sessions with it: the host
//! writes `closed` for each of them and the next `list` no longer has them. A
//! host keeps no copy of a published session on disk; the publisher owns it.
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
//!   known about the local day's spending; show nothing rather than zero.
//! * `focused` — absent means this session is not the one on screen.
//! * `ext` — absent means no product said anything extra. Unknown keys inside
//!   it are ignored, not an error.
//! * `quota_remaining` / `quota_resets_at` — absent means the allowance is not
//!   known; show nothing rather than zero.
//! * `title` — absent means there is no human title; show `name`. Present, a
//!   screen shows it, but orders still address the agent by `name`.
//! * `code` in an `error` — absent means the failure has no name of its own,
//!   and the message is all there is.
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
        /// How hard the model should think: `none|minimal|low|medium|high|
        /// xhigh|max`, the levels `/effort` takes. Absent follows the profile,
        /// then the connection; the words that mean «send nothing» (`auto`,
        /// `default`, or nothing at all) are for the host to read.
        ///
        /// Left out of the JSON when there is none, so an order written before
        /// the field existed is byte for byte the same line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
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
        /// Tools this agent gets switched on that a session starts without,
        /// the way `/tools` opens them in the TUI. Today only `script` (code
        /// mode). Left out of the JSON when empty, so older orders are the
        /// same line.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tools: Vec<String>,
        /// Ask for a git worktree of its own (encargo 272): instead of working
        /// in `cwd`, the agent works in `<blazer home>/worktrees/<repo>/<name>`
        /// on branch `blazer/<name>`, created from the current HEAD. Absent
        /// means no worktree. A folder that is not a git repository, or a name
        /// that already exists, is a clear error — an existing worktree is
        /// never reused or overwritten.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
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
    /// Write to an agent.
    ///
    /// By default the words wait for the boundary between two tools: the model
    /// reads them without anything in flight being cut, which is what a
    /// reminder or a peer message does. `interrupt` asks for the other thing —
    /// the call or the command running now is cut and the agent goes on with
    /// the message — and is the launcher's explicit choice, never guessed from
    /// the wording.
    Send {
        name: String,
        message: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupt: bool,
        /// The permission mode from now on, in the words `Start`'s `mode`
        /// takes: a stopped agent starts its next turn in it, and a working one
        /// is judged by it from its next tool. Absent leaves it as it is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
    },
    Stop {
        name: String,
    },
    /// Give an agent another name. `new_name` is cleaned with the same rules
    /// the core uses to name a member (trimmed, lowercase, `-` between the
    /// words) and must be free: a name another agent already answers to is
    /// refused, never silently suffixed. The session and its history do not
    /// move — the name is only the handle.
    Rename {
        name: String,
        new_name: String,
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
    /// Open a long-lived publisher connection: the sessions named on it are
    /// this surface's own, and the host shows them as agents and forwards
    /// orders for them back down this same connection. See the module docs.
    Publish {
        /// The surface's short name (`tui`), which every published session
        /// carries as its `origin`.
        publisher: String,
    },
    /// Bring a session on screen in the surface that owns it.
    Focus {
        name: String,
    },
    /// The model and reasoning effort the next turn uses. Either field may be
    /// absent, and `null` means "leave that one as it is".
    SetModel {
        name: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        reasoning_effort: Option<String>,
    },
}

/// What became of a `Send`, in the words the caller reads back.
///
/// A caller that asked for something has to know what it got: a message read
/// between two tools, one that cut what was in flight, or a new turn because
/// the agent was not working. The three are different promises, and guessing
/// from «ok» meant a message that never reached the model looked delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendDelivery {
    /// Waiting for the agent's next boundary: read between two tools, with
    /// nothing in flight cut.
    BetweenTools,
    /// The call or the command in flight was cut on purpose; the agent goes on
    /// with the message.
    Interrupted,
    /// The agent was not in a turn: a new turn starts with the message.
    NewTurn,
}

impl SendDelivery {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::BetweenTools => "between_tools",
            Self::Interrupted => "interrupted",
            Self::NewTurn => "new_turn",
        }
    }
}

/// What the host answers.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Ack,
    /// A `Send` was taken. `delivery` says where the message is now.
    Sent { delivery: SendDelivery },
    Started {
        name: String,
        session_id: String,
        queued: bool,
        /// The worktree the agent was given, when one was asked for
        /// (encargo 272): where it works and on which branch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<AgentWorktree>,
        /// A short notice for the person launching the agent, when another
        /// live session of this machine shares its git worktree (encargo 272).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notice: Option<String>,
    },
    /// The name an agent answers to after a `Rename`, once the host's rules
    /// have cleaned it. It is not always what the caller wrote.
    Renamed {
        name: String,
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
    Error {
        /// What went wrong in a word the Deck can branch on
        /// (`already_answered`, `not_found`, `timeout`), so a normal outcome
        /// needs no red warning and nothing depends on the language of
        /// `message`. `None` when the failure has no better name than its
        /// sentence, and from every host that predates codes.
        #[serde(default)]
        code: Option<String>,
        message: String,
    },
    /// The `[agents.<name>]` profiles this machine can run. It carries no key
    /// and no token: whoever asks may print it.
    Profiles { profiles: Vec<ProfileSummary> },
}

/// Everything a publisher sends down the connection it opened with `publish`.
///
/// The summary is the very `AgentSummary` `list` shows, so a client that can
/// read one needs no second shape. `session_gone` is a session that ended: the
/// host drops it and tells every watch `closed`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PublisherLine {
    /// This session is here, or this is what it looks like now.
    Session { summary: AgentSummary },
    /// The session is over.
    SessionGone { session_id: String },
    /// What became of one order, by the `cmd_id` it came with.
    CommandResult {
        cmd_id: String,
        ok: bool,
        /// The same codes an `error` answer carries (`already_answered`,
        /// `not_found`), so a Deck branches on the word and not on the text.
        #[serde(default)]
        code: Option<String>,
        #[serde(default)]
        message: Option<String>,
    },
}

/// One order the host sends down a publisher connection.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PublisherCommand {
    Command {
        cmd_id: String,
        session_id: String,
        #[serde(flatten)]
        body: CommandKind,
    },
}

/// What the order asks for: the same fields the matching request carries.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandKind {
    Reply {
        id: String,
        /// `allow`, `deny` or `answer`.
        decision: String,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        answer: Option<String>,
    },
    /// Cancel the turn, exactly as the surface's own interrupt does.
    Stop,
    /// Put this text in the session's queue.
    Send { message: String },
    /// Bring the session on screen.
    Focus,
    /// The model and effort the next turn uses; `null` leaves one as it is.
    SetModel {
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        reasoning_effort: Option<String>,
    },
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

/// The git worktree an agent was given to work in, on request (encargo 272).
/// Created outside the repository, under Blazer's base folder, on a branch of
/// its own from the current HEAD. Nothing deletes it automatically: the
/// listing shows the path so it is not forgotten.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentWorktree {
    /// The worktree directory, `<blazer home>/worktrees/<repo>/<name>`.
    pub path: String,
    /// The branch the worktree was created on, from the origin's HEAD.
    pub branch: String,
    /// The origin had unsaved changes when the worktree was created. They
    /// stayed in the origin and did not travel to the worktree.
    pub origin_dirty: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentSummary {
    pub name: String,
    pub session_id: String,
    /// `queued`, `running`, `waiting_permission`, `waiting_question`,
    /// `finished`, `budget`, `context_full`, `error`, `stopped`, `crashed`,
    /// and, for a published conversation that is open and waiting for the
    /// person to write, `idle` (it is not finished: it goes on when they do).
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
    /// Whether this is the session its surface has on screen. A publisher sets
    /// it; the host's own agents are never in focus.
    #[serde(default)]
    pub focused: bool,
    /// Free extensions for one product (`fenixpad.…`), carried through for
    /// whoever understands them. A client that does not reads past them; the
    /// host stores and hands them on as they came.
    #[serde(default)]
    pub ext: Option<serde_json::Map<String, Value>>,
    /// What is left of the provider's allowance, when the surface knows it
    /// (`0.0`–`1.0`). Absent means nobody knows: show nothing, not zero.
    #[serde(default)]
    pub quota_remaining: Option<f64>,
    /// When that allowance comes back, RFC 3339. Only meaningful with
    /// `quota_remaining`.
    #[serde(default)]
    pub quota_resets_at: Option<String>,
    /// What a person calls this session (a TUI conversation's title), for a
    /// screen to show instead of `name`. `name` is the handle orders use: it
    /// only changes on purpose, through `Rename`, and the session id is what
    /// really identifies the agent; the title can change at any time. Absent
    /// means there is nothing better than `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The worktree this agent was given to work in, when it was started
    /// asking for one (encargo 272). Absent means it works in `cwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<AgentWorktree>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChildSummary {
    pub name: String,
    /// La etiqueta del encargo, cuando el coordinador puso nombre propio al
    /// trabajo: se lee al lado de `name` — «Vega · persistencia» (lote 226).
    /// Sólo viaja cuando la hay: la línea acordada con las otras superficies no
    /// cambia por un miembro sin etiqueta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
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
    /// The worktree this agent worked in, when it had one (encargo 272): the
    /// final report says where the work lives and on which branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<AgentWorktree>,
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
                    worktree: None,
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

    /// How hard to think travels in the start order like the connection does.
    /// An order written before the field existed means «nobody said», so the
    /// profile and the connection keep deciding, exactly as they always did —
    /// and that order re-encodes to the same line it came from.
    #[test]
    fn a_start_request_carries_the_effort_it_was_given() {
        let with: Request = serde_json::from_str(
            r#"{"type":"start","prompt":"hola","cwd":"/tmp","origin":"cli","effort":"xhigh"}"#,
        )
        .unwrap();
        match &with {
            Request::Start { effort, .. } => assert_eq!(effort.as_deref(), Some("xhigh")),
            other => panic!("unexpected {other:?}"),
        }
        assert!(
            serde_json::to_string(&with)
                .unwrap()
                .contains(r#""effort":"xhigh""#),
            "the level has to survive the encoder: {with:?}"
        );

        let without: Request = serde_json::from_str(
            r#"{"type":"start","prompt":"hola","cwd":"/tmp","origin":"cli"}"#,
        )
        .unwrap();
        match &without {
            Request::Start { effort, .. } => assert_eq!(effort, &None),
            other => panic!("unexpected {other:?}"),
        }
        assert!(
            !serde_json::to_string(&without).unwrap().contains("effort"),
            "a level nobody gave is left out, not written as null"
        );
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

    const AGREED_AGENT: &str = r#"{"name":"agente-1","session_id":"s-1","status":"waiting_permission","model":"gpt-5","provider":"openai","cwd":"/home/j/trabajo","mode":"auto","origin":"deck","started_at":"2026-11-23T10:00:00Z","updated_at":"2026-11-23T10:01:00Z","current":"leyendo src/main.rs","cost_usd":0.5,"input_tokens":1200,"output_tokens":300,"context_tokens":1500,"context_window":200000,"profile":"barato","connection":"direct","queued":false,"pending":{"id":"p1","kind":"permission","tool":"bash","args":{"command":"ls"},"question":null,"options":[],"risk_warning":null},"report":null,"children":[{"name":"hijo","session_id":"s-2","agent_type":"execute","objective":"arregla el build","status":"running","current":null}],"focused":true,"ext":{"fenixpad.pane":"A"},"quota_remaining":0.62,"quota_resets_at":"2026-11-23T18:00:00Z"}"#;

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
                    effort: None,
                    name: Some("revision".into()),
                    max_cost: Some(2.5),
                    max_steps: Some(40),
                    origin: "deck".into(),
                    wait_replies: true,
                    coauthor: false,
                    tools: Vec::new(),
                    worktree: None,
                },
                r#"{"type":"start","prompt":"revisa el PR","cwd":"/home/j/trabajo","model":"gpt-5","provider":"openai","mode":"auto","profile":"barato","connection":"direct","name":"revision","max_cost":2.5,"max_steps":40,"origin":"deck","wait_replies":true,"coauthor":false}"#,
            ),
            (
                Request::Start {
                    prompt: "regenera".into(),
                    cwd: "/tmp".into(),
                    model: None,
                    provider: None,
                    mode: None,
                    profile: None,
                    connection: None,
                    effort: None,
                    name: None,
                    max_cost: None,
                    max_steps: None,
                    origin: "cli".into(),
                    wait_replies: false,
                    coauthor: true,
                    tools: vec!["script".into()],
                    worktree: None,
                },
                r#"{"type":"start","prompt":"regenera","cwd":"/tmp","model":null,"provider":null,"mode":null,"profile":null,"connection":null,"name":null,"max_cost":null,"max_steps":null,"origin":"cli","wait_replies":false,"coauthor":true,"tools":["script"]}"#,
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
                    interrupt: false,
                    mode: None,
                },
                r#"{"type":"send","name":"agente-1","message":"hola"}"#,
            ),
            (
                Request::Send {
                    name: "agente-1".into(),
                    message: "para ya".into(),
                    interrupt: true,
                    mode: Some("ask".into()),
                },
                r#"{"type":"send","name":"agente-1","message":"para ya","interrupt":true,"mode":"ask"}"#,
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
                Response::Sent {
                    delivery: SendDelivery::BetweenTools,
                },
                r#"{"type":"sent","delivery":"between_tools"}"#.into(),
            ),
            (
                Response::Started {
                    name: "agente-1".into(),
                    session_id: "s-1".into(),
                    queued: false,
                    worktree: None,
                    notice: None,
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
                    code: None,
                    message: "no hay un agente llamado «agente-1»".into(),
                },
                r#"{"type":"error","code":null,"message":"no hay un agente llamado «agente-1»"}"#.into(),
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
                            worktree: None,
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

    /// The Deck's own orders (23-11), pinned to the byte: the plugin is written
    /// against these strings, so a renamed key or a field that moves shows up
    /// here before it reaches the Deck.
    #[test]
    fn the_deck_orders_round_trip_through_the_agreed_json() {
        let requests: Vec<(Request, &str)> = vec![
            (
                Request::Publish {
                    publisher: "tui".into(),
                },
                r#"{"type":"publish","publisher":"tui"}"#,
            ),
            (
                Request::Focus {
                    name: "agente-1".into(),
                },
                r#"{"type":"focus","name":"agente-1"}"#,
            ),
            (
                Request::SetModel {
                    name: "agente-1".into(),
                    model: Some("gpt-5".into()),
                    reasoning_effort: Some("high".into()),
                },
                r#"{"type":"set_model","name":"agente-1","model":"gpt-5","reasoning_effort":"high"}"#,
            ),
            // The dial that only turns one of them.
            (
                Request::SetModel {
                    name: "agente-1".into(),
                    model: None,
                    reasoning_effort: Some("low".into()),
                },
                r#"{"type":"set_model","name":"agente-1","model":null,"reasoning_effort":"low"}"#,
            ),
        ];
        for (request, line) in requests {
            round_trip(request, line);
        }
    }

    /// Everything a publisher sends down the connection it opened with
    /// `publish`. The `session` line carries the same summary every other line
    /// does, so a summary the Deck already understands needs no second shape.
    #[test]
    fn every_publisher_line_round_trips_through_the_agreed_json() {
        let summary: AgentSummary = serde_json::from_str(AGREED_AGENT).unwrap();
        let lines: Vec<(PublisherLine, String)> = vec![
            (
                PublisherLine::Session { summary },
                format!(r#"{{"type":"session","summary":{AGREED_AGENT}}}"#),
            ),
            (
                PublisherLine::SessionGone {
                    session_id: "s-1".into(),
                },
                r#"{"type":"session_gone","session_id":"s-1"}"#.into(),
            ),
            (
                PublisherLine::CommandResult {
                    cmd_id: "c-1".into(),
                    ok: true,
                    code: None,
                    message: None,
                },
                r#"{"type":"command_result","cmd_id":"c-1","ok":true,"code":null,"message":null}"#
                    .into(),
            ),
            (
                PublisherLine::CommandResult {
                    cmd_id: "c-2".into(),
                    ok: false,
                    code: Some("already_answered".into()),
                    message: Some("ya está contestada".into()),
                },
                r#"{"type":"command_result","cmd_id":"c-2","ok":false,"code":"already_answered","message":"ya está contestada"}"#
                    .into(),
            ),
        ];
        for (line, encoded) in lines {
            round_trip(line, &encoded);
        }
    }

    /// The orders the host sends down a publisher connection: one `command`
    /// line per order, tagged by `kind` beside the envelope.
    #[test]
    fn every_publisher_command_round_trips_through_the_agreed_json() {
        let commands: Vec<(PublisherCommand, &str)> = vec![
            (
                PublisherCommand::Command {
                    cmd_id: "c-1".into(),
                    session_id: "s-1".into(),
                    body: CommandKind::Reply {
                        id: "p1".into(),
                        decision: "allow".into(),
                        reason: Some("lo pediste".into()),
                        answer: None,
                    },
                },
                r#"{"type":"command","cmd_id":"c-1","session_id":"s-1","kind":"reply","id":"p1","decision":"allow","reason":"lo pediste","answer":null}"#,
            ),
            (
                PublisherCommand::Command {
                    cmd_id: "c-2".into(),
                    session_id: "s-1".into(),
                    body: CommandKind::Stop,
                },
                r#"{"type":"command","cmd_id":"c-2","session_id":"s-1","kind":"stop"}"#,
            ),
            (
                PublisherCommand::Command {
                    cmd_id: "c-3".into(),
                    session_id: "s-1".into(),
                    body: CommandKind::Send {
                        message: "hola".into(),
                    },
                },
                r#"{"type":"command","cmd_id":"c-3","session_id":"s-1","kind":"send","message":"hola"}"#,
            ),
            (
                PublisherCommand::Command {
                    cmd_id: "c-4".into(),
                    session_id: "s-1".into(),
                    body: CommandKind::Focus,
                },
                r#"{"type":"command","cmd_id":"c-4","session_id":"s-1","kind":"focus"}"#,
            ),
            (
                PublisherCommand::Command {
                    cmd_id: "c-5".into(),
                    session_id: "s-1".into(),
                    body: CommandKind::SetModel {
                        model: Some("gpt-5".into()),
                        reasoning_effort: Some("high".into()),
                    },
                },
                r#"{"type":"command","cmd_id":"c-5","session_id":"s-1","kind":"set_model","model":"gpt-5","reasoning_effort":"high"}"#,
            ),
        ];
        for (command, line) in commands {
            round_trip(command, line);
        }
    }

    /// An error may say in a word what it also says in a sentence, so the Deck
    /// reads "already answered" without depending on the language of the text.
    #[test]
    fn an_error_carries_a_code_and_an_old_one_without_it_still_reads() {
        round_trip(
            Response::Error {
                code: Some("already_answered".into()),
                message: "«agente-1» ya no espera esa petición".into(),
            },
            r#"{"type":"error","code":"already_answered","message":"«agente-1» ya no espera esa petición"}"#,
        );
        // Written by a host that predates codes: it still parses, with none.
        let old: Response =
            serde_json::from_str(r#"{"type":"error","message":"no hay un agente"}"#).unwrap();
        match old {
            Response::Error { code, message } => {
                assert_eq!(code, None);
                assert_eq!(message, "no hay un agente");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A summary written before the Deck fields existed still parses, and the
    /// new ones take their "nobody said" values rather than a guess.
    #[test]
    fn an_old_summary_without_the_deck_fields_still_parses() {
        let old = serde_json::json!({
            "name": "agente-1",
            "session_id": "s",
            "status": "finished",
            "model": null,
            "provider": null,
            "cwd": "/tmp",
            "mode": "auto",
            "origin": "tui",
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
        let parsed: AgentSummary = serde_json::from_value(old).unwrap();
        assert!(!parsed.focused);
        assert!(parsed.ext.is_none());
        assert_eq!(parsed.quota_remaining, None);
        assert_eq!(parsed.quota_resets_at, None);
    }
}
