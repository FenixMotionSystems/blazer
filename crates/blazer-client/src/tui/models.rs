use blazer_common::ToolExecution;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Debug)]
#[allow(dead_code)]
pub enum AppStatus {
    Starting,
    Ready,
    Connecting,
    Connected,
    Generating,
    WaitingApproval,
    WaitingUserInput,
    Error(String),
}

#[derive(Clone, Debug)]
pub struct PendingApproval {
    pub id: String,
    pub tool_name: String,
    pub args: serde_json::Value,
    pub risk_warning: Option<String>,
    /// What a `set_config` would change (lote 135c): the file and the lines a
    /// text editor would show. The card paints it above the options, so the
    /// person answers what the change is and not what the call's JSON looks
    /// like. `None` for every other tool.
    pub preview: Option<blazer_common::config_change::Preview>,
    /// Why the `auto` reviewer would stop this call, when its block became this
    /// question (lote 168). The card paints it above the options, so the person
    /// answers knowing what the reviewer saw.
    pub review_note: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PendingUserQuestion {
    pub question: String,
    pub options: Vec<String>,
    pub allow_freeform: bool,
    pub selected_option: Option<usize>,
    /// The question in the multi-question form (decision 10.3): its short
    /// header, what each option means, the drawing that explains it and
    /// whether several answers fit. `None` on the legacy single question.
    pub rich: Option<blazer_common::ask::AskQuestion>,
    /// Which question of the call this is, when it asked several: «2 de 3».
    pub position: Option<blazer_common::ask::AskPosition>,
    /// Zero-based options ticked so far on a question that takes several
    /// answers. Enter sends them; a question of one answer never fills this.
    pub toggled: Vec<usize>,
    /// True while the free-form answer is being written in the normal input
    /// box. There is no second text box: choosing «Otra respuesta» hands the
    /// composer over to the answer (2026-11-11).
    pub freeform_active: bool,
    /// The answer is kept here while Esc shows the options again, so choosing
    /// «Otra respuesta» a second time brings it back.
    pub freeform_answer: String,
    pub freeform_answer_cursor: usize,
    /// Attachments pasted into the answer; moved out of the composer while Esc
    /// shows the options, never merged into the parked draft.
    pub freeform_answer_images: Vec<blazer_common::llm::ImageAttachment>,
    /// Composer draft parked when the answer took the box over. It is restored
    /// when the question is answered or cancelled, never merged into the answer.
    pub parked_input: Option<String>,
    pub parked_input_cursor: usize,
    pub parked_images: Vec<blazer_common::llm::ImageAttachment>,
}

impl PendingUserQuestion {
    /// Whether this question offers several answers at once (decision 10.3).
    pub fn takes_several(&self) -> bool {
        self.rich.as_ref().is_some_and(|ask| ask.multiple)
    }

    /// The ticked options, in the order they were offered, so the model reads
    /// the same list the screen shows.
    pub fn ticked_options(&self) -> Vec<usize> {
        let mut picked = self.toggled.clone();
        picked.sort_unstable();
        picked.dedup();
        picked.retain(|index| *index < self.options.len());
        picked
    }

    /// Mark or unmark one option of a question that takes several. A question
    /// of one answer keeps its single highlighted row untouched.
    pub fn toggle_option(&mut self, index: usize) {
        if !self.takes_several() || index >= self.options.len() {
            return;
        }
        if let Some(at) = self.toggled.iter().position(|ticked| *ticked == index) {
            self.toggled.remove(at);
        } else {
            self.toggled.push(index);
        }
    }
}

#[derive(Deserialize)]
pub struct BlazerServerToml {
    pub llm: Option<BlazerServerTomlLlm>,
    pub backend: Option<BlazerServerTomlBackend>,
    pub providers: Option<BTreeMap<String, BlazerServerTomlLlm>>,
    #[serde(default)]
    pub agent: BlazerServerTomlAgent,
    /// User-defined agent profiles from [agents.*] TOML sections.
    #[serde(default)]
    pub agents: BTreeMap<String, blazer_core::UserAgentProfile>,
}

#[derive(Deserialize, Default)]
pub struct BlazerServerTomlAgent {
    #[serde(default)]
    pub generation: blazer_core::UserAgentGenerationConfig,
}

#[derive(Deserialize)]
// Mirror of the server's payload. Not every field is read by the TUI yet;
// they stay so the shape of the payload is documented here and nothing has
// to be guessed at when a view starts asking for one.
#[allow(dead_code)]
pub struct BlazerServerTomlLlm {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model_name: Option<String>,
    pub model: Option<String>,
    pub models: Option<Vec<String>>,
    pub context_size: Option<u32>,
    #[serde(default)]
    pub model_context_sizes: BTreeMap<String, u32>,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    /// Per-model reasoning effort, keyed by model id — mirrors
    /// `model_context_sizes` and the server-side `LlmConfig.model_reasoning_efforts`
    /// migration (a `[providers.x]` TOML block can define several models, each
    /// with its own effort). Looked up by the active model, same as context sizes.
    #[serde(default)]
    pub model_reasoning_efforts: BTreeMap<String, String>,
    /// Whether prior-turn reasoning is sent back to this provider on the next
    /// request. Absent = on (the round-trip is the default). The one hard
    /// exception is server-side: on Anthropic with native tools, off still
    /// sends, because off means the API refuses the turn.
    #[serde(default)]
    pub preserve_reasoning: Option<bool>,
}

#[derive(Deserialize)]
pub struct BlazerServerTomlBackend {
    pub active_provider: Option<String>,
    pub auth_namespace: Option<String>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientToml {
    pub connection: Option<BlazerClientTomlConnection>,
    pub workspace: Option<BlazerClientTomlWorkspace>,
    pub ui: Option<BlazerClientTomlUi>,
    /// Absent on every config written before this feature; absent means unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workloads: Option<BlazerClientTomlWorkloads>,
    /// Remote control of the sessions this client runs. See
    /// [`BlazerClientTomlRemote`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<BlazerClientTomlRemote>,
    /// `[peers]` — what this client does with a message from a session on
    /// another machine. See [`BlazerClientTomlPeers`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peers: Option<BlazerClientTomlPeers>,
    /// `[browser]` — which installed browser the agent drives, remembered by
    /// the selector. See [`BlazerClientTomlBrowser`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<BlazerClientTomlBrowser>,
    /// The Fenix Deck's view of the sessions this client has open. See
    /// [`BlazerClientTomlDeck`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck: Option<BlazerClientTomlDeck>,
    /// `[agent_limits] local = 1, mistral = 2`: how many agents of one
    /// provider the agent host runs at once. This process does not act on it —
    /// `agents serve` reads it when it starts — but the writer re-serialises
    /// the whole file, so the table has to be carried here or changing any
    /// setting would drop it on the floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_limits: Option<BTreeMap<String, usize>>,
    /// `[notify]` — whether Blazer may put notices on the person's desktop.
    /// Carried here because the writer re-serialises the whole file: a table
    /// no reader of this struct uses would be deleted by the first setting
    /// anybody saved (04-12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<BlazerClientTomlNotify>,
    /// The automatic recap on returning to a session. See
    /// [`BlazerClientTomlRecap`]: read when you write it, never written for
    /// you — `skip_serializing_if` is what keeps a file that never mentions it
    /// from being stamped with it on the next unrelated save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recap: Option<BlazerClientTomlRecap>,
    /// `[chatgpt]` — which sign-in path the ChatGPT subscription uses. Absent
    /// means "let the credential decide", which is what keeps an existing Codex
    /// session on the path it can renew (lote 86).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt: Option<BlazerClientTomlChatgpt>,
    /// `[dictation]` — the local ear and the key (lote 143). Carried here
    /// because the writer re-serialises the whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation: Option<BlazerClientTomlDictation>,
    /// `[person]` — the person's own instructions, who they are and the tone
    /// they chose (lote 156). Absent is today's prompt: no heading, no tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<blazer_common::personalization::Personalization>,
    /// `[sandbox]` — what the jail the agent runs in starts with. Absent
    /// means the jail keeps every variable it owns shut (lote 223).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<BlazerClientTomlSandbox>,
}

/// `[chatgpt] signin = "codex" | "official"`.
///
/// `"codex"` is the path Blazer has used until now — Codex's client id, the
/// `localhost:1455` callback — and stays available on purpose: it is what a
/// working installation is spending today. `"official"` is «Sign in with
/// ChatGPT» with plan usage, the one OpenAI allows for open-source projects.
///
/// Absent is not a third value: it resolves from what is stored (see
/// `SignInMethod::resolve_sign_in`), so nobody has to edit a file and nobody's
/// session changes on update.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlazerClientTomlChatgpt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signin: Option<String>,
}

/// `[recap]` — whether coming back to a session recaps by itself, and which
/// pair writes that card.
///
/// OFF unless the table says otherwise, and the table is not written by
/// default (03-12, block A, point 5): a recap is a model call nobody asked
/// for, and from here nobody can know whether a provider is safe to hit or
/// has quota left. `/models` → Recap writes this table when a model is chosen
/// there, so the switch and the pair have one home.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlazerClientTomlRecap {
    /// `true` turns the automatic recap on; `false` turns it off (and
    /// `/models` drops the pair with it — see `recap_from_modal`). Absent
    /// means "nobody said", which is off unless a `[workloads].recap` slot was
    /// pinned before this table existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The provider that writes it. Omit it and the session's own provider
    /// answers (direct mode: the slot's, if one is pinned).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The model that writes it. Omit it and the session's own model answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// `[sandbox] pass_env = [...]` — the variables the agent's jail lets through
/// before anybody asks (lote 223).
///
/// Written only by the «Siempre» answer on an `env_request` card; a name that
/// is already there is not repeated. Absent means the list is empty, which is
/// every config written before this feature — the jail keeps every door shut
/// unless the person opens it here or answers a card in the conversation.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlazerClientTomlSandbox {
    /// The names the jail copies from the person's environment into the
    /// agent's. Order is kept as written; duplicates are dropped on save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_env: Option<Vec<String>>,
    /// The places the `auto` jail mounts read-write besides the project and
    /// the toolchain caches (lote 226): the shared lock of a build wrapper
    /// lives outside the project, and inside the cage it was read-only, so
    /// `flock` failed and nothing compiled. Absolute paths only; `~`, `/` and
    /// every key store are refused when the list is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable_paths: Option<Vec<String>>,
}

/// `[notify]` — the one switch that silences the desktop notices, and what it
/// covers when it is on.
///
/// It governs every surface that can show one (04-12): the TUI, the agents a
/// host runs without a screen, and the MCP server. `BLAZER_NOTIFY=off` in the
/// environment turns the same off without a file, for one run.
///
/// **Absent means off** since lote 219 (decision 6.4): notices used to be on
/// unless somebody said no, and a preference nobody has stated is not a yes.
/// Whoever had a working `blazer-client.toml` without this table notices the
/// change — as silence, which is what the decision asks for.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlNotify {
    /// `desktop = true` turns them on. Absent, or a file that cannot be read,
    /// leaves them off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop: Option<bool>,
    /// Notices about agent work that is nobody's conversation in front of you:
    /// a Coder job, a sub-agent. On when the master is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coder: Option<bool>,
    /// Turnos de `long_task_seconds` o más, avisados al acabar o fallar. On
    /// when the master is, and the only way a finished turn is ever news.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_tasks: Option<bool>,
    /// Permissions and questions that wait with nobody in front of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<bool>,
    /// How long a turn has to take to count as a long one. Absent is the
    /// factory's minute; zero is not a preference and is read as the minute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_task_seconds: Option<u32>,
}

/// `[dictation]` — the local ear and the key that turns it on (lote 143).
///
/// Every path is optional and none of them is written by the code: with no
/// file at all, the binary is the `speech` on `PATH` (or the one under
/// `$BLAZER_HOME/dictation/`) and the model is
/// `$BLAZER_HOME/dictation/parakeet.gguf`. What this table does is let a person
/// say where theirs are, and which of the two keys their terminal can send.
///
/// `BLAZER_SPEECH_BIN`, `BLAZER_PARAKEET_MODEL`, `BLAZER_DICTATION_KEY`,
/// `BLAZER_DICTATION_DEVICE` and `BLAZER_DICTATION_THRESHOLD` win over the file.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlDictation {
    /// `local` (the default), `server` or `api`: who listens (lote 137).
    /// `/dictation local|server|api` writes it here, so the choice survives the
    /// session (design decision a, 06-12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ear: Option<String>,
    /// The Voxtral model of the api ear:
    /// `voxtral-mini-transcribe-realtime-3` (partials, 0,008 $/min) or
    /// `voxtral-mini-transcribe-3` (by file, 0,0035 $/min, no partials).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_model: Option<String>,
    /// Another host than `https://api.mistral.ai/v1`, for a proxy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_base: Option<String>,
    /// The key of the api ear, inline. Prefer `api_key_env`: a file with a key
    /// in it is a file to keep out of git.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// The variable that holds that key, `MISTRAL_API_KEY` unless it says
    /// otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    /// `ctrl+space` (the default) or `alt+m`, for the terminals and the input
    /// methods (IBus, on Linux) that keep the first one for themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The `speech` binary of speech.cpp, with its `libspeech` beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech: Option<String>,
    /// The Parakeet TDT 0.6B v3 GGUF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `gpu` (the default), `cpu` or `auto`: speech.cpp's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Where a frame counts as voice, as a fraction of full scale. The default
    /// is 0.02; a noisy room wants a little more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f32>,
}

/// `[deck]` — whether this TUI offers its sessions to the agent host, where
/// the Fenix Deck reads them.
///
/// Absent means on: the connection is a local socket, and a host that is not
/// there costs one attempt every ten seconds. `enabled = false` is for the
/// people who do not want their sessions announced at all; `/deck off` does
/// the same for one run and remembers it here.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlDeck {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// `[remote]` — the one part of remote control that is remembered.
///
/// Offering a single session (`/remote live`) is this process's memory and
/// dies with it: the server keeps no copy in live mode, so a restart has
/// nothing to re-offer. `all` is different — it says "every session I open is
/// offered", which is a preference about this client and has to survive the
/// restart to mean anything.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlRemote {
    #[serde(default)]
    pub all: bool,
}

/// `[peers]` — who this client's sessions talk to.
///
/// `remote` is about a session on another machine: `"allow"` (the default, also
/// what an absent value means) delivers its message like a local one; `"ask"`,
/// and a misspelled value, hold it until the person accepts it; `"off"` refuses
/// it before it is held. The server only relays, so the decision has to live
/// here, with the person's own client, and never on the wire.
///
/// `local` is about the other Blazer windows of this computer: `"allow"` (the
/// default) or `"off"`, which neither shows this one to them nor looks for
/// theirs.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlPeers {
    /// `ask` | `allow` | `off`. Kept as text so a value this build does not
    /// know falls back to asking instead of failing to read the whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// `allow` | `off`. A value nobody knows is `off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<String>,
}

/// `[browser] id = "firefox"` — which of the installed browsers the agent
/// drives, as the selector left it (decision of 11-12, question 27.1).
///
/// It is a client file and not an environment variable because the choice is
/// the person's and outlives a run: the next TUI starts on the same browser.
/// The id is the one detection reports (`chrome`, `chromium`, `edge`, `brave`,
/// `firefox`, `firefox-esr`, `librewolf`, `safari`), and an id no browser on
/// this machine answers is reported when the browser is opened, not hidden by
/// falling back to another one.
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlazerClientTomlBrowser {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

/// `[workloads]` — which model this TUI asks for, per task.
///
/// Split by connection mode because a provider id is only meaningful inside
/// its own catalog: `"local"` names a server-side provider, `"lmstudio"` a
/// direct-catalog entry. One shared table would silently point at nothing the
/// first time the user switched modes. Both live in this one file because
/// `[connection]` already holds both modes' settings together — a second file
/// would express the same idea by a contradicting rule.
///
/// Keys are task names (`"title"`, `"vision"`, `"web_filter"`). Deliberately
/// stringly-typed: `web_filter` becomes a `Workload` variant only when the
/// deep-research work lands, and a preference file must tolerate a key it does
/// not recognise rather than refuse to load.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlWorkloads {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub server: BTreeMap<String, TaskModelPref>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub direct: BTreeMap<String, TaskModelPref>,
}

/// One task's preference. Either half may be absent — a provider with no model
/// is an incomplete entry, which resolves to "unset" rather than to a guess.
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskModelPref {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// `[ui]` preferences (lang, theme). Unknown keys (mouse, max_scroll_lines,
/// ...) are kept via `extra` so re-saving the config does not drop them.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlUi {
    pub lang: Option<String>,
    pub theme: Option<String>,
    /// Read-only import of Claude Code skills (`~/.claude/skills`) and user
    /// memory (`~/.claude/CLAUDE.md`). Absent = true; set false to isolate.
    pub claude_code_skills_enabled: Option<bool>,
    /// The whole skills subsystem. Absent = true. When false the skills index
    /// never enters the system prompt, so the agent does not know skills
    /// exist at all — this is the switch, not a filter.
    pub skills_enabled: Option<bool>,
    /// Whether a compaction marker starts UNFOLDED. Absent = false: the marker
    /// is born folded (lote 257) and the person expands it on demand. Set true
    /// to see the summary and the before/after report without a click (lote
    /// 260).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_expanded: Option<bool>,
    /// Which figures the top bar paints. See [`BlazerClientTomlBar`]. Absent is
    /// the bar that has always been here: the money in, the branch out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar: Option<BlazerClientTomlBar>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

/// `[ui.bar]` — the two figures the screen paints (lote 135e; the branch moved
/// under the composer and turned on by default on 13-12).
///
/// The top bar shows what a conversation has spent, and the line under the
/// composer shows the git branch of the folder it is working on:
///
/// ```toml
/// [ui.bar]
/// spend = false
/// branch = false
/// ```
///
/// Both are taste about the person's own screen, so they live with the other
/// `[ui]` preferences and nothing on the server reads them. Absent is not a
/// third value: it is the bar of the factory (`spend` on, `branch` on), so an
/// upgrade never rearranges a screen somebody already likes.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlBar {
    /// `spend = false` takes what this conversation has cost out of the bar. The
    /// columns it held go back to the title and the folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend: Option<bool>,
    /// `branch = true` paints the branch of the folder beside its path. It is
    /// read in the background every two seconds — the frame never runs `git`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<bool>,
    /// A key from a later build (`tokens`, tomorrow) is kept: the TUI
    /// re-serialises the whole file whenever it saves any other setting.
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlConnection {
    pub mode: Option<String>,
    pub provider: Option<String>,
    pub auth_namespace: Option<String>,
    pub server_url: Option<String>,
    pub server_provider: Option<String>,
    pub server_model: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub model_name: Option<String>,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    /// "openai" (default) | "anthropic"
    pub api_format: Option<String>,
    /// How tool calls are asked for: `"auto"` (default), `"native"`, `"text"`.
    ///
    /// `auto` uses native calling wherever the model catalogue says the model
    /// supports it, and the text protocol everywhere else. `text` forces the
    /// XML `<tool_call>` protocol — the right answer for a local model or an
    /// endpoint that does not implement function calling. `native` forces it on
    /// for an endpoint the catalogue does not know about.
    ///
    /// Here rather than hard-coded because which models cope with which
    /// protocol is exactly the kind of thing that changes under us: a frontier
    /// model drilled on its own harness's format gets confused by a foreign
    /// one, and nobody can predict from here which endpoint a user will point
    /// Blazer at next.
    pub tool_mode: Option<String>,
    /// OpenAI-compatible reasoning effort ("low", "medium", "high", "max", ...).
    /// Intentionally FLAT (not a per-model map like the server's
    /// `model_reasoning_efforts`): a direct-mode `[connection]` block is one
    /// static endpoint pointed at one model at a time, so a single override is
    /// still the right shape here. Per-model catalog efforts (for the direct
    /// provider catalog, which DOES list many models) are looked up separately
    /// in `llm_config_from_client_toml`, and this flat field wins when it speaks
    /// for the model in force.
    ///
    /// One value, but not one for every turn: the two fields below say which
    /// model it is for. Without them it was a property of the whole connection,
    /// so the `high` written next to `deepseek-v4.1-flash` also ran every
    /// ChatGPT turn at `high` (audit finding 5, 2026-12-03). `/effort` writes
    /// the pair with the level; a config written before that names it through
    /// its own `provider`/`model` (or `server_provider`/`server_model`), which
    /// is what the resolver falls back to.
    pub reasoning_effort: Option<String>,
    /// The provider `reasoning_effort` was chosen for. Absent means "nobody
    /// recorded one": the resolver then reads the pair the connection itself
    /// names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort_provider: Option<String>,
    /// The model `reasoning_effort` was chosen for. Same rule as above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort_model: Option<String>,
    /// Remote session-sync slug this project is linked to (the "git remote" for
    /// sessions). Set with `/link <slug>`; used by `/sync` to push/pull.
    pub sync_slug: Option<String>,
    /// Cloudflare Access service-token id, for a `blazer-server` behind a
    /// tunnel with an Access application in front. Set with
    /// `/server access <id>`; the secret that goes with it is not here — it
    /// lives in the credential store (`~/.blazer/auth.json`) under
    /// `cloudflare-access`.
    #[serde(default)]
    pub access_client_id: Option<String>,
    /// User-declared context window per model id, for direct mode. Wins over
    /// models.dev. Empty/absent means "fall back to models.dev autodetect".
    #[serde(default)]
    pub model_context_sizes: BTreeMap<String, u32>,
    /// User-declared max output tokens per model id, for direct mode. Wins over
    /// the models.dev `limit.output` catalog value and the provider-level
    /// `maxTokens`; empty/absent means "fall back to catalog, then 4096".
    #[serde(default)]
    pub model_output_tokens: BTreeMap<String, u32>,
    /// How a model counts tokens, per model id: the path to a Hugging Face
    /// `tokenizer.json` for that model and no other (lote 116).
    ///
    /// The provider is the authority — its `usage` is what was really spent,
    /// and a llama.cpp `/tokenize` is the same model answering. This file is
    /// for the third case: a provider that reports neither, where Blazer used
    /// to guess at four bytes per token and, measured live on 2026-11-30, was
    /// 1.7× low. A person who points Blazer at their model's own vocabulary
    /// gets the model's own count.
    ///
    /// Empty/absent means "keep estimating", which is exactly what every
    /// install did before this key existed. A path is per model because two
    /// models split text differently — the same prompt counted with DeepSeek's
    /// vocabulary and with GLM's differs by whole percent points.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_tokenizers: BTreeMap<String, String>,
    /// Whether prior-turn reasoning is sent back to the direct provider on the
    /// next request. Absent = on.
    #[serde(default)]
    pub preserve_reasoning: Option<bool>,
    /// What this provider's own `/models` declared each model takes as input
    /// (`text`, `image`, `audio`, `video`), for the models the baked catalogue
    /// does not describe — lote 190. The refresh writes it here, beside the
    /// context windows, so the next start does not have to ask again.
    ///
    /// This is the layer BETWEEN the catalogue and the provider-wide list: the
    /// catalogue's own per-model entry wins over it (a `providers.json` written
    /// by hand is a decision), and it wins over a provider-wide declaration.
    /// See `blazer_common::llm::declared_input_modalities`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_input_modalities: BTreeMap<String, Vec<String>>,
    /// What the same `/models` declared each model produces (`text`, `image`,
    /// `video`, `audio`), for the models the catalogue does not describe. The
    /// server has kept this side since `7efd91bd`; the client dropped it, so a
    /// direct connection could not tell an image generator from a chat model
    /// after a restart and the reparto por tipo had nothing to go on (lote
    /// 195).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_output_modalities: BTreeMap<String, Vec<String>>,
    /// Per-model native tool calling, from the endpoint's `supported_parameters`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_tool_call: BTreeMap<String, bool>,
    /// Per-model reasoning support, from `supported_parameters`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_reasoning_support: BTreeMap<String, bool>,
}

impl BlazerClientTomlConnection {
    /// The tokenizer file written under `model`, if any. A blank path is the
    /// same as no path: `tokenizer = ""` in a config is a line somebody
    /// commented out by halves, not a file called nothing.
    pub fn tokenizer_path(&self, model: &str) -> Option<std::path::PathBuf> {
        self.model_tokenizers
            .get(model)
            .map(|path| path.trim())
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from)
    }

    /// What the provider's own `/models` declared, in the shape the whole
    /// crate reads it (`DeclaredModelFacts`): the pickers and the turn resolve
    /// capabilities from this, not from three maps each doing its own lookup.
    ///
    /// `model_vision_support` is left empty on purpose: vision is a reading of
    /// `model_input_modalities` here, and two stores for one fact drift.
    pub fn declared_model_facts(&self) -> blazer_common::llm::DeclaredModelFacts {
        blazer_common::llm::DeclaredModelFacts {
            model_vision_support: BTreeMap::new(),
            model_input_modalities: self.model_input_modalities.clone(),
            model_output_modalities: self.model_output_modalities.clone(),
            model_tool_call: self.model_tool_call.clone(),
            model_reasoning_support: self.model_reasoning_support.clone(),
        }
    }

    /// Take what a refresh just learned about this provider's models.
    ///
    /// Every map is extended, never replaced, exactly as the server's
    /// `apply_declared_models` does: an endpoint that answers without its
    /// `architecture` block (most of them do) must not erase what the same
    /// endpoint declared before.
    pub fn absorb_declared_models(&mut self, facts: &blazer_common::llm::DeclaredModelFacts) {
        self.model_input_modalities
            .extend(facts.model_input_modalities.clone());
        self.model_output_modalities
            .extend(facts.model_output_modalities.clone());
        self.model_tool_call.extend(facts.model_tool_call.clone());
        self.model_reasoning_support
            .extend(facts.model_reasoning_support.clone());
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BlazerClientTomlWorkspace {}

#[derive(Clone, Debug)]
pub struct ResolvedLlmConfig {
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<String>,
    pub reasoning_effort: Option<String>,
    /// Round-trip toggle, absent = on. `None` also covers every config file
    /// written before the feature existed.
    pub preserve_reasoning: Option<bool>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerBackendProviderView {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub base_url: String,
    pub active_model: Option<String>,
    pub models: Vec<String>,
    pub context_size: Option<u32>,
    /// The provider-wide window as configured, before any per-model lookup
    /// (the server's `LlmConfig::context_size`). `context_size` above is the
    /// figure in force for the provider's OWN active model, which is a
    /// different number as soon as that model has a per-model entry — and
    /// reading one for the other showed a session's new model with the window
    /// of the model it left behind (15-12). Absent from a server older than
    /// the field, and callers then keep `context_size`.
    #[serde(default)]
    pub flat_context_size: Option<u32>,
    /// `local`, `lan` or `cloud` (the server's `ProviderSource`). What decides
    /// whether the flat window is a real ceiling — a llama.cpp's `-c` — or a
    /// cloud vendor's default: see
    /// `blazer_common::models_dev::provider_window_is_ceiling`. Absent from an
    /// older server.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub model_context_sizes: BTreeMap<String, u32>,
    /// Per-model max output tokens (user overrides + models.dev `limit.output`
    /// gap-fill), keyed by model id — server's
    /// `BackendProviderView.model_output_tokens`, JSON key `modelOutputTokens`.
    #[serde(default)]
    pub model_output_tokens: BTreeMap<String, u32>,
    /// Per-model reasoning effort, keyed by model id (server's
    /// `BackendProviderView.model_reasoning_efforts`, JSON key
    /// `modelReasoningEfforts`). A single provider (e.g. OpenRouter) hosts many
    /// models with wildly different reasoning-effort support, so this mirrors
    /// `model_context_sizes` rather than being one flat provider-wide value.
    #[serde(default)]
    pub model_reasoning_efforts: BTreeMap<String, String>,
    /// Per-model reasoning-effort ladders, keyed by model id (server's
    /// `BackendProviderView.model_effort_values`, JSON key
    /// `modelEffortValues`). The server resolves them against its own config and
    /// catalogue, which is the only place the models it alone carries are
    /// described. Empty from a server older than the field, and the local
    /// catalogue keeps deciding then.
    #[serde(default)]
    pub model_effort_values: BTreeMap<String, Vec<String>>,
    /// What the server resolved each model to be (`BackendProviderView.model_types`,
    /// JSON key `modelTypes`): chat, image, video, speech, embedding,
    /// transcription. The pickers offer a list of one kind, and the server has
    /// already done the work of merging the person's word, the catalogue and
    /// the provider's declaration — a second table here would drift (lote 195).
    #[serde(default)]
    pub model_types: BTreeMap<String, blazer_common::llm::ModelKind>,
    /// The ids of `models` nobody describes (JSON key `untypedModels`). They
    /// stay in the chat list and are marked «unknown type»; every other
    /// selector leaves them out rather than guess (lote 195).
    #[serde(default)]
    pub untyped_models: Vec<String>,
    /// The cards among `models` (JSON key `modelVariants`): the same model
    /// under a name of its own, which is what the pickers show.
    #[serde(default)]
    pub model_variants: BTreeMap<String, blazer_common::variants::ModelVariant>,
    /// True when the provider's ACTIVE model supports vision.
    #[serde(default)]
    pub vision_supported: bool,    /// True when ANY of the provider's models supports vision — used to filter the
    /// vision-route provider picker to vision-capable providers only.
    #[serde(default)]
    pub vision_capable: bool,
    #[serde(default = "default_true")]
    pub api_key_configured: bool,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub configured: bool,
    /// True when `context_size` is the generic fallback (no per-model entry).
    #[serde(default)]
    pub context_is_default: bool,
    /// False for workload-only endpoints (title/OCR) that shouldn't be offered as
    /// a chat provider. Defaults to true so an older server doesn't hide everything.
    #[serde(default = "default_true")]
    pub chat_selectable: bool,
    /// Whether this provider may be used at all, as the server's switch says
    /// (lote 163). The server sends it only when it is OFF, so an older server
    /// — and every provider nobody switched off — deserializes as `None`,
    /// which is on. See [`Self::is_enabled`].
    #[serde(default)]
    pub enabled: Option<bool>,
}

pub fn default_true() -> bool {
    true
}

/// Look up a per-model value with a provider-namespace-aware fallback: exact
/// match first, then match by suffix after the last `/` on either side (handles
/// "opencode-go/model" vs "model"). Mirrors
/// `blazer_server::config::LlmConfig::lookup_model_value` so the client resolves
/// per-model maps (context sizes, reasoning efforts) the same way the server does.
pub(crate) fn lookup_model_value<T: Clone>(values: &BTreeMap<String, T>, model: &str) -> Option<T> {
    values.get(model).cloned().or_else(|| {
        values.iter().find_map(|(known_model, value)| {
            let matches = known_model
                .rsplit_once('/')
                .map(|(_, suffix)| suffix == model)
                .or_else(|| {
                    model
                        .rsplit_once('/')
                        .map(|(_, suffix)| suffix == known_model.as_str())
                })
                .unwrap_or(false);
            matches.then(|| value.clone())
        })
    })
}

impl ServerBackendProviderView {
    /// Whether the server will use this provider. Absent and an explicit `true`
    /// both mean on; only `Some(false)` is off (lote 163). One answer for every
    /// surface here, so the picker and the turn cannot disagree about it.
    pub fn is_enabled(&self) -> bool {
        self.enabled != Some(false)
    }

    /// Reasoning effort configured for a specific model of this provider —
    /// looked up in `model_reasoning_efforts` (per-model, mirrors
    /// `model_context_sizes`). `None` means "no override" (provider/model
    /// default applies).
    pub fn reasoning_effort_for_model(&self, model: &str) -> Option<String> {
        let model = model.trim();
        if model.is_empty() {
            return None;
        }
        lookup_model_value(&self.model_reasoning_efforts, model)
    }

    /// Reasoning effort for the provider's currently ACTIVE model.
    pub fn reasoning_effort_for_active_model(&self) -> Option<String> {
        let model = self.active_model.as_deref()?;
        self.reasoning_effort_for_model(model)
    }

    /// The reasoning-effort values `model` takes, as the server resolved them.
    /// `None` when the server said nothing about it — an older build without the
    /// field, or a model nobody describes — so the caller falls back to its own
    /// catalogue.
    pub fn effort_values_for_model(&self, model: &str) -> Option<Vec<String>> {
        let model = model.trim();
        if model.is_empty() {
            return None;
        }
        lookup_model_value(&self.model_effort_values, model).filter(|values| !values.is_empty())
    }
}

/// One workload route as the server reports it (A2 parity: mirror of the
/// server's `BackendRouteView`, minus fields the TUI has no use for yet).
#[derive(Clone, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
// Mirror of the server's payload. Not every field is read by the TUI yet;
// they stay so the shape of the payload is documented here and nothing has
// to be guessed at when a view starts asking for one.
#[allow(dead_code)]
pub struct ServerBackendRouteView {
    #[serde(default)]
    pub route: String,
    #[serde(default)]
    pub configured_provider_id: Option<String>,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub provider_label: String,
    #[serde(default)]
    pub model: Option<String>,
}

/// The server's full workload routing table (`BackendRoutesView`). Every route
/// is optional so payloads from older servers keep deserializing.
#[derive(Clone, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
// Mirror of the server's payload. Not every field is read by the TUI yet;
// they stay so the shape of the payload is documented here and nothing has
// to be guessed at when a view starts asking for one.
#[allow(dead_code)]
pub struct ServerBackendRoutesView {
    #[serde(default)]
    pub agent: Option<ServerBackendRouteView>,
    #[serde(default)]
    pub fim: Option<ServerBackendRouteView>,
    #[serde(default)]
    pub vision: Option<ServerBackendRouteView>,
    #[serde(default)]
    pub oracle: Option<ServerBackendRouteView>,
    #[serde(default)]
    pub ocr: Option<ServerBackendRouteView>,
    #[serde(default)]
    pub title: Option<ServerBackendRouteView>,
    /// Dedicated embeddings (RAG) route — absent when not configured.
    #[serde(default)]
    pub embeddings: Option<ServerBackendRouteView>,
    /// Dedicated decision route (P4's auto-mode reviewer) — absent when not
    /// configured; no chat fallback, exactly like embeddings.
    #[serde(default)]
    pub decision: Option<ServerBackendRouteView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
// Mirror of the server's payload. Not every field is read by the TUI yet;
// they stay so the shape of the payload is documented here and nothing has
// to be guessed at when a view starts asking for one.
#[allow(dead_code)]
pub struct ServerBackendStateView {
    /// The server's DEFAULT pair: who answers a request that names neither
    /// provider nor model, and what a NEW session inherits. Reported under
    /// these names since 2026-12-01; `None` on an older server, where the
    /// `active*` fields below ARE the default and are still read.
    ///
    /// The model is not the same value as the default provider's own: a
    /// restart brings the pair back from `routes.json` while the provider's
    /// config keeps the model it was written with.
    #[serde(default)]
    pub default_provider_id: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    /// The `active*` pair. Aliases of the default, kept because every client in
    /// the wild reads these names: not a second state, and never a second
    /// meaning.
    pub active_provider_id: String,
    pub active_provider_label: String,
    #[serde(default)]
    pub active_provider_kind: String,
    pub active_model: Option<String>,
    /// "native" / "text" for `active_model`; absent on servers older than
    /// 2026-10-26, which keeps the text protocol.
    #[serde(default)]
    pub active_tool_mode: Option<String>,
    #[serde(default)]
    pub configured_fim_provider_id: Option<String>,
    #[serde(default)]
    pub configured_vision_provider_id: Option<String>,
    #[serde(default)]
    pub configured_oracle_provider_id: Option<String>,
    #[serde(default)]
    pub configured_ocr_provider_id: Option<String>,
    // A2 parity: these used to be silently discarded by Deserialize.
    #[serde(default)]
    pub configured_title_provider_id: Option<String>,
    #[serde(default)]
    pub configured_fim_model: Option<String>,
    #[serde(default)]
    pub configured_vision_model: Option<String>,
    #[serde(default)]
    pub configured_oracle_model: Option<String>,
    #[serde(default)]
    pub configured_ocr_model: Option<String>,
    #[serde(default)]
    pub configured_title_model: Option<String>,
    /// The `auto`-mode reviewer's route (P4). `None` on a server with no
    /// decision provider — which is also "no reviewer": `auto` asks the person.
    #[serde(default)]
    pub configured_decision_provider_id: Option<String>,
    #[serde(default)]
    pub configured_decision_model: Option<String>,
    /// The reviewer's block threshold in force on the server (`None` = the core
    /// default). Server mode judges with this, so the TUI cannot apply a
    /// different bar than the server it is talking to.
    #[serde(default)]
    pub decision_threshold: Option<f64>,
    #[serde(default)]
    pub routes: Option<ServerBackendRoutesView>,
    /// The routes whose configured provider is switched off, keyed by route
    /// name with the provider id as the value (lote 163). The server already
    /// fell back for them; this is how a surface says so instead of showing a
    /// route that answers from somewhere else without a word. Empty from an
    /// older server, and from one where every route points at a provider that
    /// is on.
    #[serde(default)]
    pub disabled_routes: BTreeMap<String, String>,
    pub providers: Vec<ServerBackendProviderView>,
    /// Providers that reserved llama-server slots, and who holds each one.
    /// Absent on a server older than this, which is the same as none.
    #[serde(default)]
    pub local_slots: Vec<ServerLocalSlotsView>,
}

/// One provider's llama-server slots: who is where, and who waits.
#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
// Mirror of the server's payload. Not every field is read by the TUI yet;
// they stay so the shape of the payload is documented here and nothing has
// to be guessed at when a view starts asking for one.
#[allow(dead_code)]
pub struct ServerLocalSlotsView {
    pub provider_id: String,
    #[serde(default)]
    pub agent_slots: Vec<u32>,
    #[serde(default)]
    pub aux_slot: Option<u32>,
    #[serde(default)]
    pub slots: Vec<ServerLocalSlotView>,
    #[serde(default)]
    pub waiting: usize,
    /// The conversations queued for a slot, so the footer can say THIS session
    /// is waiting instead of working.
    #[serde(default)]
    pub waiting_sessions: Vec<String>,
    #[serde(default)]
    pub cache_to_disk: bool,
    #[serde(default)]
    pub cache_bytes: u64,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
// Mirror of the server's payload. Not every field is read by the TUI yet;
// they stay so the shape of the payload is documented here and nothing has
// to be guessed at when a view starts asking for one.
#[allow(dead_code)]
pub struct ServerLocalSlotView {
    pub slot: u32,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub busy: bool,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpOverviewView {
    pub enabled: bool,
    pub config_path: Option<String>,
    pub servers: Vec<ServerMcpServerView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpActionView {
    pub enabled: bool,
    pub config_path: Option<String>,
    pub server: ServerMcpServerView,
    pub message: Option<String>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpConfigPathView {
    pub config_path: String,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpRemoveView {
    pub ok: bool,
    pub enabled: bool,
    pub config_path: String,
    pub removed: String,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpServerView {
    pub name: String,
    pub status: String,
    pub display: String,
    pub connected: bool,
    pub tool_count: usize,
    pub resource_count: usize,
    pub prompt_count: usize,
    pub resources: Vec<String>,
    pub prompts: Vec<String>,
    pub last_error: Option<String>,
    pub retry_in_secs: Option<u64>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpResourcesView {
    pub enabled: bool,
    pub resources: Vec<ServerMcpResourceView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpResourceView {
    pub server: String,
    pub uri: String,
    pub name: String,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpPromptsView {
    pub enabled: bool,
    pub prompts: Vec<ServerMcpPromptView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpRegistryView {
    pub entries: Vec<ServerMcpRegistryEntryView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpRegistryEntryView {
    pub name: String,
    pub description: String,
    pub homepage: String,
    pub install_command: Option<String>,
    pub categories: Vec<String>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpPromptView {
    pub server: String,
    pub name: String,
    pub description: Option<String>,
    pub arguments: Vec<ServerMcpPromptArgumentView>,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServerMcpPromptArgumentView {
    pub name: String,
    #[allow(dead_code)]
    pub description: Option<String>,
    pub required: bool,
}

#[derive(Clone, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackendCompletionResponse {
    pub content: String,
}

pub struct StreamingResponse {
    pub thinking: String,
    pub content: String,
    pub tool_results: Vec<ToolExecution>,
    /// P11 — early tool name announcement set by the
    /// `ToolCallPending` agent message and consumed by the status
    /// bar to show "Preparando X…" before the matching
    /// `ToolRequest` arrives. Cleared on `ToolRequest` and on
    /// streaming finalize.
    pub partial_tool: Option<String>,
    pub last_error: Option<String>,
    pub finish_reason: Option<String>,
    pub duration_ms: Option<u64>,
    pub last_input_tokens: u64,
    pub last_output_tokens: u64,
    pub content_chunks: usize,
    pub thinking_chunks: usize,
    /// When this turn began, on this machine's clock. What makes «a long task»
    /// measurable at the moment it dies, when no duration has arrived yet
    /// (decision 6.4, lote 219).
    pub started_at: std::time::Instant,
}

impl StreamingResponse {
    pub fn new() -> Self {
        Self {
            thinking: String::new(),
            content: String::new(),
            tool_results: vec![],
            partial_tool: None,
            last_error: None,
            finish_reason: None,
            duration_ms: None,
            last_input_tokens: 0,
            last_output_tokens: 0,
            content_chunks: 0,
            thinking_chunks: 0,
            started_at: std::time::Instant::now(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ToolStub {
    pub tool_name: String,
    pub args: serde_json::Value,
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct ScrollArea {
    pub area: ratatui::layout::Rect,
    pub total_lines: usize,
    pub visible_height: usize,
    pub max_scroll: usize,
}

#[derive(Clone)]
pub struct ClickableRegion {
    pub rect: ratatui::layout::Rect,
    pub action: ClickAction,
}

/// Where the composer's words were painted, so a click on one of them can put
/// the caret in front of the character it landed on (lote 185).
///
/// Only the frame knows how the text wrapped: a click arrives with a row and a
/// column and nothing else, and the wrap depends on the width, the borders, the
/// queue above the text and the scroll the caret forced. The renderer records
/// it as it paints; the click reads it.
#[derive(Clone, Debug, Default)]
pub struct InputHit {
    /// The rows and columns the text occupies, prompt included.
    pub rect: ratatui::layout::Rect,
    /// For each painted line, the cell each caret boundary sits on, with the
    /// byte offset in the composer's text that boundary means. Two boundaries
    /// share a cell when a character is two cells wide; the last one wins.
    pub lines: Vec<Vec<(u16, usize)>>,
}

/// P10a — one endpoint of a text selection, in content-space (the
/// chat's wrapped-line coordinate system). `content_line` is the
/// VISUAL line index, not the source message index — every wrap
/// counts as one line. Carrying `session_id` lets us drop the
/// selection on a session switch (P10d) and reason about which
/// transcript the range lives in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionPoint {
    pub session_id: String,
    pub content_line: usize,
    pub col: u16,
}

/// P10c — direction of the autoscroll forced by holding the drag
/// at the edge of the chat area. `Up` = scroll up (towards older
/// lines), `Down` = scroll down (towards newer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionAutoscroll {
    Up,
    Down,
}

#[derive(Clone)]
pub enum ClickAction {
    ToggleThinking(String),
    ToggleCompaction(String),
    /// «guardar» / «rechazar» on a skill proposal message: the same as
    /// `/skill si Pn` and `/skill no Pn`.
    AnswerSkillProposal {
        id: String,
        accept: bool,
    },
    OpenToolModal(ToolExecution),
    SelectCommand(usize),
    SelectMode(usize),
    SelectMention(usize),
    SelectApproval(usize),
    SelectUserQuestionOption(usize),
    RemoveImage(usize),
    PreviewImage(usize),
    /// Open the image preview modal for a file path extracted from a tool result.
    OpenImagePreview(String),
    /// Give keyboard focus to a sub-agent panel in the swarm grid (payload:
    /// the member's session_id) — same effect as Tab-cycling onto it.
    FocusSubagentPanel(String),
    /// Begin dragging the chat scrollbar thumb. The `u16` is the
    /// row offset (in cells) between the click point and the top of
    /// the thumb — used by the Drag handler to keep the relative
    /// grab point stable while the cursor moves. Drag never starts
    /// text selection (the scrollbar column is excluded from the
    /// selectable chat area).
    StartScrollbarDrag(u16),
    /// Easter-egg click on the "BLAZER" badge in the top bar. Triggers
    /// a short "party mode" gradient sweep; 5 clicks within 2s drop
    /// the user into the Matrix rain.
    BrandBadge,
    // Modal item selection (visual index into filtered list)
    SelectProviderEntry(usize),
    SelectModelEntry(usize),
    SelectSessionEntry(usize),
    /// A click on a `/help` row (visual index into the filtered list).
    /// Answers exactly like Enter: it opens the row's sheet, and runs nothing —
    /// an order is run from there with `Ctrl+E`.
    OpenHelpEntry(usize),
    /// A row of a list picker that answers like Enter (`/effort` and the orders
    /// that borrow it, `/theme`, the MCP pickers): the visual index in its
    /// filtered list. A click chooses it; the pointer only highlights it.
    PickListRow(usize),
    // Sync modal (Target screen: pick a target row; Sessions screen: toggle
    // a diff row's checkbox; both screens also expose Push/Pull/Confirm as
    // real buttons per spec).
    SyncSelectTarget(usize), // usize::MAX = "nuevo"
    SyncToggleSession(usize),
    SyncToggleMemory(usize),
    SyncSetPush,
    SyncSetPull,
    SyncConfirm,
}

#[cfg(test)]
mod tests {
    /// `save_client_toml` re-serialises the whole config, so a table the TUI
    /// does not use still has to be carried by [`super::BlazerClientToml`] or
    /// writing any setting drops it from the person's file. `[notify] desktop`
    /// is one of those: it is the answer to «may Blazer put notices on my
    /// desktop?», and the TUI used to erase it (04-12).
    #[test]
    fn a_setting_the_tui_does_not_use_survives_a_save() {
        let parsed: super::BlazerClientToml =
            toml::from_str("[connection]\nmode = \"direct\"\n\n[notify]\ndesktop = false\n").unwrap();
        let written = toml::to_string_pretty(&parsed).unwrap();
        assert!(written.contains("[notify]"), "{written}");
        assert!(written.contains("desktop = false"), "{written}");

        // And the switch comes back as the `false` it was, not as "unset".
        let again: super::BlazerClientToml = toml::from_str(&written).unwrap();
        assert_eq!(
            again.notify.and_then(|table| table.desktop),
            Some(false),
            "{written}"
        );
    }

    // In server mode the TUI asked its own copy of models.dev which rungs a
    // model takes. A model only the server has is not in that copy, so `/effort`
    // and the profile form fell back to the generic levels. `/api/backend` now
    // carries the ladder the server resolved, per model.
    #[test]
    fn the_servers_effort_ladders_are_read_per_model() {
        let state: super::ServerBackendStateView = serde_json::from_value(serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local",
            "activeModel": "mimo-v3",
            "providers": [{
                "id": "local",
                "label": "Local",
                "provider": "openai",
                "baseUrl": "http://local",
                "activeModel": "mimo-v3",
                "models": ["mimo-v3"],
                "modelEffortValues": {"mimo-v3": ["low", "max"]}
            }]
        }))
        .unwrap();
        let provider = &state.providers[0];
        assert_eq!(
            provider.effort_values_for_model("mimo-v3"),
            Some(vec!["low".to_string(), "max".to_string()])
        );
        assert_eq!(
            provider.effort_values_for_model("otro"),
            None,
            "a model the server says nothing about leaves the local catalogue in charge"
        );

        // A server older than the field sends no key at all: everything stays
        // as it was.
        let old: super::ServerBackendStateView = serde_json::from_value(serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local",
            "activeModel": "mimo-v3",
            "providers": [{
                "id": "local",
                "label": "Local",
                "provider": "openai",
                "baseUrl": "http://local",
                "activeModel": "mimo-v3",
                "models": ["mimo-v3"]
            }]
        }))
        .unwrap();
        assert_eq!(old.providers[0].effort_values_for_model("mimo-v3"), None);
    }

    // A2 parity: the server's BackendStateView sends the full workload routing
    // (title route, per-workload configured models, embeddings) — the TUI's
    // Deserialize used to silently DISCARD all of it, so none of these could
    // ever be shown. This pins that a real server payload arrives intact.
    #[test]
    fn backend_state_view_keeps_title_route_models_and_embeddings() {
        let payload = serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local",
            "activeProviderKind": "openai",
            "activeModel": "ornith-1.0-35b",
            "configuredTitleProviderId": "gemma-title",
            "configuredVisionModel": "gemma4-e4b",
            "configuredTitleModel": "gemma-title-270m",
            "routes": {
                "agent": {"route": "agent", "providerId": "local", "providerLabel": "Local",
                           "providerKind": "openai", "baseUrl": "http://x", "model": "ornith-1.0-35b",
                           "visionSupported": true, "configuredProviderId": null},
                "title": {"route": "title", "providerId": "gemma-title", "providerLabel": "Gemma Title",
                           "providerKind": "openai", "baseUrl": "http://y", "model": "gemma-title-270m",
                           "visionSupported": false, "configuredProviderId": "gemma-title"},
                "embeddings": {"route": "embeddings", "providerId": "granite-embed",
                           "providerLabel": "Granite", "providerKind": "openai", "baseUrl": "http://z",
                           "model": null, "visionSupported": false, "configuredProviderId": "granite-embed"}
            },
            "providers": []
        });
        let state: super::ServerBackendStateView = serde_json::from_value(payload).unwrap();
        assert_eq!(
            state.configured_title_provider_id.as_deref(),
            Some("gemma-title")
        );
        assert_eq!(state.configured_vision_model.as_deref(), Some("gemma4-e4b"));
        assert_eq!(
            state.configured_title_model.as_deref(),
            Some("gemma-title-270m")
        );
        let routes = state.routes.expect("routes must not be discarded");
        assert_eq!(routes.title.as_ref().unwrap().provider_id, "gemma-title");
        assert_eq!(
            routes.embeddings.as_ref().unwrap().provider_id,
            "granite-embed"
        );
        assert_eq!(
            routes.agent.as_ref().unwrap().model.as_deref(),
            Some("ornith-1.0-35b")
        );
    }

    // Older servers without these fields must keep deserializing.
    #[test]
    fn backend_state_view_tolerates_old_servers() {
        let payload = serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local",
            "activeModel": null,
            "providers": []
        });
        let state: super::ServerBackendStateView = serde_json::from_value(payload).unwrap();
        assert!(state.routes.is_none());
        assert!(state.configured_title_provider_id.is_none());
    }

    #[test]
    fn legacy_workspace_max_context_is_ignored_not_error() {
        let toml = r#"
[connection]
mode = "server"
[workspace]
max_context_tokens = 262144
"#;
        let parsed: super::BlazerClientToml =
            toml::from_str(toml).expect("legacy config must load");
        assert!(parsed.connection.is_some());
    }

    #[test]
    fn workloads_parse_per_mode_and_survive_a_round_trip() {
        // The two modes are separate because a provider id is only meaningful in
        // its own catalog: "local" is a server-side provider, "lmstudio" is a
        // direct-catalog entry. Sharing one table would break on every mode switch.
        let toml_text = r#"
[connection]
mode = "server"

[workloads.server.title]
provider = "local"
model = "qwen3.6-4b"

[workloads.direct.vision]
provider = "lmstudio"
model = "qwen3-vl"
"#;
        let parsed: super::BlazerClientToml = toml::from_str(toml_text).unwrap();
        let workloads = parsed.workloads.clone().expect("workloads table");
        assert_eq!(
            workloads.server.get("title").and_then(|p| p.model.clone()),
            Some("qwen3.6-4b".to_string())
        );
        assert_eq!(
            workloads
                .direct
                .get("vision")
                .and_then(|p| p.provider.clone()),
            Some("lmstudio".to_string())
        );
        // Server mode must not see the direct entry, and vice versa.
        assert!(workloads.server.get("vision").is_none());
        assert!(workloads.direct.get("title").is_none());

        let rendered = toml::to_string_pretty(&parsed).unwrap();
        let reparsed: super::BlazerClientToml = toml::from_str(&rendered).unwrap();
        assert_eq!(
            reparsed
                .workloads
                .unwrap()
                .server
                .get("title")
                .unwrap()
                .model
                .as_deref(),
            Some("qwen3.6-4b")
        );
    }

    #[test]
    fn a_config_with_no_workloads_table_still_parses() {
        // Every existing install is this case. Absent means "unset", which means
        // today's behaviour — not an error and not a default to argue with.
        let parsed: super::BlazerClientToml =
            toml::from_str("[connection]\nmode = \"direct\"\n").unwrap();
        assert!(parsed.workloads.is_none());
    }

    #[test]
    fn an_empty_workloads_table_is_not_written_back_out() {
        // Saving must not litter every user's config with empty scaffolding the
        // first time they open an unrelated setting.
        let parsed: super::BlazerClientToml =
            toml::from_str("[connection]\nmode = \"direct\"\n").unwrap();
        let rendered = toml::to_string_pretty(&parsed).unwrap();
        assert!(!rendered.contains("workloads"), "rendered:\n{rendered}");
    }

    #[test]
    fn an_unknown_task_name_does_not_stop_the_config_loading() {
        // This is a preference file. A key from a newer build, or a typo, must
        // cost the user a preference — never their TUI. Unknown keys are carried
        // as data and simply never resolved (no TaskSlot matches them).
        let toml_text = r#"
[workloads.server.title]
model = "qwen3.6-4b"

[workloads.server.telepathy]
model = "nope"
"#;
        let parsed: super::BlazerClientToml = toml::from_str(toml_text).unwrap();
        let workloads = parsed.workloads.expect("workloads table");
        assert_eq!(
            workloads.server.get("title").unwrap().model.as_deref(),
            Some("qwen3.6-4b")
        );
        assert!(workloads.server.contains_key("telepathy"));
    }

    #[test]
    fn a_malformed_entry_is_a_load_error_the_caller_can_swallow_not_a_panic() {
        // `load_client_toml_for_write` already surfaces parse failures as Err.
        // What must never happen is a panic on the way in.
        let toml_text = "[workloads.server.title]\nmodel = 42\n";
        assert!(toml::from_str::<super::BlazerClientToml>(toml_text).is_err());
    }

    #[test]
    fn ui_skills_enabled_parses_independently_of_the_claude_code_flag() {
        // Two separate switches: the master one and the ~/.claude import.
        let parsed: super::BlazerClientToml =
            toml::from_str("[ui]\nskills_enabled = false\nclaude_code_skills_enabled = true\n")
                .unwrap();
        let ui = parsed.ui.unwrap();
        assert_eq!(ui.skills_enabled, Some(false));
        assert_eq!(ui.claude_code_skills_enabled, Some(true));

        // Absent → None; the resolution helper defaults that to true.
        let parsed: super::BlazerClientToml = toml::from_str("[ui]\nlang = \"es\"\n").unwrap();
        assert_eq!(parsed.ui.unwrap().skills_enabled, None);
    }

    #[test]
    fn ui_claude_code_skills_enabled_parses_and_defaults_to_none() {
        // Explicit false parses into the named field, unknown keys still land
        // in `extra` (re-saving must not drop them).
        let parsed: super::BlazerClientToml =
            toml::from_str("[ui]\nclaude_code_skills_enabled = false\nmouse = true\n").unwrap();
        let ui = parsed.ui.unwrap();
        assert_eq!(ui.claude_code_skills_enabled, Some(false));
        assert!(ui.extra.contains_key("mouse"));

        // Absent → None; the resolution helper defaults that to true.
        let parsed: super::BlazerClientToml = toml::from_str("[ui]\nlang = \"en\"\n").unwrap();
        assert_eq!(parsed.ui.unwrap().claude_code_skills_enabled, None);
    }
}

/// The shipped `client.example.toml` must actually describe this struct.
///
/// Every section here is an `Option`, so an example whose keys have drifted
/// still deserialises — to `None` all the way down. Parsing therefore proves
/// nothing on its own, and these assertions read values back out. The file is
/// a promise to anyone cloning the repo: copy it, edit it, it works. Written
/// for the OSS release, and it is kept honest by the assertions below.
#[cfg(test)]
mod shipped_client_example {
    use super::BlazerClientToml;

    fn example() -> BlazerClientToml {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/<name>/ has two ancestors")
            .join("examples/client.example.toml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} is missing: {e}", path.display()));
        toml::from_str(&text).expect("client.example.toml no longer parses")
    }

    #[test]
    fn the_connection_section_still_lands() {
        let connection = example()
            .connection
            .expect("[connection] did not deserialise — the example's keys no longer match");
        let mode = connection.mode.unwrap_or_default();
        assert!(
            ["direct", "server", "offline"].contains(&mode.as_str()),
            "[connection].mode is `{mode}`, which the TUI does not recognise"
        );
    }

    /// Every `[section]` the struct above can actually receive.
    ///
    /// Kept beside the test rather than derived, because `Option` fields
    /// serialise to nothing when unset — there is no way to ask serde what it
    /// would accept. Adding a field to `BlazerClientToml` means adding it
    /// here; the cost of that is one line, and the thing it buys is that an
    /// example cannot document a section nothing reads.
    const DECLARED_SECTIONS: &[&str] = &[
        "connection",
        "workspace",
        "ui",
        "workloads",
        "recap",
        "dictation",
    ];

    #[test]
    fn the_example_documents_no_section_the_tui_cannot_read() {
        // This is the check that was missing. The example used to carry
        // `[modes]`, `[tools]`, `[sessions]` and `[workspace]` keys, none of
        // which any code read — and `[tools]` listed `bash_forbidden`, which
        // reads as a safety control and enforced nothing. Real tool
        // permissions live in ~/.blazer/permissions.json (`/permisos`).
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .unwrap()
            .join("examples/client.example.toml");
        let text = std::fs::read_to_string(path).unwrap();
        let table: toml::Table = toml::from_str(&text).expect("example is valid TOML");

        for section in table.keys() {
            assert!(
                DECLARED_SECTIONS.contains(&section.as_str()),
                "client.example.toml documents `[{section}]`, which \
                 BlazerClientToml does not declare — so every key under it is \
                 silently dropped and the example is teaching a setting that \
                 does not exist"
            );
        }
    }

    #[test]
    fn commented_out_keys_are_still_real_keys() {
        // The example teaches mostly through commented lines. A commented key
        // that no longer exists is the worst kind of rot: uncommenting it is
        // silently ignored, so the reader concludes the feature is broken.
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .unwrap()
            .join("examples/client.example.toml");
        let text = std::fs::read_to_string(path).unwrap();

        // Uncomment everything that looks like `# key = value` and re-parse.
        // Any key the struct rejects surfaces here instead of in a user's lap.
        //
        // Only `# key = value` where key is a valid TOML bare key. Prose is
        // full of lines like "`direct` = the app embeds the core", and
        // uncommenting those turns the check into a test of my own heuristic
        // rather than of the example.
        fn uncomment(line: &str) -> Option<String> {
            let rest = line.trim_start().strip_prefix('#')?.trim_start();

            // A commented-out table header is part of the suggestion too:
            // without it, the keys underneath land in the previous table and
            // collide there instead of being checked where they belong.
            if rest.starts_with('[') && rest.ends_with(']') {
                return Some(rest.to_string());
            }

            let (key, _) = rest.split_once('=')?;
            let key = key.trim();
            let bare = !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            // Model ids are quoted keys — slashes and colons and all.
            let quoted = key.len() >= 2 && key.starts_with('"') && key.ends_with('"');
            if !bare && !quoted {
                return None;
            }
            Some(rest.to_string())
        }

        let uncommented: String = text
            .lines()
            .map(|line| uncomment(line).unwrap_or_else(|| line.to_string()))
            .collect::<Vec<_>>()
            .join("\n");

        match toml::from_str::<BlazerClientToml>(&uncommented) {
            Ok(_) => {}
            Err(e) => panic!(
                "a commented-out key in client.example.toml is no longer valid \
                 (uncommenting the example's own suggestions fails to parse): {e}"
            ),
        }
    }
}

/// Lote 195: el reparto por tipo necesita saber qué produce cada modelo, y en
/// modo directo esa respuesta solo está en lo que el `/models` del endpoint
/// declaró. Se guardaba la entrada y se tiraba la salida, así que tras un
/// reinicio un generador de imagen volvía a parecer de chat.
#[cfg(test)]
mod declared_outputs_tests {
    use super::*;

    #[test]
    fn what_the_endpoint_says_it_produces_survives_a_refresh_and_a_restart() {
        let facts = blazer_common::llm::DeclaredModelFacts {
            model_output_modalities: BTreeMap::from([(
                "acme/painter-1".to_string(),
                vec!["image".to_string(), "text".to_string()],
            )]),
            model_input_modalities: BTreeMap::from([(
                "acme/painter-1".to_string(),
                vec!["text".to_string()],
            )]),
            ..Default::default()
        };

        let mut connection = BlazerClientTomlConnection::default();
        connection.absorb_declared_models(&facts);
        assert_eq!(
            connection.model_output_modalities.get("acme/painter-1"),
            Some(&vec!["image".to_string(), "text".to_string()]),
            "the output side is kept, so the kind can be resolved after a restart"
        );

        // Through the file, which is where a restart reads it from.
        let toml = toml::to_string(&connection).expect("the connection writes");
        assert!(
            toml.contains("model_output_modalities"),
            "the file carries it: {toml}"
        );
        let parsed: BlazerClientTomlConnection =
            toml::from_str(&toml).expect("and reads back");
        assert_eq!(
            parsed.declared_model_facts().model_output_modalities,
            facts.model_output_modalities
        );
    }
}
