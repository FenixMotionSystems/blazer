//! The headless agent host: the process that keeps agents alive without a
//! screen.
//!
//! `blazer run`, `blazer agents …` and `blazer mcp` are all thin clients of
//! this. The agents themselves run here, with the same `AgentBuilder` the TUI
//! uses, so tools, providers, profiles and compaction behave identically.
//!
//! Two rules shape the code:
//!
//! * **No stop is lost.** Every stop is appended to the agent's queue before
//!   anybody is told. A `watch` that arrives late still sees it.
//! * **No silent refusal.** A permission or question nobody answered is
//!   rejected with a reason the model can read, and the reason is kept for the
//!   final report.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, oneshot, Semaphore};
use tokio_util::sync::CancellationToken;

use blazer_common::cost::{estimate_turn_cost, TokenUsage};
use blazer_common::lang::pick;
use blazer_common::llm::{self, LlmProvider, ProviderConfig, ProviderKind};
use blazer_common::tx;
use blazer_core::hooks::{AgentHook, HookPreToolUseResult, HookToolContext};
use blazer_core::{AgentBuilder, AgentMessage, HostMessage, PermissionMode};

use crate::agents_proto::*;
use crate::server_agent;

pub const DEFAULT_MAX_CONCURRENT: usize = 3;

/// Where a machine declares its per-provider ceilings: `local=1,mistral=2`.
///
/// Off by default — unset or empty means no ceiling for any provider, which is
/// exactly the host of yesterday. It is read when `agents serve` starts, so a
/// running daemon keeps the numbers it was started with.
pub const PROVIDER_LIMITS_ENV: &str = "BLAZER_AGENT_PROVIDER_LIMITS";

/// The provider ceilings this process was started with, from
/// [`PROVIDER_LIMITS_ENV`].
pub fn provider_limits_from_env() -> BTreeMap<String, usize> {
    provider_limits_from_str(&std::env::var(PROVIDER_LIMITS_ENV).unwrap_or_default())
}

/// `local=1,mistral=2` as a map. A pair nobody can read is skipped instead of
/// taking the daemon down: a typo must not cost the host its start.
pub fn provider_limits_from_str(raw: &str) -> BTreeMap<String, usize> {
    raw.split(',')
        .filter_map(|pair| {
            let (provider, limit) = pair.split_once('=')?;
            let provider = provider.trim();
            let limit: usize = limit.trim().parse().ok()?;
            (!provider.is_empty() && limit > 0).then(|| (provider.to_string(), limit))
        })
        .collect()
}

/// What asking a local provider how many requests it serves at once came back
/// with. llama.cpp answers it in `/props` (`total_slots`, its `--parallel`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalSlots {
    /// It said how many: this is the ceiling its agents run under.
    Slots(usize),
    /// It answered, but not with a `total_slots` a ceiling can be built from.
    Silent(String),
    /// Nothing answered at its `/props`.
    Unreachable(String),
    /// Not a local endpoint: this host does not ask cloud providers.
    Remote,
    /// The machine set this provider's ceiling by hand. The probe is not the
    /// boss, so it did not even ask.
    SetByHand(usize),
}

impl LocalSlots {
    /// The line this answer leaves in the daemon's registry (`host.log`), when
    /// it deserves one. A ceiling that was read is not news; a local provider
    /// whose slots could not be read is, because the machine is then running
    /// with the limit it used to have: none.
    pub fn notice(&self, provider: &str) -> Option<String> {
        match self {
            Self::Silent(why) => Some(format!(
                "anfitrión: el proveedor local «{provider}» contestó a /props {why}; sus agentes corren sin tope"
            )),
            Self::Unreachable(why) => Some(format!(
                "anfitrión: el proveedor local «{provider}» no contestó a /props ({why}); sus agentes corren sin tope"
            )),
            Self::Slots(_) | Self::Remote | Self::SetByHand(_) => None,
        }
    }
}

/// Ask a local provider what `/props` knows about its slots.
///
/// Only a local endpoint is asked: a cloud provider has no `/props`, and
/// guessing one from its answer would be inventing a ceiling. A short timeout
/// because this happens before an agent starts; llama.cpp answers at once when
/// it is up.
async fn probe_local_slots(base_url: &str) -> LocalSlots {
    if !blazer_common::stream_guard::endpoint_is_local(base_url) {
        return LocalSlots::Remote;
    }
    let url = blazer_common::reasoning::props_url_for_base(base_url);
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(client) => client,
        Err(error) => return LocalSlots::Unreachable(error.to_string()),
    };
    let body = match client.get(&url).send().await {
        Ok(response) if response.status().is_success() => match response.text().await {
            Ok(body) => body,
            Err(error) => return LocalSlots::Unreachable(error.to_string()),
        },
        Ok(response) => {
            return LocalSlots::Silent(format!("con HTTP {}", response.status().as_u16()))
        }
        Err(error) => return LocalSlots::Unreachable(error.to_string()),
    };
    match blazer_common::reasoning::props_total_slots(&body) {
        Some(slots) => LocalSlots::Slots(slots),
        None => LocalSlots::Silent("sin total_slots".into()),
    }
}

/// The ceilings of this machine, from the two places it can write them: the
/// environment and `[agent_limits]` in the client config.
///
/// The environment wins for a provider both name — it is the one that can be
/// set for a single run — and the file supplies the rest. Neither is required:
/// two empty sources mean no ceiling, exactly as before lote 27.
pub fn provider_limits_from_sources(
    env: BTreeMap<String, usize>,
    file: BTreeMap<String, usize>,
) -> BTreeMap<String, usize> {
    let mut limits = file;
    limits.extend(env);
    limits
}

/// `[agent_limits]` from the config the launcher reads: the project's own
/// `blazer-client.toml` first, then the person's `~/.blazer/client.toml` and
/// the older `~/.blazer/config.toml`. The first file that names a provider
/// keeps it, the same rule `[agents.*]` profiles follow.
///
/// A file nobody can parse is skipped instead of taking the daemon down: a
/// typo in one table must not cost the host its other settings.
pub fn agent_limits_from_config(cwd: Option<&Path>) -> BTreeMap<String, usize> {
    let mut limits = BTreeMap::new();
    for path in client_config_candidates(cwd) {
        let Some(config) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| toml::from_str::<ClientToml>(&text).ok())
        else {
            continue;
        };
        for (provider, limit) in config.agent_limits.unwrap_or_default() {
            if !provider.trim().is_empty() && limit > 0 {
                limits.entry(provider.trim().to_string()).or_insert(limit);
            }
        }
    }
    limits
}

/// The files `[agent_limits]` may live in, in the order the rest of the host
/// config is read. `find_client_config_path` answers the first two; the third
/// is the name the TUI falls back to for the same settings.
fn client_config_candidates(cwd: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = cwd.and_then(find_client_config_path) {
        paths.push(path);
    }
    {
        let blazer_dir = blazer_core::blazer_dir();
        for name in ["client.toml", "config.toml"] {
            let path = blazer_dir.join(name);
            if path.exists() && !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

/// `[peers] remote` from the config the launcher reads: what a host does with
/// a message from a session on another machine. The first file that has the
/// table answers; a file that cannot be read is skipped, and a value this
/// build does not know keeps asking (`RemoteInbound::from_setting`).
pub fn peers_remote_from_config(cwd: Option<&Path>) -> blazer_core::peer_sessions::RemoteInbound {
    use blazer_core::peer_sessions::RemoteInbound;
    for path in client_config_candidates(cwd) {
        let Some(config) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| toml::from_str::<ClientToml>(&text).ok())
        else {
            continue;
        };
        if let Some(peers) = config.peers {
            return RemoteInbound::from_setting(peers.remote.as_deref());
        }
    }
    RemoteInbound::default()
}

/// `[peers] local` from the same config: whether this process and the other
/// Blazer windows of this computer see each other.
pub fn peers_local_from_config(cwd: Option<&Path>) -> bool {
    client_config_candidates(cwd)
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter_map(|text| toml::from_str::<ClientToml>(&text).ok())
        .find_map(|config| config.peers)
        .is_none_or(|peers| crate::neighbours::allowed(peers.local.as_deref()))
}

/// The ceilings `agents serve` starts with.
pub fn provider_limits_for_daemon() -> BTreeMap<String, usize> {
    provider_limits_from_sources(
        provider_limits_from_env(),
        agent_limits_from_config(std::env::current_dir().ok().as_deref()),
    )
}

const TRACE_LIMIT: usize = 5_000;
/// How many trace lines a record keeps for `show` after a restart. The file is
/// rewritten on every state change, so it holds the tail, not the whole run:
/// the transcript in the session store is the complete record.
const PERSISTED_TRACE_LINES: usize = 200;

/// Where the host socket and its clients meet. Tests point this at a tempdir;
/// the product uses `~/.blazer/agents`.
#[derive(Clone, Debug)]
pub struct RuntimePaths {
    pub dir: PathBuf,
    /// Where the socket itself lives, when it is not `<dir>/host.sock`. A Unix
    /// socket path holds ~108 bytes, so the real host puts it on a short path
    /// derived from its folder instead of nesting it under that folder.
    socket: Option<PathBuf>,
}

impl RuntimePaths {
    pub fn default_runtime() -> Self {
        if let Some(dir) = std::env::var_os("BLAZER_AGENTS_DIR") {
            return Self::default_runtime_in(PathBuf::from(dir));
        }
        Self::default_runtime_in(blazer_core::blazer_dir().join("agents"))
    }

    /// The host's own paths for an agents directory, socket included.
    pub fn default_runtime_in(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        // The same folder must always yield the same socket, or a client would
        // start a second host instead of talking to the running one.
        let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
        #[cfg(unix)]
        let socket = Some(short_socket_path(&dir));
        #[cfg(not(unix))]
        let socket = None;
        Self { dir, socket }
    }

    /// An explicit directory, socket and all (tests, embedded hosts).
    #[cfg(test)]
    pub fn in_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            socket: None,
        }
    }

    pub fn socket_path(&self) -> PathBuf {
        self.socket
            .clone()
            .unwrap_or_else(|| self.dir.join("host.sock"))
    }

    /// Where the host listens, in this platform's terms.
    fn address(&self) -> String {
        #[cfg(unix)]
        {
            self.socket_path().to_string_lossy().into_owned()
        }
        #[cfg(windows)]
        {
            windows_pipe_name(&self.dir)
        }
    }

    /// Where the host leaves the credential every order has to carry.
    pub fn token_path(&self) -> PathBuf {
        self.dir.join(HOST_TOKEN_FILE)
    }

    /// Leave a fresh credential for the clients: `0600`, in a folder only this
    /// user can open.
    ///
    /// Called by the host when it binds. Writing a new one every time is on
    /// purpose — a token left behind by a host that died is not a password that
    /// still works.
    pub fn write_token(&self) -> Result<String> {
        restrict_to_this_user(&self.dir)?;
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        blazer_common::auth::write_secret_file(&self.token_path(), token.as_bytes()).with_context(
            || {
                tx!(
                    "could not write the agents host credential to {}",
                    "no pude escribir la credencial del anfitrión en {}",
                    self.token_path().display()
                )
            },
        )?;
        Ok(token)
    }

    /// The credential the host left. A client that cannot read one does not
    /// send the order: without it, any process of this machine could launch
    /// agents that spend the person's keys (26.2).
    pub fn read_token(&self) -> Result<String> {
        let path = self.token_path();
        let text = std::fs::read_to_string(&path).with_context(|| {
            tx!(
                "the agents host has left no credential in {} (is it running?)",
                "el anfitrión de agentes no ha dejado credencial en {} (¿está arrancado?)",
                path.display()
            )
        })?;
        let token = text.trim().to_string();
        if token.is_empty() {
            anyhow::bail!(
                "{}",
                tx!(
                    "the credential {} is empty",
                    "la credencial {} está vacía",
                    path.display()
                )
            );
        }
        Ok(token)
    }
}

/// The file inside the host's folder that holds the credential.
pub const HOST_TOKEN_FILE: &str = "token";

/// Close the host's folder to everybody but this user.
///
/// `0700` on Unix: the credential is worth nothing if another account can read
/// the folder and take the token for its own orders. Windows has no mode bits —
/// the folder lives under the person's own profile, whose ACL already leaves
/// other users out, and the credential (still created `0600` through the same
/// helper) is what actually decides who may give an order.
/// [`docs/environment.md`](../docs/environment.md) has the whole rule.
pub(crate) fn restrict_to_this_user(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| {
        tx!(
            "could not create the folder {}",
            "no pude crear la carpeta {}",
            dir.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).with_context(|| {
            tx!(
                "could not close the folder {}",
                "no pude cerrar la carpeta {}",
                dir.display()
            )
        })?;
    }
    Ok(())
}

/// Whether two credentials are the same, comparing every byte whatever the
/// difference is — the same shape the server's internal token uses.
pub(crate) fn tokens_match(expected: &str, given: &str) -> bool {
    expected.len() == given.len()
        && expected
            .as_bytes()
            .iter()
            .zip(given.as_bytes())
            .fold(0u8, |difference, (left, right)| difference | (left ^ right))
            == 0
}

/// FNV-1a of a folder, as sixteen hex digits: tiny, and the same on every
/// platform and compiler version. Two names derive from it — the Unix socket
/// and the Windows pipe — so one folder is one name wherever it is served.
#[cfg(any(unix, windows, test))]
fn folder_hash(dir: &Path) -> u64 {
    dir.to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

/// A socket path short enough for the kernel (~108 bytes), for a host folder
/// that can be as deep as the person's projects are: `blazer-<hash>.sock`
/// under the session's runtime dir, or under a per-user temp dir when there is
/// none. The hash is of the folder, so every client of one host agrees.
#[cfg(unix)]
fn short_socket_path(dir: &Path) -> PathBuf {
    socket_folder().join(format!("{:016x}.sock", folder_hash(dir)))
}

/// Where Blazer keeps its sockets: a short path of this user's own.
#[cfg(unix)]
pub(crate) fn socket_folder() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .map(|path| path.join("blazer"))
        .unwrap_or_else(|| {
            // No session runtime dir: /tmp, per user, so two people on one
            // machine never share a socket. `getuid` is safe here (it cannot
            // fail and touches no memory).
            std::env::temp_dir().join(format!("blazer-{}", unsafe { libc::getuid() }))
        })
}

/// A start order, already normalized. Kept separate from `Request::Start` so
/// tests and the MCP wrapper can launch without faking a wire message.
#[derive(Clone, Debug)]
pub struct LaunchSpec {
    pub prompt: String,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub mode: String,
    pub profile: Option<String>,
    /// `direct` or `server`, already validated. `None` follows the `mode` in
    /// `client.toml`.
    pub connection: Option<String>,
    /// How hard the model thinks, normalized to one of
    /// [`AGENT_EFFORT_LEVELS`] or to the words that ask for nothing (`auto`,
    /// `default`). `None` is «nobody said»: the profile, then the connection,
    /// decide. Kept as written — `Some("auto")` is an instruction that beats a
    /// profile — so [`effective_effort`] can tell it from silence.
    pub effort: Option<String>,
    pub name: Option<String>,
    pub max_cost: Option<f64>,
    pub max_steps: Option<usize>,
    pub origin: String,
    pub wait_replies: bool,
    /// Whether this agent's commits carry the Blazer co-author line. Absent
    /// (`true`) keeps the environment's answer (`BLAZER_COAUTHOR`), which is
    /// what the TUI uses; `false` is `blazer run --no-coauthor` and the MCP's
    /// `coauthor: false`.
    pub coauthor: bool,
    /// Tools switched on that a session starts without: `blazer run --tools
    /// script`, `--browser`, `--computer-use`. Checked in
    /// [`LaunchSpec::from_request`], against [`AGENT_OPENABLE_TOOLS`].
    pub tools: Vec<String>,
    /// A git worktree of its own, asked for by name (encargo 272): the agent
    /// works in `<blazer home>/worktrees/<repo>/<name>` on branch
    /// `blazer/<name>` from the current HEAD, instead of in `cwd`. `None`
    /// means no worktree — the default, and nobody is put in one without
    /// asking.
    pub worktree: Option<String>,
}

/// The tools a start may switch on, by the name `/tools` uses in the TUI. The
/// browser and the desktop doors joined code mode here when their command-line
/// flags returned (lote 222): a headless agent asked for either gets it, the
/// way the TUI's sessions do.
pub const AGENT_OPENABLE_TOOLS: &[&str] = &["script", "browser", "computer-use"];

/// The reasoning-effort levels an agent can be launched with: the vocabulary
/// `/effort` takes (`GENERIC_EFFORT_LEVELS` in the TUI), so the MCP, the TUI
/// and the host cannot drift into different names for the same rung.
pub const AGENT_EFFORT_LEVELS: [&str; 7] =
    ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Whether this level is an instruction to send nothing and let the provider's
/// own default stand: the words `/effort` clears itself with, and nothing at
/// all. Every other word — including a llama.cpp template's own rungs — is a
/// level someone down the line understands.
fn effort_sends_nothing(value: &str) -> bool {
    matches!(
        value.trim().to_lowercase().as_str(),
        "" | "auto" | "default" | "clear" | "off"
    )
}

/// A level a start order carries, normalized: trimmed, lowercased, and empty
/// for «nobody said» (which is not the same as `auto` — that one is an
/// instruction). A word nobody knows is refused here; later it would be the
/// provider's own 400, hours from the typo.
fn normalize_effort(value: &str) -> Result<Option<String>> {
    let lowered = value.trim().to_lowercase();
    if lowered.is_empty() {
        return Ok(None);
    }
    if AGENT_EFFORT_LEVELS.contains(&lowered.as_str())
        || matches!(lowered.as_str(), "auto" | "default" | "clear" | "off")
    {
        return Ok(Some(lowered));
    }
    Err(anyhow!(
        "{}",
        tx!(
            "invalid effort \"{}\": use {} (or \"auto\" to send nothing)",
            "esfuerzo inválido «{}»: usa {} (o «auto» para no mandar nada)",
            value.trim(),
            AGENT_EFFORT_LEVELS.join(", ")
        )
    ))
}

/// How hard this launch thinks, decided in the order the rest of the start
/// follows: what the launcher asked for, then the profile's
/// `reasoning_effort`, then `[connection] reasoning_effort`. `None` sends
/// nothing and leaves the provider's own default in charge.
///
/// A level from the person's own config travels as it is written — a llama.cpp
/// template names its own tiers, and the TUI writes them into profiles — so
/// only the words that mean «nothing» are dropped there.
fn effective_effort(
    spec: &LaunchSpec,
    profile: Option<&ProfileSettings>,
    connection: Option<&ConnectionToml>,
) -> Option<String> {
    if let Some(explicit) = spec
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        // An explicit level wins even when it wins by sending nothing.
        if effort_sends_nothing(explicit) {
            return None;
        }
        return Some(explicit.to_string());
    }
    [
        profile.and_then(|profile| profile.reasoning_effort.as_deref()),
        connection.and_then(|connection| connection.reasoning_effort.as_deref()),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|value| !effort_sends_nothing(value))
    .map(str::to_string)
}

impl LaunchSpec {
    pub fn from_request(req: &Request) -> Result<Self> {
        let Request::Start {
            prompt,
            cwd,
            model,
            provider,
            mode,
            profile,
            connection,
            effort,
            name,
            max_cost,
            max_steps,
            origin,
            wait_replies,
            coauthor,
            tools,
            worktree,
        } = req
        else {
            return Err(anyhow!("not a start request"));
        };
        let tools: Vec<String> = tools.iter().map(|tool| tool.trim().to_lowercase()).collect();
        if let Some(unknown) = tools
            .iter()
            .find(|tool| !AGENT_OPENABLE_TOOLS.contains(&tool.as_str()))
        {
            return Err(anyhow!(
                "{}",
                tx!(
                    "unknown tool \"{unknown}\": only {} can be enabled",
                    "herramienta desconocida «{unknown}»: solo se puede encender {}",
                    AGENT_OPENABLE_TOOLS.join(", ")
                )
            ));
        }
        // `direct` or `server`, normalized here so the rest of the host never
        // has to wonder what a caller meant by `Server`. Anything else is a
        // typo, and refusing it beats quietly taking the other route.
        let connection = match connection
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(value) => {
                let lowered = value.to_lowercase();
                if lowered != "direct" && lowered != "server" {
                    return Err(anyhow!(
                        "{}",
                        tx!(
                            "invalid connection \"{value}\": use \"direct\" or \"server\"",
                            "conexión inválida «{value}»: usa «direct» o «server»"
                        )
                    ));
                }
                Some(lowered)
            }
            None => None,
        };
        let origin = origin.trim().to_string();
        // Any short name a surface has for itself: `cli`, `mcp`, and now
        // `deck`, `fenixpad`… The TUI badges a session with whatever it reads
        // here, so the name reaches the screen as it comes.
        let valid = !origin.is_empty()
            && origin.len() <= 32
            && origin
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if !valid {
            return Err(anyhow!(
                "{}",
                tx!(
                    "invalid origin \"{origin}\": up to 32 characters, lowercase letters, digits and dashes only",
                    "origen inválido «{origin}»: hasta 32 caracteres, solo minúsculas, dígitos y guiones"
                )
            ));
        }
        let cwd = PathBuf::from(cwd);
        if !cwd.is_dir() {
            return Err(anyhow!(
                "{}",
                tx!(
                    "the folder \"{}\" does not exist",
                    "la carpeta «{}» no existe",
                    cwd.display()
                )
            ));
        }
        // A worktree name is one folder name, nothing else: it becomes a
        // directory under Blazer's base folder, so a separator would escape it.
        let worktree = worktree
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                if value == "." || value == ".." || value.contains(['/', '\\']) {
                    Err(anyhow!(
                        "{}",
                        tx!(
                            "invalid worktree name \"{value}\": one folder name only",
                            "nombre de worktree inválido «{value}»: un solo nombre de carpeta"
                        )
                    ))
                } else {
                    Ok(value.to_string())
                }
            })
            .transpose()?;
        Ok(Self {
            prompt: prompt.clone(),
            cwd,
            model: model.clone(),
            provider: provider.clone(),
            // Checked, not taken as it comes: a word nobody knows used to
            // become `auto`, which is the permission that asks nothing.
            mode: match mode.as_deref() {
                Some(value) => checked_permission_mode_name(value)?,
                None => "auto".into(),
            },
            profile: profile.clone(),
            connection,
            // The words `/effort` knows, checked here so a typo is answered
            // now instead of being a provider's 400 later.
            effort: match effort.as_deref() {
                Some(value) => normalize_effort(value)?,
                None => None,
            },
            name: name.clone(),
            max_cost: *max_cost,
            max_steps: *max_steps,
            origin,
            wait_replies: *wait_replies,
            coauthor: *coauthor,
            tools,
            worktree,
        })
    }

    /// The switches the agent is built with: closed, plus what `tools` opens.
    pub fn session_tools(&self) -> blazer_core::tools::SessionTools {
        let mut switches = blazer_core::tools::SessionTools::CLOSED;
        switches.run_script = self.tools.iter().any(|tool| tool == "script");
        switches.browser = self.tools.iter().any(|tool| tool == "browser");
        switches.computer_use = self.tools.iter().any(|tool| tool == "computer-use");
        switches
    }
}

/// The permission modes a headless agent can be started in, as the
/// `agent_start` tool's schema declares them.
pub const AGENT_PERMISSION_MODES: [&str; 5] = ["ask", "edit", "auto", "yolo", "plan"];

/// The two spellings the TUI has for `default`, which `permission_mode_for`
/// already understood. They are not in the tool's schema, but they are not
/// typos either, so they keep working.
const AGENT_PERMISSION_MODE_SYNONYMS: [&str; 2] = ["chat", "default"];

/// Check a mode name at the door, with the valid names in the refusal.
///
/// Anything else used to fall through to `auto` — the mode that approves
/// everything — so a typo bought a permission nobody asked for (23.2). The
/// answer names the five the tool declares, which is what the caller has to
/// choose from.
pub fn checked_permission_mode_name(name: &str) -> Result<String> {
    let lowered = name.trim().to_lowercase();
    let known = AGENT_PERMISSION_MODES.contains(&lowered.as_str())
        || AGENT_PERMISSION_MODE_SYNONYMS.contains(&lowered.as_str());
    if !known {
        return Err(anyhow!(
            "{}",
            tx!(
                "unknown mode \"{}\": use {}",
                "modo desconocido «{}»: usa {}",
                name.trim(),
                AGENT_PERMISSION_MODES.join(", ")
            )
        ));
    }
    Ok(lowered)
}

pub fn permission_mode_for(name: &str) -> PermissionMode {
    match name.trim().to_lowercase().as_str() {
        "ask" => PermissionMode::Ask,
        "edit" => PermissionMode::AcceptEdits,
        "auto" => PermissionMode::BypassPermissions,
        "yolo" => PermissionMode::Yolo,
        "plan" => PermissionMode::Plan,
        "chat" | "default" => PermissionMode::Default,
        _ => PermissionMode::BypassPermissions,
    }
}

/// Tools that are refused whatever the mode says and whatever the caller
/// answers. The guardrails cover irreversible filesystem damage; this covers
/// the two rules the design reserves for the launcher: publishing code and
/// spending money on generated media.
pub fn always_denied_reason(tool: &str, args: &Value) -> Option<String> {
    match tool {
        "generate_image" | "generate_video" => Some(
            "Generar imágenes o vídeo cuesta dinero y está siempre denegado en agentes sin \
             pantalla, en cualquier modo y aunque quien los lanza lo apruebe. No lo repitas: \
             describe lo que querías generar en el informe."
                .to_string(),
        ),
        "bash" | "workspace_exec" | "super_shell_spawn" | "super_shell_write" => {
            let command = args
                .get("command")
                .or_else(|| args.get("text"))
                .and_then(Value::as_str)?;
            command_has_git_push(command).then(|| {
                "`git push` está siempre denegado en agentes sin pantalla: publica código fuera \
                 de esta máquina y ningún modo puede aprobarlo. Haz el commit local y deja el \
                 push para la persona."
                    .to_string()
            })
        }
        _ => None,
    }
}

/// True when a shell command contains a `git push`, including through
/// `bash -c "…"`, `sudo git -C dir push` and surrounded by other commands.
///
/// Deliberately does not use the command classifier: that file belongs to the
/// permissions work, and this is a product rule, not a risk level.
pub fn command_has_git_push(command: &str) -> bool {
    for segment in command.split([';', '&', '|', '\n', '\r']) {
        let tokens: Vec<String> = segment
            .split_whitespace()
            .map(|token| token.trim_matches(|c| c == '"' || c == '\'').to_string())
            .collect();
        for (index, token) in tokens.iter().enumerate() {
            if token != "git" && !token.ends_with("/git") {
                continue;
            }
            let mut cursor = index + 1;
            while cursor < tokens.len() {
                let next = tokens[cursor].as_str();
                if next == "push" {
                    return true;
                }
                if next == "-C" || next == "--git-dir" || next == "--work-tree" || next == "-c" {
                    cursor += 2;
                    continue;
                }
                if next.starts_with('-') {
                    cursor += 1;
                    continue;
                }
                break;
            }
        }
    }
    false
}

// =============================================================================
// Provider resolution
// =============================================================================

/// The host's always-deny policy, enforced at the last gate before execution.
///
/// The event loop catches most of these to explain and record them, but a tool
/// the mode lets run straight through never asks for approval — and would slip
/// past an event-only check. A hook sees every call.
struct PolicyHook {
    /// Set when the agent reached its spending or step cap. The cancel that
    /// ends the turn is read at the agent's next step, and a fast agent can
    /// fit more tool calls before it: refusing every tool from here closes
    /// that gap.
    capped: Arc<std::sync::atomic::AtomicBool>,
}

impl AgentHook for PolicyHook {
    fn name(&self) -> &str {
        "headless_always_denied"
    }

    fn pre_tool_use(&self, context: HookToolContext) -> anyhow::Result<HookPreToolUseResult> {
        let blocked = if self.capped.load(std::sync::atomic::Ordering::SeqCst) {
            Some(
                "Se alcanzó el tope de gasto o de pasos de este agente: no se ejecuta nada más. \
                 Termina con un resumen de lo hecho y de lo que falta."
                    .to_string(),
            )
        } else {
            always_denied_reason(context.name, context.args)
        };
        Ok(HookPreToolUseResult {
            system_reminder: None,
            blocked,
        })
    }
}

#[derive(Clone)]
struct ResolvedProvider {
    provider: Arc<dyn LlmProvider>,
    provider_id: String,
    model: String,
    catalog: HashMap<String, llm::ProviderConfig>,
    /// Native or text tool calling for the main agent. `None` leaves it to
    /// the builder's fallback (server mode, until encargo 42 resolves it from
    /// the server like the TUI does).
    tool_mode: Option<llm::ToolMode>,
    /// The model's real context window, when known. `None` keeps the host's
    /// fallback (server mode, until encargo 42 asks the server for it).
    context_window: Option<usize>,
    /// `direct` or `server`, already resolved: who answered the question, the
    /// launcher or `client.toml`.
    connection: String,
    /// In server mode, where the server's own tools live (web search, GitHub,
    /// mail) and the credential they need — the same pair the TUI passes. A
    /// server-mode agent used to get the relay and nothing else, so it had
    /// fewer tools than the people watching it expected.
    server_tool_base_url: Option<String>,
    server_auth_token: Option<String>,
}

/// The connectors the server owns, for an agent with no screen: read once, when
/// the agent is built, from the list the server publishes. `None` when there is
/// no list to read or when it is empty — an agent without connectors is exactly
/// what every agent was before this.
async fn server_connectors_for(
    base_url: &str,
    token: Option<&str>,
) -> Option<Arc<dyn blazer_core::agent::McpToolExecutor>> {
    let catalog = Arc::new(crate::server_mcp::ServerMcpCatalog::new(
        base_url,
        token.map(str::to_string),
    ));
    match catalog.refresh().await {
        Ok(published) if published > 0 => Some(catalog),
        Ok(_) => None,
        Err(error) => {
            tracing::debug!(%error, "the server's connectors were not read for this agent");
            None
        }
    }
}

/// The context window for a direct connection, decided like the TUI does: the
/// user's `[connection.model_context_sizes]` first, then the catalogue
/// (the provider's own table, then the lab that publishes the model). One
/// chain, through `blazer_common::models_dev::catalog_context_window`.
fn host_context_window(
    connection: Option<&ConnectionToml>,
    provider_id: &str,
    model: &str,
    catalog: &[llm::DirectProviderCatalogEntry],
) -> Option<usize> {
    let indexed = blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(
        catalog.to_vec(),
    ));
    let declared = connection
        .map(|c| c.model_context_sizes.clone())
        .unwrap_or_default();
    blazer_common::models_dev::resolve_context_window(
        provider_id,
        "",
        model,
        blazer_common::models_dev::DeclaredContextWindow {
            per_model: &declared,
            provider_window: None,
            provider_window_is_ceiling: false,
        },
        &indexed,
    )
}

/// The tool-calling mode for a direct connection, decided by the same rule
/// the TUI applies (`blazer_common::llm::direct_connection_tool_mode`).
fn host_tool_mode(
    connection: Option<&ConnectionToml>,
    provider_id: Option<&str>,
    model: &str,
    catalog: &[llm::DirectProviderCatalogEntry],
) -> llm::ToolMode {
    let forced = connection
        .and_then(|c| c.tool_mode.as_deref())
        .and_then(llm::parse_tool_mode_setting);
    let api_format = connection
        .and_then(|c| c.api_format.as_deref())
        .unwrap_or("openai");
    llm::direct_connection_tool_mode(forced, provider_id, api_format, model, catalog)
}

fn resolved_provider(spec: &LaunchSpec) -> Result<ResolvedProvider> {
    let profile = match spec.profile.as_deref() {
        Some(name) => Some(
            profile_settings(&spec.cwd, name).ok_or_else(|| unknown_profile(name, &spec.cwd))?,
        ),
        None => None,
    };
    let spec = &LaunchSpec {
        worktree: None,
        model: spec
            .model
            .clone()
            .or_else(|| profile.as_ref().and_then(|profile| profile.model.clone())),
        provider: spec
            .provider
            .clone()
            .or_else(|| profile.as_ref().and_then(|profile| profile.provider.clone())),
        ..spec.clone()
    };
    let connection = read_connection(&spec.cwd);
    let server_url = connection
        .as_ref()
        .and_then(|c| c.server_url.as_deref())
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string);
    // The launcher's choice wins over the file: one person's TUI can be on
    // the server while an agent runs against a provider directly.
    let mode = spec
        .connection
        .clone()
        .or_else(|| connection.as_ref().and_then(|c| c.mode.clone()))
        .unwrap_or_else(|| "direct".into());
    let model = spec
        .model
        .clone()
        .or_else(|| connection.as_ref().and_then(|c| c.model_name.clone()))
        .or_else(|| connection.as_ref().and_then(|c| c.model.clone()))
        .unwrap_or_default();
    // How hard it thinks, decided once for both routes: the launcher's level,
    // then the profile's, then the connection's (`effective_effort`).
    let effort = effective_effort(&spec, profile.as_ref(), connection.as_ref());

    if mode == "server" {
        // No fallback address: `http://localhost:8080` is this machine, and
        // silently running there is not what "use the server" asked for.
        let server_url = server_url.ok_or_else(|| {
            anyhow!(
                "{}",
                tx!(
                    "the \"server\" connection needs `server_url` in [connection] of client.toml: \
                     nobody has said which server to connect to",
                    "la conexión «server» necesita `server_url` en [connection] de client.toml: \
                     nadie ha dicho a qué servidor conectarse"
                )
            )
        })?;
        // The relay sits behind the accounts layer, so the credential is the
        // token `/login` minted (auth store, `blazer-server` slot), never
        // `[connection] api_key`: that is a provider key, and sending it is a
        // 401 on the first request.
        let token = server_agent::token(connection.as_ref().and_then(|c| c.auth_namespace.as_deref()))
            .ok_or_else(no_server_session)?;
        let client = server_agent::http_client(Some(&token));
        let state = server_agent::fetch_state(
            &client,
            &server_url,
            Some(server_agent::STATE_TIMEOUT),
        )
        .map_err(|error| server_state_error(&error, &server_url))?;
        // `blazer run --provider X --model Y` sends both; with neither, the
        // server's own active pair is the one to run on.
        let (provider_id, model) =
            server_agent::pair(&state, spec.provider.as_deref(), Some(model.as_str()))
                .map_err(server_pair_error)?;
        let mut tool_modes: HashMap<(String, String), llm::ToolMode> = HashMap::new();
        let mut lookup = |provider_id: &str, model: &str| {
            let key = (provider_id.to_string(), model.to_string());
            if let Some(mode) = tool_modes.get(&key) {
                return Some(*mode);
            }
            let mode = server_agent::fetch_model_tool_mode(
                &client, &server_url, provider_id, model,
            )
            .ok()?;
            tool_modes.insert(key, mode);
            Some(mode)
        };
        let tool_mode = server_agent::session_tool_mode(
            Some(&state),
            Some(&provider_id),
            &model,
            &mut lookup,
        );
        let mut config =
            server_agent::relay_client(&server_url, Some(&token), Some(&provider_id), &model)
                .map_err(|error| anyhow!("{error}"))?;
        // The relay reads `reasoning_effort` off the body and hands it upstream:
        // this side has no endpoint to translate against, so it must not decide
        // what the level means (21-11, and the TUI's own turns ride this way).
        config.reasoning_effort = effort.clone();
        let catalog = server_agent::child_catalog(&state, &server_url, Some(&token), &mut lookup);
        let context_window = server_agent::provider(&state, &provider_id)
            .and_then(|provider| server_agent::context_window(provider, &model));
        return Ok(ResolvedProvider {
            provider: llm::create_provider(config),
            provider_id,
            model,
            catalog,
            tool_mode: Some(tool_mode),
            context_window,
            connection: "server".into(),
            // The server's own tools travel to this process the same way they
            // do for the TUI: same base, same bearer.
            server_tool_base_url: Some(server_agent::http_base(&server_url)),
            server_auth_token: Some(token),
        });
    }

    let catalog_entries = llm::load_direct_provider_catalog_shared(Some(&spec.cwd));
    let provider_id = spec
        .provider
        .clone()
        .or_else(|| connection.as_ref().and_then(|c| c.provider.clone()))
        .unwrap_or_else(|| "custom".into());
    let normalized = blazer_common::models_dev::normalize_provider_id(&provider_id);

    // A model name may be unique in the catalogue; when no provider was named,
    // let it pick the one that owns the model instead of silently running the
    // active provider's default model.
    let entry = if let Some(id) = spec.provider.as_deref() {
        catalog_entries
            .iter()
            .find(|entry| blazer_common::models_dev::normalize_provider_id(&entry.id) == 
                blazer_common::models_dev::normalize_provider_id(id))
    } else if let Some(wanted) = spec.model.as_deref() {
        catalog_entries.iter().find(|entry| {
            entry
                .models
                .iter()
                .any(|model| model.eq_ignore_ascii_case(wanted))
        })
    } else {
        catalog_entries
            .iter()
            .find(|entry| blazer_common::models_dev::normalize_provider_id(&entry.id) == normalized)
    };

    let Some(entry) = entry else {
        // Flexible custom endpoint: the old `provider = "custom"` in client.toml.
        let base_url = connection
            .as_ref()
            .and_then(|c| c.base_url.clone())
            .ok_or_else(|| anyhow!(
                "{}",
                tx!(
                    "cannot find the provider \"{provider_id}\" or a base_url in client.toml",
                    "no encuentro el proveedor «{provider_id}» ni una base_url en client.toml"
                )
            ))?;
        let model = if model.trim().is_empty() {
            return Err(anyhow!(
                "{}",
                tx!(
                    "the provider \"{provider_id}\" declares no model: pass --model",
                    "el proveedor «{provider_id}» no declara modelo: pasa --model"
                )
            ));
        } else {
            model
        };
        let kind = connection
            .as_ref()
            .and_then(|c| c.api_format.as_deref())
            .map(ProviderKind::from_str)
            .unwrap_or(ProviderKind::OpenAiCompat);
        let config = ProviderConfig {
            provider: kind,
            base_url,
            api_key: connection.as_ref().and_then(|c| c.api_key.clone()),
            model_name: Some(model.clone()),
            reasoning_effort: effort.clone(),
            ..ProviderConfig::default()
        };
        let mut catalog = HashMap::new();
        catalog.insert(provider_id.clone(), config.clone());
        let tool_mode = host_tool_mode(
            connection.as_ref(),
            Some(&provider_id),
            &model,
            &catalog_entries,
        );
        let context_window =
            host_context_window(connection.as_ref(), &provider_id, &model, &catalog_entries);
        return Ok(ResolvedProvider {
            provider: crate::tui::app_slots::direct_provider(config),
            provider_id,
            model,
            catalog,
            tool_mode: Some(tool_mode),
            context_window,
            connection: "direct".into(),
            server_tool_base_url: None,
            server_auth_token: None,
        });
    };

    // A provider the person switched off is not a provider this host may use,
    // and a session that still names it has to hear WHY instead of dying on the
    // service's 401/403 (lote 163). Said here, before anything is built: the
    // sentence is the same one every surface shows, in both languages.
    if !entry.is_enabled() {
        return Err(anyhow!(
            "{}",
            blazer_common::llm::disabled_provider_message(&entry.id)
        ));
    }

    // A variant (`qwen4-35b-a3b+lora`) is one of the provider's models: the
    // block that declares it is what makes `--model` able to name it.
    let offered = blazer_common::variants::models_with_variants(&entry.models, &entry.model_variants);
    let model = if !model.trim().is_empty()
        && (spec.model.is_some()
            || offered
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(&model)))
    {
        model
    } else {
        entry
            .default_model
            .clone()
            .or_else(|| entry.models.first().cloned())
            .unwrap_or_else(|| model.clone())
    };
    if model.trim().is_empty() {
        return Err(anyhow!(
            "{}",
            tx!(
                "the provider \"{}\" declares no model",
                "el proveedor «{}» no declara modelo",
                entry.id
            )
        ));
    }

    let namespace = connection
        .as_ref()
        .and_then(|c| c.auth_namespace.clone())
        .unwrap_or_else(|| "tui".into());
    let namespaces = blazer_common::auth_lookup_namespaces(Some(namespace.as_str()));
    let key = blazer_common::resolve_provider_api_key(&namespaces, &entry.id)
        .or_else(|| entry.api_key.clone())
        .or_else(|| {
            entry
                .api_key_env
                .as_deref()
                .and_then(|name| std::env::var(name).ok())
        });

    // Build the config once per configured provider so a profile or a resume
    // can switch provider without re-reading the catalogue.
    let mut catalog = HashMap::new();
    for candidate in catalog_entries.iter() {
        // What a child may be put on (lote 163): a provider that is switched
        // off is not one of the choices, exactly as in the TUI's own listing.
        if !candidate.is_enabled() {
            continue;
        }
        let candidate_key = blazer_common::resolve_provider_api_key(&namespaces, &candidate.id)
            .or_else(|| candidate.api_key.clone())
            .or_else(|| {
                candidate
                    .api_key_env
                    .as_deref()
                    .and_then(|name| std::env::var(name).ok())
            });
        catalog.insert(
            candidate.id.clone(),
            llm::provider_config_for_entry(candidate, None, candidate_key),
        );
    }
    let mut config = llm::provider_config_for_entry(entry, Some(&model), key);
    // The model's own catalogue default stays when nobody asked for a level.
    if let Some(effort) = effort.clone() {
        config.reasoning_effort = Some(effort);
    }
    catalog.insert(entry.id.clone(), config.clone());
    let tool_mode = host_tool_mode(
        connection.as_ref(),
        Some(&entry.id),
        &model,
        &catalog_entries,
    );
    let context_window =
        host_context_window(connection.as_ref(), &entry.id, &model, &catalog_entries);
    Ok(ResolvedProvider {
        provider: crate::tui::app_slots::direct_provider(config),
        provider_id: entry.id.clone(),
        model,
        catalog,
        tool_mode: Some(tool_mode),
        context_window,
        connection: "direct".into(),
        server_tool_base_url: None,
        server_auth_token: None,
    })
}

#[derive(Clone, Debug, Default, Deserialize)]
struct ClientToml {
    connection: Option<ConnectionToml>,
    /// Only the one switch: the rest of `[ui]` is the TUI's business.
    ui: Option<UiToml>,
    /// `[agent_limits] local = 1, mistral = 2`: how many agents of one
    /// provider may run at once. Absent means what the environment says, and
    /// with neither, no ceiling.
    #[serde(default)]
    agent_limits: Option<BTreeMap<String, usize>>,
    /// `[peers] remote`: what this host does with a message from a session on
    /// another machine. Only the one key; the TUI keeps the same table.
    #[serde(default)]
    peers: Option<PeersToml>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct PeersToml {
    remote: Option<String>,
    local: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct UiToml {
    #[serde(default)]
    claude_code_skills_enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct ConnectionToml {
    mode: Option<String>,
    provider: Option<String>,
    auth_namespace: Option<String>,
    server_url: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    model_name: Option<String>,
    api_key: Option<String>,
    api_format: Option<String>,
    reasoning_effort: Option<String>,
    tool_mode: Option<String>,
    #[serde(default)]
    model_context_sizes: std::collections::BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct ProfileSettings {
    base: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    system_prompt: Option<String>,
    max_iterations: Option<usize>,
    description: Option<String>,
    reasoning_effort: Option<String>,
}

/// One `[agents.*]`, as the error for a missing profile and `agent_models`
/// show it.
#[derive(Clone, Debug)]
struct ProfileInfo {
    name: String,
    provider: Option<String>,
    model: Option<String>,
    base: Option<String>,
}

/// The files a profile can live in, in the order they are read.
fn profile_files(cwd: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for candidate in ["blazer-config.toml", "blazer-server.toml"] {
        let path = cwd.join(candidate);
        if path.exists() {
            paths.push(path);
        }
    }
    let global = blazer_core::blazer_dir().join("config.toml");
    if global.exists() {
        paths.push(global);
    }
    paths
}

/// Every `[agents.*]` those files declare, in file order, the first
/// declaration of a name winning — the order and the files `profile_settings`
/// looks in, so the list never names a profile the lookup would not find.
fn profile_entries(cwd: &Path) -> Vec<(String, ProfileSettings)> {
    let mut entries: Vec<(String, ProfileSettings)> = Vec::new();
    for path in profile_files(cwd) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = toml::from_str::<toml::Value>(&text) else {
            continue;
        };
        let Some(agents) = value.get("agents").and_then(|agents| agents.as_table()) else {
            continue;
        };
        for (name, profile) in agents {
            if entries.iter().any(|(seen, _)| seen == name) {
                continue;
            }
            let Some(profile) = profile.as_table() else {
                continue;
            };
            let get = |key: &str| {
                profile
                    .get(key)
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
            };
            entries.push((
                name.clone(),
                ProfileSettings {
                    base: get("base"),
                    provider: get("provider"),
                    model: get("model"),
                    system_prompt: get("system_prompt"),
                    max_iterations: profile
                        .get("max_iterations")
                        .and_then(|value| value.as_integer())
                        .and_then(|value| usize::try_from(value).ok()),
                    description: get("description"),
                    reasoning_effort: get("reasoning_effort"),
                },
            ));
        }
    }
    entries
}

fn profile_settings(cwd: &Path, name: &str) -> Option<ProfileSettings> {
    profile_entries(cwd)
        .into_iter()
        .find(|(candidate, _)| candidate == name)
        .map(|(_, settings)| settings)
}

fn list_profiles(cwd: &Path) -> Vec<ProfileInfo> {
    profile_entries(cwd)
        .into_iter()
        .map(|(name, settings)| ProfileInfo {
            name,
            provider: settings.provider,
            model: settings.model,
            base: settings.base,
        })
        .collect()
}

/// The `[agents.*]` profiles a launcher may name, read the way `agent_models`
/// reads them: the project's own configs first, then the person's global one,
/// the first declaration of a name winning. No key lives in a profile, and
/// nothing from the connection is copied in, so this answer is safe to print.
pub fn profile_summaries(cwd: Option<&Path>) -> Vec<ProfileSummary> {
    // The person's real home as the anchor, not `blazer_dir()`: it is the
    // folder a project's own configs are looked for from when the caller names
    // none (`~/proyectos/blazer-client.toml`), and the global file that follows
    // `blazer_dir()` is added on top by `profile_files`.
    let root = cwd
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir);
    profile_entries(&root)
        .into_iter()
        .map(|(name, settings)| ProfileSummary {
            name,
            provider: settings.provider,
            model: settings.model,
            description: settings.description,
            reasoning_effort: settings.reasoning_effort,
        })
        .collect()
}

/// A profile nobody declared used to be skipped in silence, and the agent ran
/// on the active connection's model: work done on a model no one asked for.
/// Say the name back, list the ones that exist, and point at the way round.
fn unknown_profile(name: &str, cwd: &Path) -> anyhow::Error {
    let names: Vec<String> = list_profiles(cwd)
        .into_iter()
        .map(|profile| profile.name)
        .collect();
    let listing = if names.is_empty() {
        pick("none", "ninguno").to_string()
    } else {
        names.join(", ")
    };
    anyhow!(
        "{}",
        tx!(
            "there is no profile \"{name}\". Profiles: {listing}. Or pass provider + model; agent_models \
             lists them",
            "no existe el perfil «{name}». Perfiles: {listing}. O pasa provider + model; agent_models \
             los lista"
        )
    )
}

fn read_connection(cwd: &Path) -> Option<ConnectionToml> {
    let path = find_client_config_path(cwd)?;
    let text = std::fs::read_to_string(path).ok()?;
    toml::from_str::<ClientToml>(&text)
        .ok()
        .and_then(|config| config.connection)
}

/// `[ui].claude_code_skills_enabled` from the same config, absent meaning on.
/// The TUI reads this field to decide whether `~/.claude/CLAUDE.md` rides in
/// the prompt; a host agent that ignored it would put Claude's user memory in
/// front of the model after the person turned it off.
fn claude_memory_enabled(cwd: &Path) -> bool {
    find_client_config_path(cwd)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| toml::from_str::<ClientToml>(&text).ok())
        .and_then(|config| config.ui)
        .and_then(|ui| ui.claude_code_skills_enabled)
        .unwrap_or(true)
}

fn find_client_config_path(cwd: &Path) -> Option<PathBuf> {
    if let Some(path) = find_up(cwd, "blazer-client.toml") {
        return Some(path);
    }
    Some(blazer_core::blazer_dir().join("client.toml"))
}

fn find_up(cwd: &Path, name: &str) -> Option<PathBuf> {
    let mut dir = cwd;
    loop {
        let candidate = dir.join(name);
        if candidate.exists() {
            return Some(candidate);
        }
        dir = dir.parent()?;
    }
}

/// `[agent]` defaults and `[agents.*]` profiles, from the file the TUI reads
/// for this connection mode, walked from the agent's own folder. Without them
/// a coordinator cannot name a profile, and a profile is the only way to put a
/// child on a provider other than the parent's.
fn user_generation_for(cwd: &Path, mode: &str) -> blazer_core::UserAgentGenerationConfig {
    let file = if mode == "server" {
        "blazer-server.toml"
    } else {
        "blazer-client.toml"
    };
    find_up(cwd, file)
        .or_else(|| {
            let global = blazer_core::blazer_dir().join("config.toml");
            global.exists().then_some(global)
        })
        .as_deref()
        .map(crate::tui::App::generation_config_from_toml)
        .unwrap_or_default()
}

/// How many models one provider lists when nobody asked about it by name.
/// This answer is read by a model choosing what to run: forty are enough to
/// choose from and `more` says how many were left out.
const MODELS_PER_PROVIDER: usize = 40;

/// The reasoning-effort levels one model admits, where somebody actually knows
/// them: what the server announced for it, then models.dev's per-model ladder
/// (the catalogue entry the report already holds — [`llm::effort_ladder_of`],
/// the same rule `/effort` reads), then the hand-written table for the families
/// it names.
///
/// `None` when nobody knows. `valid_efforts_for_provider` answers
/// «OpenAI-compatible» for everything it does not recognise, and that generic
/// row is a guess: repeating it here would have a caller send a level the model
/// may reject, in the provider's own 400, hours from the guess.
fn efforts_for_model(
    announced: Option<&[String]>,
    entry: Option<&blazer_common::llm::DirectProviderCatalogEntry>,
    provider_id: &str,
    model: &str,
) -> Option<Vec<String>> {
    // The server describes the models it alone carries; when it says nothing
    // (an older build), the catalogue on this side keeps deciding.
    if let Some(values) = announced.filter(|values| !values.is_empty()) {
        return Some(values.to_vec());
    }
    if let Some(values) = entry.and_then(|entry| llm::effort_ladder_of(entry, model)) {
        return Some(values);
    }
    let (valid, family) = llm::valid_efforts_for_provider(provider_id, model);
    if valid.is_empty() || family == "OpenAI-compatible" {
        return None;
    }
    Some(valid.iter().map(|value| value.to_string()).collect())
}

/// The `efforts` object of one provider: the levels of each of the models this
/// answer lists, keyed by model id, and only for the ones somebody describes.
/// `None` when that is none of them — the caller reads «nobody said», which is
/// not the same as «no levels».
fn efforts_field<'a>(
    provider_id: &str,
    models: impl Iterator<Item = &'a str>,
    announced: Option<&std::collections::BTreeMap<String, Vec<String>>>,
    entry: Option<&blazer_common::llm::DirectProviderCatalogEntry>,
) -> Option<Value> {
    let mut levels = serde_json::Map::new();
    for model in models {
        let announced = announced
            .and_then(|values| values.get(model))
            .map(Vec::as_slice);
        if let Some(values) = efforts_for_model(announced, entry, provider_id, model) {
            levels.insert(model.to_string(), json!(values));
        }
    }
    (!levels.is_empty()).then_some(Value::Object(levels))
}

/// What this machine can run: the active connection, the `[agents.*]`
/// profiles, the configured direct providers with their models, and — when a
/// server is configured — what that server has.
///
/// `cwd` is the folder whose project files are read (the home folder when
/// absent); `provider` asks for one provider's whole model list instead of the
/// first [`MODELS_PER_PROVIDER`] of each. This is what `agent_models` answers
/// and what the Deck will read, so it carries no key and no token: only the
/// names of things.
pub fn models_report(cwd: Option<&Path>, provider: Option<&str>) -> Value {
    // Same anchor as `profile_summaries`: the person's home, because that is
    // the folder whose project files answer when the caller names none.
    let root = cwd
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir);
    let connection = read_connection(&root);
    let mode = connection
        .as_ref()
        .and_then(|c| c.mode.as_deref())
        .map(|mode| mode.trim().to_lowercase())
        .filter(|mode| !mode.is_empty())
        .unwrap_or_else(|| "direct".into());
    let server_url = connection
        .as_ref()
        .and_then(|c| c.server_url.as_deref())
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string);
    let mut active_provider = connection.as_ref().and_then(|c| c.provider.clone());
    let mut active_model = connection
        .as_ref()
        .and_then(|c| c.model_name.clone().or_else(|| c.model.clone()));

    let profiles: Vec<Value> = list_profiles(&root)
        .into_iter()
        .map(|profile| {
            json!({
                "name": profile.name,
                "provider": profile.provider,
                "model": profile.model,
                "base": profile.base,
            })
        })
        .collect();

    // The whole catalogue, shared and cached: the server's providers are not
    // necessarily configured here, and their models' ladders are still a fact
    // this side knows. Cloning it per call would be megabytes.
    let catalog = blazer_common::llm::load_direct_provider_catalog_shared(Some(&root));
    let wanted = provider
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(blazer_common::models_dev::normalize_provider_id);
    // Configured means a providers file declares it, a key is in the
    // environment, or — what `/key` writes — a key is in the auth store under
    // the namespaces the host itself looks in. Without the last one the
    // provider the TUI runs on was missing from the list (17-11).
    let namespaces = blazer_common::auth_lookup_namespaces(Some(
        connection
            .as_ref()
            .and_then(|c| c.auth_namespace.as_deref())
            .unwrap_or("tui"),
    ));
    // The same rule the agents form and `/models` use.
    let direct: Vec<Value> = blazer_common::llm::load_keyed_provider_catalog(Some(&root), &namespaces)
        .iter()
        .filter(|entry| match wanted {
            Some(wanted) => blazer_common::models_dev::normalize_provider_id(&entry.id) == wanted,
            None => true,
        })
        .map(|entry| {
            let limit = match wanted {
                // Named by the caller: the whole list, that is what it asked.
                Some(_) => entry.models.len(),
                None => MODELS_PER_PROVIDER,
            };
            let models: Vec<&String> = entry.models.iter().take(limit).collect();
            let mut block = json!({
                "id": entry.id,
                "label": entry.label.clone().unwrap_or_else(|| entry.id.clone()),
                "default_model": entry
                    .default_model
                    .clone()
                    .or_else(|| entry.models.first().cloned()),
                "models": models,
                "more": entry.models.len().saturating_sub(models.len()),
            });
            // How hard each of those models can think, where anyone knows.
            if let Some(efforts) = efforts_field(
                &entry.id,
                models.iter().map(|model| model.as_str()),
                None,
                Some(entry),
            ) {
                block["efforts"] = efforts;
            }
            block
        })
        .collect();

    // The server is a question of its own: it may be down, it may have no
    // session, and neither is a reason to answer nothing at all.
    let mut server = None;
    let mut server_state = None;
    if let Some(url) = server_url.as_deref() {
        let base = server_agent::http_base(url);
        let block = match server_agent::token(
            connection
                .as_ref()
                .and_then(|c| c.auth_namespace.as_deref()),
        ) {
            None => json!({"url": base, "error": format!("{:#}", no_server_session())}),
            Some(token) => {
                let client = server_agent::http_client(Some(&token));
                match server_agent::fetch_state(&client, url, Some(server_agent::STATE_TIMEOUT)) {
                    Ok(state) => {
                        // The server sends every provider models.dev knows
                        // (~350 on the deploy machine). Only the ones it can run are worth
                        // choosing from: configured, or its active one — the
                        // rule the TUI's own picker uses.
                        let providers: Vec<Value> = state
                            .providers
                            .iter()
                            .filter(|provider| {
                                provider.chat_selectable
                                    && (provider.configured
                                        || provider.id == state.active_provider_id)
                            })
                            .filter(|provider| match wanted {
                                Some(wanted) => {
                                    blazer_common::models_dev::normalize_provider_id(&provider.id)
                                        == wanted
                                }
                                None => true,
                            })
                            .map(|provider| {
                                let limit = if wanted.is_some() {
                                    provider.models.len()
                                } else {
                                    MODELS_PER_PROVIDER
                                };
                                let models: Vec<&String> =
                                    provider.models.iter().take(limit).collect();
                                let mut block = json!({
                                    "id": provider.id,
                                    "active_model": server_agent::model_for(provider),
                                    "models": models,
                                    "more": provider.models.len().saturating_sub(models.len()),
                                });
                                // The server's own answer first: it is the one
                                // that knows the models only it carries.
                                let entry = catalog.iter().find(|entry| {
                                    blazer_common::models_dev::normalize_provider_id(&entry.id)
                                        == blazer_common::models_dev::normalize_provider_id(
                                            &provider.id,
                                        )
                                });
                                if let Some(efforts) = efforts_field(
                                    &provider.id,
                                    models.iter().map(|model| model.as_str()),
                                    Some(&provider.model_effort_values),
                                    entry,
                                ) {
                                    block["efforts"] = efforts;
                                }
                                block
                            })
                            .collect();
                        let block = json!({"url": base, "providers": providers});
                        server_state = Some(state);
                        block
                    }
                    Err(error) => json!({
                        "url": base,
                        "error": format!("{:#}", server_state_error(&error, url)),
                    }),
                }
            }
        };
        server = Some(block);
    }
    // In server mode the server is the one that decides which pair it runs on;
    // the file only knows where the server is. In direct mode a reachable
    // server changes nothing: it used to turn the answer into «server».
    if let Some(state) = server_state.as_ref().filter(|_| mode == "server") {
        if !state.active_provider_id.trim().is_empty() {
            active_provider = Some(state.active_provider_id.clone());
        }
        if state.active_model.is_some() {
            active_model = state.active_model.clone();
        }
    }

    let mut report = json!({
        "active": {
            "connection": mode,
            "provider": active_provider,
            "model": active_model,
        },
        "profiles": profiles,
        "direct": direct,
    });
    if let Some(server) = server {
        report["server"] = server;
    }
    report
}

// =============================================================================
// Host state
// =============================================================================

#[derive(Clone, Debug)]
enum ReplyDecision {
    Allow,
    Deny { reason: Option<String> },
    Answer(String),
}

struct PendingRequest {
    info: PendingInfo,
    reply: Option<oneshot::Sender<ReplyDecision>>,
}

#[derive(Clone, Debug)]
pub(crate) enum HostEvent {
    Stop(StopEvent),
    Trace(TraceRecord),
    /// An agent's status, step or pending request changed (`watch` with
    /// `states`).
    State(AgentSummary),
}

struct AgentSlot {
    spec: LaunchSpec,
    /// Resolved at start; `None` for a recovered agent until it is resumed,
    /// so listing a crashed agent never depends on the provider being
    /// reachable right now.
    resolved: Option<ResolvedProvider>,
    summary: AgentSummary,
    cancel: CancellationToken,
    host_tx: Option<mpsc::UnboundedSender<HostMessage>>,
    /// Where a message from whoever launched this agent waits for the model,
    /// for the turn in flight. The agent drains it at a tool boundary and
    /// reports each delivery by id, which is what tells the two of us whether
    /// the turn read it: what is still here when the turn ends starts a new
    /// one, so a message that lands on the closing of a turn is not lost.
    inbox: Option<Arc<blazer_core::injection_box::InjectionBox>>,
    pending: Option<PendingRequest>,
    stops: VecDeque<StopEvent>,
    trace: Vec<TraceRecord>,
    /// Whether `trace` is only the tail a **previous** host wrote down.
    ///
    /// A record keeps [`PERSISTED_TRACE_LINES`] of the run, and a live trace
    /// keeps [`TRACE_LIMIT`]: either way what is in memory is a tail. The
    /// session store keeps the whole conversation, so an agent this process
    /// did not run is read from there (`show`) instead of from the tail.
    trace_from_record: bool,
    tool_args: HashMap<String, Value>,
    write_paths: Vec<String>,
    touched_paths: Vec<String>,
    permissions: Vec<PermissionNote>,
    questions: Vec<QuestionNote>,
    /// The text of the model call in progress; `ResponseComplete` takes it.
    response: String,
    /// The text of the last message of the turn: what the report carries.
    final_response: String,
    error: Option<String>,
    forced_stop: Option<StopKind>,
    steps: usize,
    /// What the calls of the turn in progress have added to the summary so
    /// far (`LlmCallUsage`). The turn's own total replaces it when the turn
    /// ends, so nothing is counted twice.
    live_usage: LiveUsage,
    /// Model calls made after a cap was reached in this turn. Zero means the
    /// cap was crossed on the turn's last call: if that call ended the turn
    /// on its own, the work was done and the stop is `finished`.
    calls_after_cap: usize,
    /// How the last model call of the turn ended (`stop`, `tool_calls`…).
    last_finish_reason: Option<String>,
    /// Shared with this agent's `PolicyHook`: once set, no tool runs.
    capped: Arc<std::sync::atomic::AtomicBool>,
    finished_turn: bool,
    /// A crash stop has not reached a `watch`/`wait` yet. Persisted so the
    /// stop survives the host process too.
    crash_pending: bool,
    /// How many messages the caller has posted to this agent, so each one
    /// carries an id of its own to the delivery the agent reports back.
    messages_sent: u64,
    /// Sessions already named in this agent's shared-worktree note (encargo
    /// 272), so the note repeats only when a different session appears, not
    /// on every turn.
    shared_folder_noted: HashSet<String>,
}

#[derive(Clone, Copy, Debug, Default)]
struct LiveUsage {
    input: u64,
    output: u64,
    cost: f64,
}

/// One agent as the host remembers it across restarts. The transcript stays
/// in the session store; this is only scheduling state.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedAgent {
    version: u32,
    name: String,
    session_id: String,
    cwd: String,
    model: Option<String>,
    provider: Option<String>,
    mode: String,
    profile: Option<String>,
    /// The connection this agent resolved when it started, so a resumed agent
    /// keeps going where it was and `list` still says so. Absent in a record
    /// written before the field existed: that one follows `client.toml`.
    #[serde(default)]
    connection: Option<String>,
    /// The level it was launched with, kept for the same reason: resuming
    /// re-resolves the provider, and an agent that thought at `xhigh` must not
    /// come back at the connection's default. Absent means nobody said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    origin: String,
    started_at: String,
    updated_at: String,
    status: String,
    max_cost: Option<f64>,
    max_steps: Option<usize>,
    #[serde(default)]
    wait_replies: bool,
    /// Persisted so a recovered agent keeps its own answer about signing
    /// commits; a record from before this field signs like the default.
    #[serde(default = "coauthor_default")]
    coauthor: bool,
    /// The tools it was started with open (`script`), so a recovered agent
    /// keeps them; a record from before this field opens none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tools: Vec<String>,
    #[serde(default)]
    last_prompt: String,
    #[serde(default)]
    crash_pending: bool,
    /// Stops not yet handed to a `watch`/`wait`. Persisted so a host that
    /// closes between the stop and the next client does not lose it.
    #[serde(default)]
    pending_stops: Vec<StopEvent>,
    /// The last thing the agent reported and what it spent. The transcript in
    /// the session store says what was said, not what it cost, so without this
    /// a restart left `list` with a report of `null` and every counter at 0.
    #[serde(default)]
    report: Option<RunReport>,
    #[serde(default)]
    cost_usd: Option<f64>,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    context_tokens: u64,
    /// The window this agent works in, for the ring that shows how full its
    /// context is. `None` when nobody could resolve it.
    #[serde(default)]
    context_window: Option<u64>,
    /// The tail of the agent's own trace, so `show` still has its lines after
    /// a restart. Bounded: this file is rewritten on every change.
    #[serde(default)]
    trace: Vec<TraceRecord>,
    /// The worktree the agent was given, when it asked for one (encargo 272),
    /// so a restart keeps showing it in `list`. Absent in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<AgentWorktree>,
}

fn records_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("agents")
}

fn persist_record(state_dir: &Path, slot: &AgentSlot) -> Result<()> {
    let dir = records_dir(state_dir);
    std::fs::create_dir_all(&dir)?;
    let record = PersistedAgent {
        version: 1,
        name: slot.summary.name.clone(),
        session_id: slot.summary.session_id.clone(),
        cwd: slot.summary.cwd.clone(),
        model: slot.summary.model.clone(),
        provider: slot.summary.provider.clone(),
        mode: slot.summary.mode.clone(),
        profile: slot.spec.profile.clone(),
        connection: slot.summary.connection.clone(),
        effort: slot.spec.effort.clone(),
        origin: slot.summary.origin.clone(),
        started_at: slot.summary.started_at.clone(),
        updated_at: slot.summary.updated_at.clone(),
        status: slot.summary.status.clone(),
        max_cost: slot.spec.max_cost,
        max_steps: slot.spec.max_steps,
        wait_replies: slot.spec.wait_replies,
        coauthor: slot.spec.coauthor,
        tools: slot.spec.tools.clone(),
        last_prompt: slot.spec.prompt.clone(),
        crash_pending: slot.crash_pending,
        pending_stops: slot.stops.iter().cloned().collect(),
        report: slot.summary.report.clone(),
        cost_usd: slot.summary.cost_usd,
        input_tokens: slot.summary.input_tokens,
        output_tokens: slot.summary.output_tokens,
        context_tokens: slot.summary.context_tokens,
        context_window: slot.summary.context_window,
        trace: slot.trace[slot.trace.len().saturating_sub(PERSISTED_TRACE_LINES)..].to_vec(),
        worktree: slot.summary.worktree.clone(),
    };
    // Atomic replace: a host killed mid-write must never leave half a record.
    // The session id is a UUID and is the only part of the filename.
    let final_path = dir.join(format!("{}.json", record.session_id));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(
        "{}.json.{}.{nanos}.tmp",
        record.session_id,
        std::process::id()
    ));
    std::fs::write(&tmp, serde_json::to_string_pretty(&record)?)?;
    std::fs::rename(&tmp, final_path)?;
    Ok(())
}

fn read_records(state_dir: &Path) -> Vec<PersistedAgent> {
    let dir = records_dir(state_dir);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|raw| serde_json::from_str::<PersistedAgent>(&raw).ok())
        .collect()
}

impl PersistedAgent {
    fn launch_spec(&self) -> LaunchSpec {
        LaunchSpec {
            worktree: None,
            prompt: self.last_prompt.clone(),
            cwd: PathBuf::from(&self.cwd),
            model: self.model.clone(),
            provider: self.provider.clone(),
            mode: self.mode.clone(),
            profile: self.profile.clone(),
            connection: self.connection.clone(),
            effort: self.effort.clone(),
            name: Some(self.name.clone()),
            max_cost: self.max_cost,
            max_steps: self.max_steps,
            origin: self.origin.clone(),
            wait_replies: self.wait_replies,
            coauthor: self.coauthor,
            tools: self.tools.clone(),
        }
    }
}

pub struct HostState {
    agents: HashMap<String, AgentSlot>,
    /// The sessions publishers own, by the publisher's session id. They are
    /// agents to every client, but this host does not run them: it mirrors
    /// what their surface says and forwards orders down the publisher's
    /// connection.
    published: HashMap<String, PublishedSession>,
    /// The open publisher connections, by the id the host gave each one.
    publishers: HashMap<u64, PublisherHandle>,
    next_publisher: u64,
    /// An order waiting for its publisher's answer, by `cmd_id`, with the
    /// publisher that owes it.
    command_results: HashMap<String, (u64, oneshot::Sender<CommandAnswer>)>,
    next_command: u64,
    next_seq: u64,
    next_name: u64,
    live: usize,
    max_concurrent: usize,
    /// How many agents of ONE provider may run at the same time, by provider
    /// id. Empty by default: no ceiling, exactly as before. A provider that is
    /// under its own ceiling still waits in the queue, never a refusal — a
    /// local llama.cpp has as many slots as it has, and Mistral serves some
    /// models at half a request per second.
    provider_limits: BTreeMap<String, usize>,
    /// Turns running right now, by provider id. Only the providers with a
    /// ceiling get an entry; the rest are not counted at all.
    provider_live: HashMap<String, usize>,
    /// What each local provider said about its own slots, by provider id: the
    /// probe is asked once and the answer is kept, so a daemon that started
    /// twenty agents asked its llama.cpp once.
    slot_answers: BTreeMap<String, LocalSlots>,
    broadcast: broadcast::Sender<HostEvent>,
}

/// One session a publisher says it has, as the host shows it.
struct PublishedSession {
    publisher: u64,
    summary: AgentSummary,
}

/// What the host can write down one open publisher connection.
struct PublisherHandle {
    publisher: String,
    orders: mpsc::UnboundedSender<PublisherCommand>,
}

/// The answer a publisher sent for one order.
type CommandAnswer = (bool, Option<String>, Option<String>);

/// Why the host refused an order.
///
/// `message` is the sentence a person reads; `code` is the word the Deck
/// branches on, so "already answered" refreshes a key instead of showing a
/// red error in a language the plugin would have to guess.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub code: Option<String>,
    pub message: String,
}

impl Refusal {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: Some(code.into()),
            message: message.into(),
        }
    }

    pub fn plain(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }

    fn not_found(name: &str) -> Self {
        Self::new(
            "not_found",
            tx!(
                "there is no agent called \"{name}\"",
                "no hay un agente llamado «{name}»"
            ),
        )
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

impl From<anyhow::Error> for Refusal {
    fn from(error: anyhow::Error) -> Self {
        Self::plain(format!("{error:#}"))
    }
}

impl HostState {
    /// Tell every `watch` that asked for states that this agent changed. A
    /// clone and a broadcast send: no disk and no children, because these
    /// lines go out on every step.
    fn announce(&self, name: &str) {
        if let Some(slot) = self.agents.get(name) {
            let _ = self.broadcast.send(HostEvent::State(slot.summary.clone()));
        }
    }

    fn published_named(&self, name: &str) -> Option<&PublishedSession> {
        self.published
            .values()
            .find(|session| session.summary.name == name)
    }

    fn announce_published(&self, summary: AgentSummary) {
        let _ = self.broadcast.send(HostEvent::State(summary));
    }

    /// Whether any agent or published session already answers to this name.
    fn name_taken(&self, name: &str) -> bool {
        self.agents.contains_key(name) || self.published.values().any(|s| s.summary.name == name)
    }

}

/// One turn's hold on its provider's ceiling.
///
/// Dropped when the turn ends, whichever door it leaves by — which is what
/// hands the slot to the agent waiting behind it. Nothing else may touch
/// `provider_live`: a count with two writers is a count that drifts.
struct ProviderRoomGuard {
    state: Arc<Mutex<HostState>>,
    provider: String,
}

impl Drop for ProviderRoomGuard {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(live) = state.provider_live.get_mut(&self.provider) {
            *live = live.saturating_sub(1);
        }
    }
}

pub struct Host {
    state: Arc<Mutex<HostState>>,
    permits: Arc<Semaphore>,
    sessions_root: Option<PathBuf>,
    /// Where the host persists one small record per agent. `None` in tests
    /// that do not exercise restart; the product always sets it to the
    /// runtime directory.
    state_dir: Option<PathBuf>,
    /// Where durable child results live. The same root the TUI uses by default,
    /// so a parent hosted here and a TUI parent read the same mailbox shape.
    mailbox_root: Option<PathBuf>,
    /// The other sessions of this machine, as this host sees them. An agent of
    /// this host is registered here under its own name, so any session of the
    /// same Blazer can write to it.
    peers: Arc<blazer_core::peer_sessions::PeerSessions>,
    /// Wakes that arrived for an agent of this host that was stopped.
    peer_wakes: Mutex<mpsc::UnboundedReceiver<blazer_core::peer_sessions::PeerMessage>>,
    peer_wake_tx: mpsc::UnboundedSender<blazer_core::peer_sessions::PeerMessage>,
    /// The book this host's agents bill into. `None` — the daemon, always —
    /// leaves them on the process-wide one, as before. A test hands in a book
    /// of its own, so what it reads back holds only the calls it launched and
    /// no other test's agent can land a line there.
    ledger: Option<blazer_common::ledger::Ledger>,
}

/// The blocks a headless session sends about itself, kept out of
/// `run_agent_with_prompt` so a test can read them without running a turn.
struct HostBlocks {
    system_prompt: String,
    memory_prompt: String,
    host_manifest: String,
}

/// The project's memory on the server, for the prompt block and for the tools.
///
/// A folder linked to a project (`/link`) has two memories and they coexist
/// (DA6): this machine's notes and the project's own on the server. The TUI
/// carries both; the host passed `&[]` and `None`, so an agent started from the
/// MCP saw half of what the person sees and could not open a `shared:` note at
/// all.
struct HostSharedMemory {
    base_url: String,
    slug: String,
    entries: Vec<blazer_common::agentsmd::RemoteMemoryEntry>,
}

fn host_blocks(spec: &LaunchSpec, shared: Option<&HostSharedMemory>) -> HostBlocks {
    let memory = crate::memory_dirs::MemoryDirs::for_workspace(&spec.cwd);
    memory.create_all();
    // Memory left out of the base prompt: the block below is where the
    // instructions and the notes index go, exactly as in the TUI. Asking for
    // both would send `AGENTS.md` twice.
    let system_prompt = blazer_common::build_system_prompt_with_options(
        &blazer_common::PromptProfile {
            assistant_name: "Blazer".into(),
            surface: blazer_common::ClientSurface::Tui,
            workload: blazer_common::PromptWorkload::Coding,
            execution_mode: blazer_common::PromptExecutionMode::Direct,
            additional_instructions: Some(format!(
                "You are running with no screen, launched from {}. Nobody is watching a \
                 terminal. When a tool needs a person, say exactly what and why in your final \
                 report. Your working folder is {}.",
                spec.origin,
                spec.cwd.display()
            )),
            // A host agent is the same person's: `[person]` rides here too.
            personalization: crate::tui::config_paths::personalization_in_force(),
        },
        Some(&spec.cwd),
        false,
    );
    HostBlocks {
        system_prompt,
        memory_prompt: memory.prompt(
            &spec.cwd,
            claude_memory_enabled(&spec.cwd),
            shared.map(|shared| shared.entries.as_slice()).unwrap_or(&[]),
        ),
        // Only the memory section: a manifest is also what confines a
        // session's file tools, and a host agent keeps the whole machine, as
        // it always has.
        host_manifest: serde_json::json!({
            "memory": memory.manifest_section(
                &spec.cwd,
                shared.map(|shared| (shared.base_url.as_str(), shared.slug.as_str())),
            ),
        })
        .to_string(),
    }
}

/// The project's memory on the server, for a launch that can reach it.
///
/// DA6, as the TUI has it: a folder linked to a project (`/link`) reads that
/// project's notes from the server as well as this machine's, and a run in
/// server mode is one that can ask. `None` — direct mode, no link, no server —
/// leaves the prompt exactly as it was.
///
/// The titles and the `shared` scope travel together on purpose: the block
/// names a note as `shared:<name>`, which is what `memory_read` takes, so
/// naming it and being able to open it are one decision. A server that does
/// not answer the index leaves the entries empty and the scope in place; the
/// block then says nothing about a memory that is not there, and saving the
/// first note of the project still works.
async fn shared_memory_for(
    spec: &LaunchSpec,
    resolved: &ResolvedProvider,
) -> Option<HostSharedMemory> {
    if resolved.connection != "server" {
        return None;
    }
    // The relay's own address and bearer: the same pair the server's tools
    // travel with.
    let base_url = resolved.server_tool_base_url.clone()?;
    let token = resolved.server_auth_token.clone()?;
    let slug = crate::folder_link::project_for(
        &blazer_core::blazer_workspaces_dir(),
        &spec.cwd,
        None,
    )?;
    let entries = crate::folder_link::fetch_memory_entries(
        &server_agent::http_client(Some(&token)),
        &base_url,
        &token,
        &slug,
    )
    .await;
    Some(HostSharedMemory {
        base_url,
        slug,
        entries,
    })
}

impl Host {
    pub fn new(max_concurrent: usize) -> Self {
        let (broadcast, _) = broadcast::channel(512);
        // What this host does with a peer message from another machine, from
        // the same config the launcher reads. `ask` unless a file says
        // otherwise: the host never opens the door by itself.
        let peers = blazer_core::peer_sessions::PeerSessions::with_remote(
            peers_remote_from_config(std::env::current_dir().ok().as_deref()),
        );
        let (peer_wake_tx, peer_wakes) = mpsc::unbounded_channel();
        Self {
            state: Arc::new(Mutex::new(HostState {
                agents: HashMap::new(),
                published: HashMap::new(),
                publishers: HashMap::new(),
                next_publisher: 1,
                command_results: HashMap::new(),
                next_command: 1,
                next_seq: 1,
                next_name: 1,
                live: 0,
                max_concurrent: max_concurrent.max(1),
                provider_limits: BTreeMap::new(),
                provider_live: HashMap::new(),
                slot_answers: BTreeMap::new(),
                broadcast,
            })),
            permits: Arc::new(Semaphore::new(max_concurrent.max(1))),
            sessions_root: None,
            state_dir: None,
            mailbox_root: Some(blazer_core::session::blazer_dir().join("swarm-runtime")),
            peers,
            peer_wakes: Mutex::new(peer_wakes),
            peer_wake_tx,
            ledger: None,
        }
    }

    /// Tests only: bill this host's agents into a book of their own.
    ///
    /// The book is one per process, so a test that switched the global one on
    /// read whatever every other agent in the run wrote meanwhile (lote 180,
    /// punto 3). Agents started by this host write to this book instead, and
    /// nothing else in the run can.
    #[cfg(test)]
    pub fn with_ledger(mut self, ledger: blazer_common::ledger::Ledger) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// The registry this host's agents answer in: what its door shows to the
    /// windows of this computer.
    pub fn peers(&self) -> Arc<blazer_core::peer_sessions::PeerSessions> {
        Arc::clone(&self.peers)
    }

    /// Start the turns other sessions asked for. A host agent that was stopped
    /// keeps its queue; the wake only gives it a turn to read it.
    pub fn peer_wake_pump(self: &Arc<Self>) {
        let mut wakes = Vec::new();
        {
            let mut rx = self.peer_wakes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            while let Ok(message) = rx.try_recv() {
                wakes.push(message);
            }
        }
        for message in wakes {
            let name = {
                let state = self.lock();
                state
                    .agents
                    .values()
                    .find(|slot| slot.summary.session_id == message.to_id)
                    .map(|slot| slot.summary.name.clone())
            };
            let Some(name) = name else { continue };
            // The message is already in its queue; the turn reads it from
            // there, so it is not passed again as the prompt.
            if let Err(error) = self.resume_with(&name, "") {
                tracing::debug!(target: "blazer::peers", %error, "a peer wake did not start a turn");
            }
        }
    }

    /// Tests only: point durable child results at a tempdir instead of the
    /// user's `~/.blazer/swarm-runtime`.
    #[cfg(test)]
    pub fn with_mailbox_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.mailbox_root = Some(root.into());
        self
    }

    /// Persist agent records in this directory and recover what a previous
    /// host left behind. Called by `agents serve` with the runtime directory.
    pub fn with_state_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.state_dir = Some(dir.into());
        self.recover_records();
        self
    }

    /// Tests only: force the session store root instead of deriving it from
    /// the workspace. The product always uses the workspace's own sessions
    /// directory so the TUI can list these agents like any other.
    #[cfg(test)]
    pub fn with_sessions_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.sessions_root = Some(root.into());
        self
    }

    /// Where this agent's session lives: the same directory its run wrote it
    /// to (`run_agent_with_prompt`), so a read-back finds the file the run
    /// left and not one invented for the occasion.
    fn sessions_dir_for(&self, cwd: &Path) -> PathBuf {
        self.sessions_root
            .clone()
            .unwrap_or_else(|| blazer_core::blazer_sessions_dir_for_project(cwd))
    }

    pub fn max_concurrent(&self) -> usize {
        self.lock().max_concurrent
    }

    /// A ceiling on how many agents of ONE provider run at the same time.
    ///
    /// Off by default — an empty map means "no ceiling", exactly what this
    /// host did before. A provider that is at its ceiling puts the next agent
    /// in the queue (the same queue the global limit uses), never a refusal:
    /// a local llama.cpp has as many slots as it has, and Mistral serves some
    /// models at half a request per second, so waiting is the point.
    pub fn with_provider_limits(self, limits: BTreeMap<String, usize>) -> Self {
        let limits: BTreeMap<String, usize> = limits
            .into_iter()
            .filter(|(provider, limit)| !provider.trim().is_empty() && *limit > 0)
            .map(|(provider, limit)| (provider.trim().to_string(), limit))
            .collect();
        self.lock().provider_limits = limits;
        self
    }

    /// Learn a local provider's ceiling from its own `/props`, unless the
    /// machine already set one by hand: the environment and `[agent_limits]`
    /// in the client config are the boss, never the probe.
    ///
    /// One question per provider per daemon. A llama.cpp that is down must not
    /// cost every start its five seconds, and its answer cannot improve by
    /// asking again while the daemon lives.
    pub async fn learn_local_ceiling(&self, provider: &str, base_url: &str) -> LocalSlots {
        if let Some(limit) = self.lock().provider_limits.get(provider).copied() {
            return LocalSlots::SetByHand(limit);
        }
        if let Some(answer) = self.lock().slot_answers.get(provider).cloned() {
            return answer;
        }
        let answer = probe_local_slots(base_url).await;
        {
            let mut state = self.lock();
            state
                .slot_answers
                .insert(provider.to_string(), answer.clone());
            if let LocalSlots::Slots(slots) = answer {
                // Nobody set a ceiling while the probe was in the air, and
                // nobody sets one behind this line: the start path is the only
                // writer after construction.
                state
                    .provider_limits
                    .entry(provider.to_string())
                    .or_insert(slots);
            }
        }
        // Only the first answer is news: the cache above keeps a llama.cpp
        // that never said its slots from putting a line in host.log on every
        // start.
        if let Some(notice) = answer.notice(provider) {
            eprintln!("{notice}");
        }
        answer
    }

    /// Take one of this provider's slots for the turn.
    ///
    /// `already_counted` says the start path already took it (an agent that was
    /// not queued); either way the guard gives it back when the turn ends, on
    /// every door it can leave by. `Ok(None)` means the provider has no
    /// ceiling. `Err` only when the turn was stopped while it was in the queue:
    /// waiting out a ceiling is a queue, and a queue must still answer a stop.
    async fn take_provider_room(
        &self,
        provider: &str,
        already_counted: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<ProviderRoomGuard>> {
        if !self.lock().provider_limits.contains_key(provider) {
            return Ok(None);
        }
        if already_counted {
            return Ok(Some(ProviderRoomGuard {
                state: Arc::clone(&self.state),
                provider: provider.to_string(),
            }));
        }
        // The queue. A short poll instead of a wake-up channel: the queue is a
        // handful of turns and a missed wake-up would park an agent forever,
        // which is worse than 40 checks a second on a mutex nobody holds.
        loop {
            {
                let mut state = self.lock();
                let limit = state.provider_limits.get(provider).copied().unwrap_or(0);
                let live = state.provider_live.get(provider).copied().unwrap_or(0);
                if live < limit {
                    *state.provider_live.entry(provider.to_string()).or_insert(0) += 1;
                    return Ok(Some(ProviderRoomGuard {
                        state: Arc::clone(&self.state),
                        provider: provider.to_string(),
                    }));
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(25)) => {}
                _ = cancel.cancelled() => {
                    return Err(anyhow!(
                        "{}",
                        tx!("in the provider's queue: stopped", "en cola del proveedor: parado")
                    ))
                }
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HostState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether the map holds any agent at all, finished ones included.
    /// Test-only: the product asks `is_idle` instead.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.lock().agents.is_empty()
    }

    /// No agent is working, queued or waiting for an answer. Finished and
    /// recent agents stay in the map for `list`, so "the map has something in
    /// it" is not the right question for "may the host close?": it would keep
    /// the process alive forever after the first run.
    ///
    /// Written as "no slot is in a non-terminal state" rather than a positive
    /// list of live statuses: a slot is inserted as `running` before any
    /// client can leave, and an unexpected future status must keep the host
    /// up, not close it with an agent mid-flight.
    pub fn is_idle(&self) -> bool {
        !self.lock().agents.values().any(|slot| {
            !matches!(
                slot.summary.status.as_str(),
                "finished" | "stopped" | "crashed" | "error" | "budget" | "context_full"
            )
        })
    }

    /// Read back the records a previous host left behind. A record still
    /// marked `running` (or queued/waiting) belongs to a process that is no
    /// longer here: it becomes `crashed`, and its stop is queued so a later
    /// `watch`, `list` or `agent_wait` still hears about it.
    fn recover_records(&mut self) {
        let Some(state_dir) = self.state_dir.clone() else {
            return;
        };
        let records = read_records(&state_dir);
        if records.is_empty() {
            return;
        }
        let mut announce = Vec::new();
        {
            let mut state = self.lock();
            for record in records {
                let live = status_is_live(&record.status);
                let status = if live {
                    "crashed".to_string()
                } else {
                    record.status.clone()
                };
                let crash_pending = live || record.crash_pending;
                let stops: VecDeque<StopEvent> = record.pending_stops.clone().into();
                let has_crash_stop = stops
                    .iter()
                    .any(|event| matches!(&event.body, StopKind::Crashed { .. }));
                let need_crash_announce = (live || record.crash_pending) && !has_crash_stop;
                if let Some(number) = record
                    .name
                    .strip_prefix("agente-")
                    .and_then(|value| value.parse::<u64>().ok())
                {
                    state.next_name = state.next_name.max(number + 1);
                }
                let summary = AgentSummary {
                    worktree: record.worktree.clone(),
                    name: record.name.clone(),
                    session_id: record.session_id.clone(),
                    status: status.clone(),
                    model: record.model.clone(),
                    provider: record.provider.clone(),
                    cwd: record.cwd.clone(),
                    mode: record.mode.clone(),
                    origin: record.origin.clone(),
                    started_at: record.started_at.clone(),
                    updated_at: record.updated_at.clone(),
                    current: (status == "crashed").then(|| {
                        tx!(
                            "the previous agents host died without closing it",
                            "el anfitrión anterior murió sin cerrarlo"
                        )
                    }),
                    cost_usd: record.cost_usd,
                    input_tokens: record.input_tokens,
                    output_tokens: record.output_tokens,
                    context_tokens: record.context_tokens,
                    context_window: record.context_window,
                    profile: record.profile.clone(),
                    connection: record.connection.clone(),
                    queued: false,
                    pending: None,
                    report: record.report.clone(),
                    children: Vec::new(),
                    focused: false,
                    ext: None,
                    quota_remaining: None,
                    quota_resets_at: None,
                    title: None,
                };
                // Line numbers have to keep moving forward past the ones the
                // record brought back, or `show {since}` would skip them.
                for seq in stops
                    .iter()
                    .map(|event| event.seq)
                    .chain(record.trace.iter().map(|line| line.seq))
                {
                    state.next_seq = state.next_seq.max(seq + 1);
                }
                state.agents.insert(
                    record.name.clone(),
                    AgentSlot {
                        spec: record.launch_spec(),
                        resolved: None,
                        summary,
                        cancel: CancellationToken::new(),
                        host_tx: None,
                        inbox: None,
                        messages_sent: 0,
                        shared_folder_noted: HashSet::new(),
                        pending: None,
                        stops,
                        trace: record.trace.clone(),
                        trace_from_record: true,
                        tool_args: HashMap::new(),
                        write_paths: Vec::new(),
                        touched_paths: Vec::new(),
                        permissions: Vec::new(),
                        questions: Vec::new(),
                        response: String::new(),
                        final_response: String::new(),
                        error: None,
                        forced_stop: None,
                        steps: 0,
                        live_usage: LiveUsage::default(),
                        calls_after_cap: 0,
                        last_finish_reason: None,
                        capped: Arc::default(),
                        finished_turn: true,
                        crash_pending,
                    },
                );
                if need_crash_announce {
                    announce.push((record.name.clone(), live));
                }
            }
        }
        for (name, was_live) in announce {
            let previous_status = {
                let state = self.lock();
                state
                    .agents
                    .get(&name)
                    .map(|slot| slot.summary.status.clone())
            };
            self.emit_stop(
                &name,
                StopKind::Crashed {
                    message: tx!(
                        "the agents host died without closing this agent; it can be resumed with `send`.",
                        "el anfitrión murió sin cerrar este agente; se puede retomar con `send`."
                    ),
                },
            );
            if !was_live {
                // The pending stop had not been delivered, but the agent did
                // finish before the host died: announce the old crash without
                // pretending the agent is crashed now.
                if let Some(status) = previous_status {
                    let mut state = self.lock();
                    if let Some(slot) = state.agents.get_mut(&name) {
                        slot.summary.status = status;
                        slot.summary.current = None;
                        self.persist_slot(slot);
                    }
                }
            }
        }
    }

    fn persist_slot(&self, slot: &AgentSlot) {
        if let Some(state_dir) = self.state_dir.as_deref() {
            if let Err(error) = persist_record(state_dir, slot) {
                tracing::warn!("agent host could not persist its record: {error:#}");
            }
        }
    }

    fn persist(&self, name: &str) {
        let state = self.lock();
        if let Some(slot) = state.agents.get(name) {
            self.persist_slot(slot);
        }
    }

    /// Start an agent with a provider chosen from the host configuration.
    ///
    /// Tests only: the daemon never takes this door, because a local
    /// provider's slots have to be read first and that is async
    /// (`start_discovering`).
    #[cfg(test)]
    pub fn start(self: &Arc<Self>, spec: LaunchSpec) -> Result<(String, String, bool)> {
        let resolved = resolved_provider(&spec)?;
        self.start_with_provider(spec, resolved)
    }

    /// The daemon's start path: a local provider first says how many requests
    /// it serves at once, and the agent starts under that ceiling. Nothing is
    /// asked of a cloud provider, of a server-mode relay, or of a provider the
    /// machine already capped by hand.
    async fn start_discovering(
        self: &Arc<Self>,
        spec: LaunchSpec,
        resolved: ResolvedProvider,
    ) -> Result<(String, String, bool)> {
        if resolved.connection == "direct" {
            if let Some(base_url) = resolved
                .catalog
                .get(&resolved.provider_id)
                .map(|config| config.base_url.clone())
            {
                self.learn_local_ceiling(&resolved.provider_id, &base_url)
                    .await;
            }
        }
        self.start_with_provider(spec, resolved)
    }

    /// The live sessions of this machine that share the git worktree `cwd`
    /// belongs to (encargo 272). `exclude` is the session asking. Sessions on
    /// another machine cannot share a folder, and a process that does not
    /// answer is not alive.
    async fn shared_folder_sharers(
        &self,
        exclude: &str,
        cwd: &Path,
    ) -> Vec<blazer_core::shared_folder::Sharer> {
        // Outside git there is no worktree to step on, and the look around is
        // not paid for either.
        if blazer_core::worktree::worktree_root(cwd).is_none() {
            return Vec::new();
        }
        // A fresh look, so a window that closed or was killed does not count.
        self.peers.look_around().await;
        let candidates: Vec<blazer_core::shared_folder::Candidate> = self
            .peers
            .list()
            .into_iter()
            .filter(|peer| {
                // A finished agent stays registered, to be written to: only
                // one with a turn in flight is working in the folder.
                peer.id != exclude
                    && peer.home != blazer_core::peer_sessions::PeerHome::Server
                    && peer.state == blazer_core::peer_sessions::PeerState::Working
            })
            .map(|peer| blazer_core::shared_folder::Candidate {
                id: peer.id,
                name: peer.name,
                cwd: peer.cwd.map(PathBuf::from),
            })
            .collect();
        blazer_core::shared_folder::sharers(cwd, &candidates)
    }

    fn start_with_provider(
        self: &Arc<Self>,
        mut spec: LaunchSpec,
        resolved: ResolvedProvider,
    ) -> Result<(String, String, bool)> {
        if spec.prompt.trim().is_empty() {
            return Err(anyhow!("{}", tx!("the prompt is empty", "el prompt está vacío")));
        }
        // Encargo 272: a worktree of its own, asked for by name. Created
        // OUTSIDE the repository, under Blazer's base folder, on a branch of
        // its own from the current HEAD. An existing one is never reused or
        // overwritten, and nothing is deleted when the agent finishes — the
        // path travels in the summary so the listing shows it. Unsaved
        // changes in the origin are reported, not moved: they do not travel.
        let mut worktree = None;
        if let Some(name) = spec.worktree.clone() {
            // The refusal for a taken agent name comes before anything is
            // created: after it, it would leave a worktree nobody works in.
            if let Some(agent) = spec.name.as_deref().filter(|agent| !agent.trim().is_empty()) {
                if self
                    .lock()
                    .agents
                    .get(agent)
                    .is_some_and(|slot| status_is_live(&slot.summary.status))
                {
                    return Err(anyhow!(
                        "{}",
                        tx!(
                            "there is already an agent called \"{agent}\"",
                            "ya hay un agente llamado «{agent}»"
                        )
                    ));
                }
            }
            let base = blazer_core::blazer_dir().join("worktrees");
            match blazer_core::worktree::create_own_worktree(&spec.cwd, &base, &name) {
                Ok(created) => {
                    spec.cwd = created.path.clone();
                    worktree = Some(AgentWorktree {
                        path: created.path.to_string_lossy().to_string(),
                        branch: created.branch,
                        origin_dirty: created.origin_dirty,
                    });
                }
                Err(error) => {
                    return Err(anyhow!(
                        "{}",
                        tx!(
                            "could not create the worktree \"{name}\": {error}",
                            "no se pudo crear el worktree «{name}»: {error}"
                        )
                    ));
                }
            }
        }
        // What the agent actually runs with, profile included. The builder
        // compares provider/model to decide whether a child shares this
        // provider, so these have to be the resolved values, not the flags.
        if spec.model.is_none() {
            spec.model = Some(resolved.model.clone());
        }
        if spec.provider.is_none() {
            spec.provider = Some(resolved.provider_id.clone());
        }
        let mut state = self.lock();
        // Read before `spec` moves into the slot: the project is the folder
        // this agent was born in.
        let project = spec
            .cwd
            .file_name()
            .map(|folder| folder.to_string_lossy().to_string())
            .unwrap_or_default();
        // The whole folder, for the shared-worktree notice (encargo 272): a
        // neighbour compares git roots, not folder names.
        let cwd = spec.cwd.to_string_lossy().to_string();
        let name = match spec.name.clone().filter(|name| !name.trim().is_empty()) {
            Some(name) => {
                if state
                    .agents
                    .get(&name)
                    .is_some_and(|slot| status_is_live(&slot.summary.status))
                {
                    return Err(anyhow!(
                        "{}",
                        tx!(
                            "there is already an agent called \"{name}\"",
                            "ya hay un agente llamado «{name}»"
                        )
                    ));
                }
                // A finished agent's name is free again, but its record stays:
                // the new agent takes `-2`, `-3`… instead of being turned away
                // (encargo 44, point 5 — sub-agents have worked this way since
                // 36). A live one still owns its name, above.
                host_agent_name(&name, |candidate| state.agents.contains_key(candidate))
            }
            _ => loop {
                let candidate = format!("agente-{}", state.next_name);
                state.next_name += 1;
                if !state.agents.contains_key(&candidate) {
                    break candidate;
                }
            },
        };
        let session_id = uuid::Uuid::new_v4().to_string();
        let now = blazer_core::now_ts();
        // A ceiling of its own takes one slot now, so the agent that comes
        // behind this one sees it taken (a semaphore read was a race: the
        // permit was not acquired until the turn task ran).
        let provider_ceiling = state
            .provider_limits
            .get(&resolved.provider_id)
            .copied()
            .unwrap_or(0);
        let provider_live = state
            .provider_live
            .get(&resolved.provider_id)
            .copied()
            .unwrap_or(0);
        let queued = state.live >= state.max_concurrent
            || (provider_ceiling > 0 && provider_live >= provider_ceiling);
        if !queued {
            state.live += 1;
            if provider_ceiling > 0 {
                *state
                    .provider_live
                    .entry(resolved.provider_id.clone())
                    .or_insert(0) += 1;
            }
        }
        let cancel = CancellationToken::new();
        let summary = AgentSummary {
            worktree: worktree.clone(),
            name: name.clone(),
            session_id: session_id.clone(),
            status: if queued { "queued" } else { "running" }.into(),
            model: Some(resolved.model.clone()),
            provider: Some(resolved.provider_id.clone()),
            cwd: spec.cwd.to_string_lossy().to_string(),
            mode: spec.mode.clone(),
            origin: spec.origin.clone(),
            started_at: now.clone(),
            updated_at: now,
            current: if queued {
                Some(pick("queued", "en cola").to_string())
            } else {
                Some(pick("starting", "arrancando").to_string())
            },
            cost_usd: None,
            input_tokens: 0,
            output_tokens: 0,
            context_tokens: 0,
            context_window: resolved
                .context_window
                .map(|window| window as u64)
                .or_else(|| Some(agent_context_window(&spec) as u64)),
            profile: spec.profile.clone(),
            connection: Some(resolved.connection.clone()),
            queued,
            pending: None,
            report: None,
            children: Vec::new(),
            focused: false,
            ext: None,
            quota_remaining: None,
            quota_resets_at: None,
            title: None,
        };
        state.agents.insert(
            name.clone(),
            AgentSlot {
                spec,
                resolved: Some(resolved),
                summary,
                cancel: cancel.clone(),
                host_tx: None,
                inbox: None,
                messages_sent: 0,
                shared_folder_noted: HashSet::new(),
                pending: None,
                stops: VecDeque::new(),
                trace: Vec::new(),
                trace_from_record: false,
                tool_args: HashMap::new(),
                write_paths: Vec::new(),
                touched_paths: Vec::new(),
                permissions: Vec::new(),
                questions: Vec::new(),
                response: String::new(),
                final_response: String::new(),
                error: None,
                forced_stop: None,
                steps: 0,
                live_usage: LiveUsage::default(),
                calls_after_cap: 0,
                last_finish_reason: None,
                capped: Arc::default(),
                finished_turn: false,
                crash_pending: false,
            },
        );
        drop(state);
        self.persist(&name);
        self.lock().announce(&name);
        // This agent is a destination now: another session can write to it by
        // name, and a wake brings a stopped one back for one turn.
        let peer = self.peers.register(blazer_core::peer_sessions::PeerRegistration {
            id: session_id.clone(),
            name: name.clone(),
            project,
            cwd: Some(cwd),
            // What a message that leaves this process says about where it came
            // from; inside it, the name alone is the address.
            machine: blazer_common::client_identity::machine_name(),
            home: blazer_core::peer_sessions::PeerHome::Instance,
            state: blazer_core::peer_sessions::PeerState::Idle,
        });
        self.peers.set_waker(&peer.id, self.peer_wake_tx.clone());

        let host = Arc::clone(self);
        let spawned_name = name.clone();
        tokio::spawn(async move {
            host.run_agent(&spawned_name).await;
        });
        Ok((name, session_id, queued))
    }

    /// Tests: start with a provider double. The agent still goes through the
    /// real event loop and session store.
    #[cfg(test)]
    pub fn start_with_test_provider(
        self: &Arc<Self>,
        spec: LaunchSpec,
        provider: Arc<dyn LlmProvider>,
        provider_id: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<(String, String, bool)> {
        self.start_with_provider(
            spec,
            ResolvedProvider {
                provider,
                provider_id: provider_id.into(),
                model: model.into(),
                catalog: HashMap::new(),
                tool_mode: None,
                context_window: None,
                connection: "direct".into(),
                server_tool_base_url: None,
                server_auth_token: None,
            },
        )
    }

    /// Tests: like `start_with_test_provider`, with the context window a real
    /// catalogue entry would have given the agent.
    #[cfg(test)]
    pub fn start_with_test_provider_in_window(
        self: &Arc<Self>,
        spec: LaunchSpec,
        provider: Arc<dyn LlmProvider>,
        provider_id: impl Into<String>,
        model: impl Into<String>,
        context_window: usize,
    ) -> Result<(String, String, bool)> {
        self.start_with_provider(
            spec,
            ResolvedProvider {
                provider,
                provider_id: provider_id.into(),
                model: model.into(),
                catalog: HashMap::new(),
                tool_mode: None,
                context_window: Some(context_window),
                connection: "direct".into(),
                server_tool_base_url: None,
                server_auth_token: None,
            },
        )
    }

    /// Tests: like `start_with_test_provider`, with the tool-calling mode a
    /// real resolution would have produced.
    #[cfg(test)]
    pub fn start_with_test_provider_in_tool_mode(
        self: &Arc<Self>,
        spec: LaunchSpec,
        provider: Arc<dyn LlmProvider>,
        provider_id: impl Into<String>,
        model: impl Into<String>,
        tool_mode: llm::ToolMode,
    ) -> Result<(String, String, bool)> {
        self.start_with_provider(
            spec,
            ResolvedProvider {
                provider,
                provider_id: provider_id.into(),
                model: model.into(),
                catalog: HashMap::new(),
                tool_mode: Some(tool_mode),
                context_window: None,
                connection: "direct".into(),
                server_tool_base_url: None,
                server_auth_token: None,
            },
        )
    }

    /// Tests: like `start_with_test_provider`, with the provider also living at
    /// `base_url`, so the local slot discovery has a `/props` to ask. The tests
    /// answer it themselves; a real llama.cpp is never touched.
    #[cfg(test)]
    pub async fn start_with_test_provider_at(
        self: &Arc<Self>,
        spec: LaunchSpec,
        provider: Arc<dyn LlmProvider>,
        provider_id: impl Into<String>,
        model: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Result<(String, String, bool)> {
        let provider_id = provider_id.into();
        let mut catalog = HashMap::new();
        catalog.insert(
            provider_id.clone(),
            ProviderConfig {
                base_url: base_url.into(),
                ..ProviderConfig::default()
            },
        );
        self.start_discovering(
            spec,
            ResolvedProvider {
                provider,
                provider_id,
                model: model.into(),
                catalog,
                tool_mode: None,
                context_window: None,
                connection: "direct".into(),
                server_tool_base_url: None,
                server_auth_token: None,
            },
        )
        .await
    }

    /// Tests: give a recovered agent a provider double so `send` can resume
    /// without reading the user's provider configuration.
    #[cfg(test)]
    pub fn attach_test_provider(
        &self,
        name: &str,
        provider: Arc<dyn LlmProvider>,
        provider_id: impl Into<String>,
        model: impl Into<String>,
    ) {
        let mut state = self.lock();
        if let Some(slot) = state.agents.get_mut(name) {
            slot.resolved = Some(ResolvedProvider {
                provider,
                provider_id: provider_id.into(),
                model: model.into(),
                catalog: HashMap::new(),
                tool_mode: None,
                context_window: None,
                connection: "direct".into(),
                server_tool_base_url: None,
                server_auth_token: None,
            });
        }
    }

    pub fn list(&self) -> Vec<AgentSummary> {
        let now = chrono::Utc::now();
        let (mut agents, published) = {
            let state = self.lock();
            let agents: Vec<AgentSummary> = state
                .agents
                .values()
                .filter(|slot| {
                    listed(&slot.summary, !slot.stops.is_empty() || slot.crash_pending, now)
                })
                .map(summary_of)
                .collect();
            // What a publisher said about its own sessions, exactly as it said
            // it: the host did not launch them and has nothing to add.
            let published: Vec<AgentSummary> = state
                .published
                .values()
                .map(|session| session.summary.clone())
                .collect();
            (agents, published)
        };
        for agent in &mut agents {
            self.enrich_children(agent);
        }
        agents.extend(published);
        agents.sort_by(|a, b| a.started_at.cmp(&b.started_at));
        agents
    }

    /// One agent, and the lines of its run after `since`.
    ///
    /// An agent this process did not run — one read back from a record, so a
    /// host that restarted still lists it — answers with its conversation from
    /// the session store. The record only carries the tail of the trace
    /// ([`PERSISTED_TRACE_LINES`]), and `agent_read` of a finished agent is a
    /// reader of a conversation, not of the last 200 lines of one.
    pub fn show(&self, name: &str, since: Option<u64>) -> Option<(AgentSummary, Vec<TraceRecord>)> {
        let since = since.unwrap_or(0);
        // Read what the answer needs under the lock, and the file outside it:
        // a transcript can be thousands of lines and the state lock is what
        // every other order waits on.
        let (mut summary, trace, from_record, session_id, cwd) = {
            let state = self.lock();
            let slot = state.agents.get(name)?;
            (
                summary_of(slot),
                slot.trace.clone(),
                slot.trace_from_record,
                slot.summary.session_id.clone(),
                slot.summary.cwd.clone(),
            )
        };
        let lines = if from_record {
            let transcript =
                transcript_lines(&self.sessions_dir_for(Path::new(&cwd)), &session_id, name);
            // A session store that is gone, or empty, leaves the tail the
            // record brought: half a run is better than none.
            if transcript.is_empty() {
                trace
            } else {
                transcript
            }
        } else {
            trace
        };
        let events = lines
            .into_iter()
            .filter(|event| event.seq > since)
            .collect();
        self.enrich_children(&mut summary);
        Some((summary, events))
    }

    /// The summaries a `watch` with states talks about: these agents (all of
    /// them when `names` is empty), filtered like `list`. Deliberately cheap —
    /// no children — because one of these goes out on every step.
    fn state_summaries(&self, names: &[String]) -> Vec<AgentSummary> {
        let now = chrono::Utc::now();
        let state = self.lock();
        let mut summaries: Vec<AgentSummary> = state
            .agents
            .values()
            .filter(|slot| names.is_empty() || names.contains(&slot.summary.name))
            .filter(|slot| listed(&slot.summary, !slot.stops.is_empty() || slot.crash_pending, now))
            .map(summary_of)
            .collect();
        summaries.extend(
            state
                .published
                .values()
                .filter(|session| names.is_empty() || names.contains(&session.summary.name))
                .map(|session| session.summary.clone()),
        );
        summaries
    }

    /// Hang this agent's children under it, live ones first.
    ///
    /// Live children come from the same process-wide registry the TUI reads;
    /// finished ones only have their `agent.json` sidecar, which is enough for
    /// a name, a type and an objective. Deduplicated by session id so a child
    /// that closed while we scanned does not appear twice.
    fn enrich_children(&self, summary: &mut AgentSummary) {
        let registry = blazer_core::swarm_registry::registry_for_session(&summary.session_id);
        let mut seen = HashSet::new();
        for member in registry.list() {
            seen.insert(member.session_id.clone());
            summary.children.push(ChildSummary {
                name: member.name.clone(),
                label: (!member.label.is_empty()).then(|| member.label.clone()),
                session_id: member.session_id.clone(),
                agent_type: member.agent_type.clone(),
                objective: member.objective.clone(),
                status: format!("{:?}", member.status).to_lowercase(),
                current: Some(member.objective.clone()).filter(|text| !text.is_empty()),
            });
        }
        let sidecars = blazer_core::session::blazer_dir()
            .join("sessions")
            .join("subagent");
        let Ok(entries) = std::fs::read_dir(sidecars) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path().join("agent.json");
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let parent = value
                .pointer("/launch/parent_session_id")
                .or_else(|| value.get("parent_session_id"))
                .and_then(Value::as_str);
            if parent != Some(summary.session_id.as_str()) {
                continue;
            }
            let session_id = entry.file_name().to_string_lossy().to_string();
            if !seen.insert(session_id.clone()) {
                continue;
            }
            summary.children.push(ChildSummary {
                name: value
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                label: value
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                session_id,
                agent_type: value
                    .get("agent_type")
                    .and_then(Value::as_str)
                    .unwrap_or("sub_agent")
                    .to_string(),
                objective: value
                    .get("objective")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                status: "finished".into(),
                current: None,
            });
        }
    }

    /// Take the stops an agent has queued, oldest first, all at once. Tests
    /// only: a client takes them one by one (`next_stop` + `ack_stop`), or a
    /// second stop is swallowed with the first.
    #[cfg(test)]
    pub fn drain_stops(&self, names: &[String]) -> Vec<StopEvent> {
        let mut state = self.lock();
        let filter: Option<HashSet<&str>> =
            (!names.is_empty()).then(|| names.iter().map(String::as_str).collect());
        let mut out = Vec::new();
        for slot in state.agents.values_mut() {
            let mut kept = VecDeque::new();
            let mut changed = false;
            while let Some(event) = slot.stops.pop_front() {
                if filter
                    .as_ref()
                    .is_none_or(|filter| filter.contains(event.agent.as_str()))
                {
                    if matches!(&event.body, StopKind::Crashed { .. }) {
                        slot.crash_pending = false;
                    }
                    changed = true;
                    out.push(event);
                } else {
                    // A watch narrowed to other names must not eat this stop.
                    kept.push_back(event);
                }
            }
            slot.stops = kept;
            if changed {
                self.persist_slot(slot);
            }
        }
        out.sort_by_key(|event| event.seq);
        out
    }

    /// A live `watch` wrote this stop to its client. Remove the queued copy so
    /// a restarted host does not deliver it a second time. Idempotent: a stop
    /// already taken by `drain_stops` is simply not found.
    pub fn ack_stop(&self, name: &str, seq: u64) {
        let mut state = self.lock();
        let Some(slot) = state.agents.get_mut(name) else {
            return;
        };
        let crashed = slot
            .stops
            .iter()
            .any(|event| event.seq == seq && matches!(&event.body, StopKind::Crashed { .. }));
        let before = slot.stops.len();
        slot.stops.retain(|event| event.seq != seq);
        if slot.stops.len() != before {
            if crashed {
                slot.crash_pending = false;
            }
            self.persist_slot(slot);
        }
    }

    /// The stops still queued for these agents (every agent when `names` is
    /// empty), oldest first. Nothing leaves the queue here.
    pub fn pending_stops(&self, names: &[String]) -> Vec<StopEvent> {
        let state = self.lock();
        let mut out: Vec<StopEvent> = state
            .agents
            .values()
            .flat_map(|slot| slot.stops.iter())
            .filter(|event| names.is_empty() || names.iter().any(|name| name == &event.agent))
            .cloned()
            .collect();
        out.sort_by_key(|event| event.seq);
        out
    }

    /// The oldest stop queued for these agents, waiting up to `timeout` for
    /// one. It stays queued until `ack_stop`: a client that dies before
    /// showing it gets it again next time instead of losing it, and a second
    /// stop queued behind it is not swallowed (15-11, Fenix Deck).
    pub async fn next_stop(&self, names: &[String], timeout: Option<Duration>) -> Option<StopEvent> {
        let deadline = timeout.map(|timeout| tokio::time::Instant::now() + timeout);
        // Subscribe before looking at the queue: a stop queued in between is
        // then in the queue or in the channel, never in neither.
        let mut rx = self.subscribe();
        loop {
            if let Some(event) = self.pending_stops(names).into_iter().next() {
                return Some(event);
            }
            let wait = async {
                loop {
                    match rx.recv().await {
                        Ok(HostEvent::Stop(_)) | Err(broadcast::error::RecvError::Lagged(_)) => {
                            return true;
                        }
                        Ok(_) => continue,
                        Err(broadcast::error::RecvError::Closed) => return false,
                    }
                }
            };
            let woke = match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, wait).await.unwrap_or(false),
                None => wait.await,
            };
            if !woke {
                return self.pending_stops(names).into_iter().next();
            }
        }
    }

    /// Wait for the next stop and take it: `next_stop` plus `ack_stop`.
    /// Test-only: the TUI's own agents are waited on through `next_stop`.
    #[cfg(test)]
    pub async fn wait_stop(&self, names: &[String], timeout: Option<Duration>) -> Option<StopEvent> {
        let event = self.next_stop(names, timeout).await?;
        self.ack_stop(&event.agent, event.seq);
        Some(event)
    }

    /// Take out of the queue the stops of `name` that `keep` rejects.
    fn forget_stops(slot: &mut AgentSlot, keep: impl Fn(&StopEvent) -> bool) -> bool {
        let before = slot.stops.len();
        slot.stops.retain(|event| keep(event));
        if !slot.stops.iter().any(|event| matches!(event.body, StopKind::Crashed { .. })) {
            slot.crash_pending = false;
        }
        slot.stops.len() != before
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HostEvent> {
        self.lock().broadcast.subscribe()
    }

    pub fn reply(
        &self,
        name: &str,
        id: &str,
        decision: &str,
        reason: Option<String>,
        answer: Option<String>,
    ) -> std::result::Result<(), Refusal> {
        let mut state = self.lock();
        let slot = state
            .agents
            .get_mut(name)
            .ok_or_else(|| Refusal::not_found(name))?;
        // An agent with nothing pending is not an error the person has to
        // read: the Deck answered what someone else already answered.
        let Some(pending) = slot.pending.take() else {
            return Err(Refusal::new(
                "already_answered",
                tx!(
                    "\"{name}\" has no pending request",
                    "«{name}» no tiene ninguna petición pendiente"
                ),
            ));
        };
        if pending.info.id != id {
            let wanted = pending.info.id.clone();
            slot.pending = Some(pending);
            return Err(Refusal::new(
                "already_answered",
                tx!(
                    "the pending request of \"{name}\" is \"{wanted}\", not \"{id}\"",
                    "la petición pendiente de «{name}» es «{wanted}», no «{id}»"
                ),
            ));
        }
        let decision = match decision {
            "allow" => {
                let policy = pending
                    .info
                    .tool
                    .as_deref()
                    .zip(pending.info.args.as_ref())
                    .and_then(|(tool, args)| always_denied_reason(tool, args));
                match policy {
                    Some(reason) => ReplyDecision::Deny { reason: Some(reason) },
                    None => ReplyDecision::Allow,
                }
            }
            "deny" => ReplyDecision::Deny { reason },
            "answer" => ReplyDecision::Answer(
                answer.ok_or_else(|| {
                    Refusal::plain(pick("`--answer` needs some text", "`--answer` necesita un texto"))
                })?,
            ),
            other => {
                slot.pending = Some(pending);
                return Err(Refusal::plain(tx!(
                    "unknown decision \"{other}\"",
                    "decisión desconocida «{other}»"
                )));
            }
        };
        if let Some(tx) = pending.reply {
            let _ = tx.send(decision);
        }
        if let Some(summary_pending) = slot.summary.pending.take() {
            let _ = summary_pending;
        }
        slot.summary.updated_at = blazer_core::now_ts();
        // Answered, so its stop is news to nobody: a later wait or watch must
        // not hand it out again as if it were still open (15-11).
        let answered = |event: &StopEvent| match &event.body {
            StopKind::Permission { id: stop_id, .. } | StopKind::Question { id: stop_id, .. } => {
                stop_id == id
            }
            _ => false,
        };
        if Self::forget_stops(slot, |event| !answered(event)) {
            self.persist_slot(slot);
        }
        Ok(())
    }

    /// Write to an agent, and say where the message went.
    ///
    /// A working agent reads it at the boundary between two tools — the path a
    /// reminder and a peer message already take — so nothing in flight is cut:
    /// a message is a change of what comes next, not a reason to kill the
    /// `cargo build` that is running. `interrupt` asks for the other thing, and
    /// only the launcher can ask: the call or the command in flight is cut and
    /// the agent goes on with the words (lote 232; the tool description promised
    /// «a steer it reads at its next step» and what it did was cancel the step).
    ///
    /// A stopped agent (or one whose receiver is already gone, which is the
    /// same thing a moment later) starts a new turn with the message. Nothing
    /// here leaves the agent in `error`: a change of direction is a change of
    /// direction.
    pub fn send(
        self: &Arc<Self>,
        name: &str,
        message: &str,
        interrupt: bool,
    ) -> std::result::Result<SendDelivery, Refusal> {
        self.send_with_mode(name, message, interrupt, None)
    }

    /// The same, with the permission mode that applies from now on (lote 232,
    /// punto 3). A stopped agent starts its next turn in it; a working one is
    /// judged in it from its next tool, so the call in flight is not cut. It is
    /// kept with the agent's own spec, which is what a later resume builds from.
    ///
    /// Only the launcher gets here — `agent_send` over MCP and `blazer agents
    /// send`. A session's own `send_message` never names a mode, so an agent
    /// cannot hand itself or anybody else a new one.
    pub fn send_with_mode(
        self: &Arc<Self>,
        name: &str,
        message: &str,
        interrupt: bool,
        mode: Option<&str>,
    ) -> std::result::Result<SendDelivery, Refusal> {
        // At the door, before anything moves: a typo must not buy a permission
        // nobody asked for (23.2), and the refusal says which names exist.
        let mode = match mode {
            Some(raw) => Some(
                checked_permission_mode_name(raw)
                    .map_err(|error| Refusal::plain(error.to_string()))?,
            ),
            None => None,
        };
        let (host_tx, inbox) = {
            let state = self.lock();
            let slot = state
                .agents
                .get(name)
                .ok_or_else(|| Refusal::not_found(name))?;
            if slot.summary.status == "queued" {
                return Err(Refusal::plain(tx!(
                    "\"{name}\" is queued; wait for it to start",
                    "«{name}» está en cola; espera a que arranque"
                )));
            }
            (slot.host_tx.clone(), slot.inbox.clone())
        };
        if let Some(mode) = &mode {
            let mut state = self.lock();
            if let Some(slot) = state.agents.get_mut(name) {
                slot.spec.mode = mode.clone();
                slot.summary.mode = mode.clone();
            }
            drop(state);
            // A live turn is told, so the call after this one is already judged
            // in the new mode. `apply_host_permission_mode` refuses to hand out
            // or take away `swarm`, which is the coordinator's alone.
            if let Some(tx) = host_tx.as_ref().filter(|tx| !tx.is_closed()) {
                let _ = tx.send(HostMessage::SetPermissionMode {
                    mode: permission_mode_for(mode),
                });
            }
        }
        // An inbox lives for one turn: present while it runs, and while it is
        // closing. In both cases the message belongs there.
        if let Some(inbox) = inbox {
            // In send order and by id: the agent reports each delivery with
            // `UserMessageDelivered`, and what nobody read yet stays here.
            let entry = blazer_core::injection_box::PendingInjection {
                id: self.next_message_id(name),
                text: message.to_string(),
                note: None,
                images: Vec::new(),
                images_stored: false,
                locked: false,
                // A tool boundary is where a message is read, which is what
                // «between two tools» means. The end of the turn is for the
                // person's own Enter, not for this.
                after_turn: false,
                // The wrapper that says the task has changed is what the model
                // reads for an interruption; a plain message is read as the
                // person's words.
                steer: interrupt,
            };
            // Written under the host lock that the end of a turn takes the box
            // with: either the turn still owns this box and will read it, or the
            // box is gone and the message resumes the agent instead of landing
            // in a box nobody will look at again.
            let waiting_in_the_turn = {
                let mut state = self.lock();
                match state.agents.get_mut(name) {
                    Some(slot)
                        if slot
                            .inbox
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &inbox)) =>
                    {
                        inbox.push(entry);
                        true
                    }
                    _ => false,
                }
            };
            if waiting_in_the_turn {
                let listener = host_tx.as_ref().is_some_and(|tx| !tx.is_closed());
                if !listener {
                    // The turn is closing and nobody will read the box again:
                    // what is in it starts the next turn, which is what the end
                    // of every turn checks. Nothing can be cut here either.
                    return Ok(SendDelivery::NewTurn);
                }
                if interrupt {
                    // An empty steer is the «read it now» that carries no words
                    // of its own: the loop cuts what is in flight and the boxed
                    // entry follows on the same turn. Cancelling the agent's
                    // lifetime token here is what used to leave the turn dead
                    // with the message unread.
                    if let Some(tx) = host_tx {
                        let _ = tx.send(HostMessage::Steer {
                            text: String::new(),
                        });
                    }
                }
                return Ok(if interrupt {
                    SendDelivery::Interrupted
                } else {
                    SendDelivery::BetweenTools
                });
            }
        }
        // It stopped: a fresh agent on the same session resumes the history.
        self.resume(name, message).map_err(Refusal::from)?;
        Ok(SendDelivery::NewTurn)
    }

    /// The id a message carries to its delivery, unique within this agent.
    fn next_message_id(&self, name: &str) -> String {
        let mut state = self.lock();
        match state.agents.get_mut(name) {
            Some(slot) => {
                slot.messages_sent += 1;
                format!("{name}-msg-{}", slot.messages_sent)
            }
            None => "msg-0".to_string(),
        }
    }

    /// Whatever was posted while the turn was closing and no boundary read: it
    /// starts a new turn, so a message that lands just as the agent stops is
    /// read by that turn or by the next one, never lost.
    fn deliver_what_waited(self: &Arc<Self>, name: &str) {
        let waiting = {
            let mut state = self.lock();
            let Some(slot) = state.agents.get_mut(name) else {
                return;
            };
            let Some(inbox) = slot.inbox.take() else {
                return;
            };
            inbox.take_ready()
        };
        if waiting.is_empty() {
            return;
        }
        let text = waiting
            .into_iter()
            // `model_text` keeps the direction-change wrapper of a message that
            // asked to interrupt: the turn it starts reads it as what it is.
            .map(|entry| entry.model_text())
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if text.trim().is_empty() {
            return;
        }
        // The turn is over, so the status is one `resume` takes. A failed
        // resume is not something the caller can act on: it reported its
        // message delivered to the turn that just ended.
        let _ = self.resume(name, &text);
    }

    fn resume(self: &Arc<Self>, name: &str, message: &str) -> Result<()> {
        self.resume_with(name, message)
    }

    /// Resume a turn whose prompt is already waiting somewhere else — the
    /// agent's own queue, in the peer-wake path. An empty prompt is what tells
    /// `run_agent_with_prompt` to run an internal turn instead of inventing a
    /// user message nobody wrote.
    fn resume_with(self: &Arc<Self>, name: &str, message: &str) -> Result<()> {
        let spec = {
            let mut state = self.lock();
            let slot = state
                .agents
                .get_mut(name)
                .ok_or_else(|| {
                    anyhow!(
                        "{}",
                        tx!(
                            "there is no agent called \"{name}\"",
                            "no hay un agente llamado «{name}»"
                        )
                    )
                })?;
            if !matches!(
                slot.summary.status.as_str(),
                "finished" | "stopped" | "crashed" | "error" | "budget" | "context_full"
            ) {
                return Err(anyhow!(
                    "{}",
                    tx!("\"{name}\" is still working", "«{name}» sigue trabajando")
                ));
            }
            slot.cancel = CancellationToken::new();
            slot.summary.status = "running".into();
            slot.summary.current = Some(pick("resuming", "reanudando").to_string());
            slot.summary.updated_at = blazer_core::now_ts();
            slot.summary.queued = false;
            slot.response.clear();
            slot.final_response.clear();
            slot.error = None;
            slot.forced_stop = None;
            // A resumed agent may work again; whether a cap still holds is
            // decided afresh by its next call.
            slot.capped
                .store(false, std::sync::atomic::Ordering::SeqCst);
            slot.calls_after_cap = 0;
            slot.last_finish_reason = None;
            slot.finished_turn = false;
            // Whoever sent it back to work has moved on from how it last
            // stopped; only the stop of this new turn is news.
            Self::forget_stops(slot, |_| false);
            slot.host_tx = None;
            // The turn in flight built its own inbox; the next one gets a fresh
            // one, and anything left in the old one travels in this prompt.
            slot.inbox = None;
            slot.spec.prompt = message.to_string();
            slot.spec.clone()
        };
        {
            let mut state = self.lock();
            state.live += 1;
        }
        self.persist(name);
        self.lock().announce(name);
        let host = Arc::clone(self);
        let name = name.to_string();
        tokio::spawn(async move {
            // `false`: this turn takes its provider's slot itself. The start
            // path only counts the agents it did not queue, and a resumed turn
            // is not one of them.
            host.run_agent_with_prompt(&name, spec.prompt, false).await;
        });
        Ok(())
    }

    pub fn stop(&self, name: &str) -> std::result::Result<(), Refusal> {
        let mut state = self.lock();
        let slot = state
            .agents
            .get_mut(name)
            .ok_or_else(|| Refusal::not_found(name))?;
        // The turn and the command it is running stop on this message, the one
        // Esc sends in the TUI. Cancelling only the host's own token left a
        // `cargo test` running for minutes while the agent kept working
        // (encargo 44, point 2).
        if let Some(tx) = slot.host_tx.as_ref() {
            let _ = tx.send(HostMessage::Cancel);
        }
        // A stop is a stop: what was waiting to be read does not start a turn
        // of its own once this one ends.
        if let Some(inbox) = slot.inbox.take() {
            inbox.take_ready();
        }
        slot.cancel.cancel();
        Ok(())
    }

    pub fn stop_all(&self) {
        let state = self.lock();
        for slot in state.agents.values() {
            slot.cancel.cancel();
        }
    }

    /// Give one of the host's agents another name.
    ///
    /// The name is cleaned with the rules the core uses for a member
    /// ([`blazer_core::subagent_name::requested_name`]): trimmed, lowercase,
    /// letters, digits and dashes, at most 24 characters. A name another
    /// agent or published session already answers to is refused rather than
    /// handed `-2`: a rename is a deliberate act, and a suffix nobody asked
    /// for would leave two names where the caller expected one.
    ///
    /// Everything that is keyed by the name moves with it — the map, the
    /// stops still queued (a `wait` that has not collected them is waiting on
    /// the old handle) and the spec a resume rebuilds
    /// — and the record on disk is rewritten, so a restarted host shows the
    /// agent under the name the person gave it. The session id does not
    /// change: the transcript, the children and the spend stay where they are.
    pub fn rename(&self, name: &str, new_name: &str) -> std::result::Result<String, Refusal> {
        let cleaned = blazer_core::subagent_name::requested_name(new_name).ok_or_else(|| {
            Refusal::new(
                "invalid_name",
                tx!(
                    "\"{new_name}\" leaves no usable name",
                    "«{new_name}» no deja ningún nombre utilizable"
                ),
            )
        })?;
        {
            let mut state = self.lock();
            if !state.agents.contains_key(name) {
                // A published session is named by its own surface; the host
                // only mirrors it.
                if state.published_named(name).is_some() {
                    return Err(Refusal::new(
                        "not_renameable",
                        tx!(
                            "\"{name}\" is a session of another surface: rename it there",
                            "«{name}» es una sesión de otra superficie: se renombra allí"
                        ),
                    ));
                }
                return Err(Refusal::not_found(name));
            }
            if cleaned != name && state.name_taken(&cleaned) {
                return Err(Refusal::new(
                    "name_taken",
                    tx!(
                        "there is already an agent called \"{cleaned}\"",
                        "ya hay un agente llamado «{cleaned}»"
                    ),
                ));
            }
            let Some(mut slot) = state.agents.remove(name) else {
                return Err(Refusal::not_found(name));
            };
            if cleaned == name {
                state.agents.insert(name.to_string(), slot);
                return Ok(cleaned);
            }
            slot.summary.name = cleaned.clone();
            slot.spec.name = Some(cleaned.clone());
            for stop in slot.stops.iter_mut() {
                stop.agent = cleaned.clone();
            }
            let persisted = slot.summary.clone();
            state.agents.insert(cleaned.clone(), slot);
            let _ = state.broadcast.send(HostEvent::State(persisted));
        }
        self.persist(&cleaned);
        Ok(cleaned)
    }

    // -------------------------------------------------------------------------
    // Publishers: sessions another surface (the TUI) owns
    // -------------------------------------------------------------------------

    /// Open a publisher connection. The receiver carries the orders for the
    /// sessions this publisher announces; it ends when the connection does.
    pub fn open_publisher(
        &self,
        publisher: &str,
    ) -> (u64, mpsc::UnboundedReceiver<PublisherCommand>) {
        let (orders, incoming) = mpsc::unbounded_channel();
        let mut state = self.lock();
        let id = state.next_publisher;
        state.next_publisher += 1;
        state.publishers.insert(
            id,
            PublisherHandle {
                publisher: publisher.to_string(),
                orders,
            },
        );
        (id, incoming)
    }

    /// The publisher's connection is over: every session it announced goes
    /// `closed` at once, and leaves `list`, so a Deck key does not stay alive
    /// for a session nobody can reach any more.
    pub fn close_publisher(&self, publisher: u64) {
        let mut state = self.lock();
        state.publishers.remove(&publisher);
        let gone: Vec<String> = state
            .published
            .iter()
            .filter(|(_, session)| session.publisher == publisher)
            .map(|(session_id, _)| session_id.clone())
            .collect();
        for session_id in gone {
            if let Some(session) = state.published.remove(&session_id) {
                let mut summary = session.summary;
                summary.status = "closed".into();
                summary.current = None;
                summary.pending = None;
                summary.focused = false;
                state.announce_published(summary);
            }
        }
        // Orders still waiting for this publisher will never be answered; the
        // dropped sender is what tells whoever is waiting.
        let waiting: Vec<String> = state
            .command_results
            .iter()
            .filter(|(_, (owner, _))| *owner == publisher)
            .map(|(cmd_id, _)| cmd_id.clone())
            .collect();
        for cmd_id in waiting {
            state.command_results.remove(&cmd_id);
        }
    }

    /// One line from a publisher. The answer, if any, is a summary the host
    /// had to rename: the publisher learns the name `list` and orders use.
    pub fn publisher_line(&self, publisher: u64, line: PublisherLine) -> Option<HostLine> {
        match line {
            PublisherLine::Session { summary } => self.publish_session(publisher, summary),
            PublisherLine::SessionGone { session_id } => {
                self.published_gone(publisher, &session_id);
                None
            }
            PublisherLine::CommandResult {
                cmd_id,
                ok,
                code,
                message,
            } => {
                let answer = self.lock().command_results.remove(&cmd_id);
                if let Some((_, sender)) = answer {
                    let _ = sender.send((ok, code, message));
                }
                None
            }
        }
    }

    fn publish_session(&self, publisher: u64, mut summary: AgentSummary) -> Option<HostLine> {
        let mut state = self.lock();
        let origin = match state.publishers.get(&publisher) {
            Some(handle) => handle.publisher.clone(),
            None => return None,
        };
        summary.origin = origin;
        summary.queued = false;
        let requested = summary.name.clone();
        // The name is the host's to give and to keep: a session whose title
        // changes keeps the handle the Deck and the orders already know.
        let name = match state.published.get(&summary.session_id) {
            Some(existing) => existing.summary.name.clone(),
            None => host_agent_name(&requested, |candidate| state.name_taken(candidate)),
        };
        summary.name = name.clone();

        // One session on screen per publisher: whoever takes the focus takes
        // it off the old one, and both are announced.
        let mut lost_focus = Vec::new();
        if summary.focused {
            for session in state.published.values() {
                if session.publisher == publisher
                    && session.summary.focused
                    && session.summary.session_id != summary.session_id
                {
                    lost_focus.push(session.summary.session_id.clone());
                }
            }
        }
        for session_id in lost_focus {
            let lost = state.published.get_mut(&session_id).map(|session| {
                session.summary.focused = false;
                session.summary.clone()
            });
            if let Some(lost) = lost {
                state.announce_published(lost);
            }
        }

        state.published.insert(
            summary.session_id.clone(),
            PublishedSession {
                publisher,
                summary: summary.clone(),
            },
        );
        state.announce_published(summary.clone());
        // The summary is the answer: it says the name the host took, and the
        // publisher adopts it before sending anything else about this session.
        (name != requested).then_some(HostLine::Response(Response::State { agent: summary }))
    }

    fn published_gone(&self, publisher: u64, session_id: &str) {
        let mut state = self.lock();
        if state
            .published
            .get(session_id)
            .is_none_or(|session| session.publisher != publisher)
        {
            return;
        }
        if let Some(session) = state.published.remove(session_id) {
            let mut summary = session.summary;
            summary.status = "closed".into();
            summary.current = None;
            summary.pending = None;
            summary.focused = false;
            state.announce_published(summary);
        }
    }

    /// Whether this name belongs to a publisher's session.
    pub fn has_published(&self, name: &str) -> bool {
        self.lock().published_named(name).is_some()
    }

    /// Send one order down the publisher's connection and wait for its answer.
    ///
    /// The answer decides: a successful `reply`, `send` or `stop` is the same
    /// `ack` an own agent gives, a successful `focus` or `set_model` is `ok`,
    /// and a failure keeps the publisher's code so the Deck can tell a normal
    /// outcome from a real error.
    pub async fn published_command(
        &self,
        name: &str,
        body: CommandKind,
    ) -> std::result::Result<Response, Refusal> {
        let answer = match body {
            CommandKind::Reply { .. } | CommandKind::Send { .. } | CommandKind::Stop => {
                Response::Ack
            }
            CommandKind::Focus | CommandKind::SetModel { .. } => Response::Ok,
        };
        let (publisher, session_id, cmd_id, rx) = {
            let mut state = self.lock();
            let (publisher, session_id) = {
                let session = state
                    .published_named(name)
                    .ok_or_else(|| Refusal::not_found(name))?;
                (session.publisher, session.summary.session_id.clone())
            };
            let cmd_id = format!("cmd-{}", state.next_command);
            state.next_command += 1;
            let (sender, rx) = oneshot::channel();
            state.command_results.insert(cmd_id.clone(), (publisher, sender));
            (publisher, session_id, cmd_id, rx)
        };
        let sent = {
            let state = self.lock();
            state.publishers.get(&publisher).map(|handle| {
                handle.orders.send(PublisherCommand::Command {
                    cmd_id: cmd_id.clone(),
                    session_id,
                    body,
                })
            })
        };
        if !matches!(sent, Some(Ok(()))) {
            self.lock().command_results.remove(&cmd_id);
            return Err(Refusal::new(
                "unavailable",
                tx!(
                    "the connection to the publisher of \"{name}\" is no longer open",
                    "la conexión con el publicador de «{name}» ya no está abierta"
                ),
            ));
        }
        match tokio::time::timeout(COMMAND_TIMEOUT, rx).await {
            Ok(Ok((true, _, _))) => Ok(answer),
            Ok(Ok((false, code, message))) => Err(Refusal {
                code,
                message: message.unwrap_or_else(|| {
                    tx!(
                        "the publisher of \"{name}\" refused the order",
                        "el publicador de «{name}» rechazó la orden"
                    )
                }),
            }),
            Ok(Err(_)) => {
                self.lock().command_results.remove(&cmd_id);
                Err(Refusal::new(
                    "unavailable",
                    tx!(
                        "the connection to the publisher of \"{name}\" closed",
                        "la conexión con el publicador de «{name}» se cerró"
                    ),
                ))
            }
            Err(_) => {
                self.lock().command_results.remove(&cmd_id);
                Err(Refusal::new(
                    "timeout",
                    tx!(
                        "the publisher of \"{name}\" did not answer",
                        "el publicador de «{name}» no contestó"
                    ),
                ))
            }
        }
    }

    // -------------------------------------------------------------------------
    // The agent task
    // -------------------------------------------------------------------------

    async fn run_agent(self: Arc<Self>, name: &str) {
        let (prompt, provider_counted) = {
            let state = self.lock();
            match state.agents.get(name) {
                // The start path took this agent's provider slot when it did
                // not queue it; the turn must not take it a second time.
                Some(slot) => (slot.spec.prompt.clone(), !slot.summary.queued),
                None => return,
            }
        };
        self.run_agent_with_prompt(name, prompt, provider_counted)
            .await;
    }

    /// `provider_counted` says whether the provider's slot for this turn is
    /// already held: the start path takes it, and a resumed turn takes its own.
    /// Getting this one backwards does not fail loudly — the guard simply hands
    /// back a slot nobody took, and that provider's ceiling erodes a turn at a
    /// time.
    async fn run_agent_with_prompt(
        self: Arc<Self>,
        name: &str,
        prompt: String,
        provider_counted: bool,
    ) {
        let (spec, resolved, cancel, queued) = {
            let state = self.lock();
            let Some(slot) = state.agents.get(name) else {
                return;
            };
            (
                slot.spec.clone(),
                slot.resolved.clone(),
                slot.cancel.clone(),
                slot.summary.queued,
            )
        };
        let resolved = match resolved {
            Some(resolved) => resolved,
            None => match resolved_provider(&spec) {
                Ok(resolved) => {
                    let mut state = self.lock();
                    if let Some(slot) = state.agents.get_mut(name) {
                        slot.resolved = Some(resolved.clone());
                    }
                    resolved
                }
                Err(error) => {
                    self.finish_slot(
                        name,
                        StopKind::Error {
                            message: tx!(
                                "could not resolve the provider to resume: {error:#}",
                                "no se pudo resolver el proveedor para retomar: {error:#}"
                            ),
                        },
                    );
                    return;
                }
            },
        };

        // A queued agent holds no permit and no session yet: it waits here so
        // the limit is a concurrency limit, not a rejection.
        //
        // The provider's own ceiling is a second gate, held for the whole turn
        // and released when it ends: with `local = 1` two agents of that
        // provider run one behind the other, and an agent of another provider
        // does not wait for them (PENDIENTES 21-11, the 30-agent bench against
        // a four-slot llama.cpp).
        let _provider_room: Option<ProviderRoomGuard>;
        if queued {
            let permit = tokio::select! {
                permit = self.permits.clone().acquire_owned() => permit.ok(),
                _ = cancel.cancelled() => None,
            };
            let Some(_permit) = permit else {
                self.finish_slot(name, StopKind::Stopped);
                return;
            };
            let Ok(provider_room) = self
                .take_provider_room(&resolved.provider_id, false, &cancel)
                .await
            else {
                self.finish_slot(name, StopKind::Stopped);
                return;
            };
            _provider_room = provider_room;
            let mut state = self.lock();
            if let Some(slot) = state.agents.get_mut(name) {
                slot.summary.queued = false;
                slot.summary.status = "running".into();
                slot.summary.current = Some(pick("starting", "arrancando").to_string());
                slot.summary.updated_at = blazer_core::now_ts();
            }
            drop(state);
            self.persist(name);
            self.lock().announce(name);
        } else {
            // We took a live slot at start; acquiring the permit is a no-op
            // unless another path already filled the quota.
            let _ = self.permits.clone().acquire_owned().await;
            // A resumed turn arrives here with `provider_counted` false: it
            // takes its own slot, waiting in the queue if that provider is at
            // its ceiling, exactly as a fresh agent does.
            let Ok(provider_room) = self
                .take_provider_room(&resolved.provider_id, provider_counted, &cancel)
                .await
            else {
                self.finish_slot(name, StopKind::Stopped);
                return;
            };
            _provider_room = provider_room;
        }

        let sessions_dir = self
            .sessions_root
            .clone()
            .unwrap_or_else(|| blazer_core::blazer_sessions_dir_for_project(&spec.cwd));
        if let Err(error) = std::fs::create_dir_all(&sessions_dir) {
            self.finish_slot(
                name,
                StopKind::Error {
                    message: tx!(
                        "could not create the sessions folder {}: {error}",
                        "no se pudo crear la carpeta de sesiones {}: {error}",
                        sessions_dir.display()
                    ),
                },
            );
            return;
        }
        let session_id = {
            let state = self.lock();
            match state.agents.get(name) {
                Some(slot) => slot.summary.session_id.clone(),
                None => return,
            }
        };
        let _ = blazer_core::set_session_origin_in_dir(&sessions_dir, &session_id, &spec.origin);

        let (event_tx, event_rx) = mpsc::channel(512);
        let (host_tx, host_rx) = mpsc::unbounded_channel();
        let (swarm_tx, mut swarm_rx) = mpsc::unbounded_channel();
        // What other sessions write to this one during the turn comes down
        // this channel; the agent reads it between two tools.
        let (peer_tx, peer_rx) = mpsc::unbounded_channel();
        self.peers.bind_live(&session_id, peer_tx);
        self.peers
            .set_state(&session_id, blazer_core::peer_sessions::PeerState::Working);
        // Messages from whoever launched this agent wait here for the model,
        // not in the host channel: this one reports each delivery back by id
        // (`UserMessageDelivered`), so the host can tell a message the turn
        // read from one that landed as the turn closed (lote 232).
        let inbox = Arc::new(blazer_core::injection_box::InjectionBox::default());
        let capped = {
            let mut state = self.lock();
            match state.agents.get_mut(name) {
                Some(slot) => {
                    slot.host_tx = Some(host_tx.clone());
                    slot.inbox = Some(inbox.clone());
                    slot.summary.current = Some(pick("thinking", "pensando").to_string());
                    slot.summary.updated_at = blazer_core::now_ts();
                    slot.capped.clone()
                }
                None => Arc::default(),
            }
        };
        self.lock().announce(name);

        // The project's memory on the server, when this launch can reach one:
        // read once, before the prompt is built, so the block the model gets
        // is the list the person sees in the TUI.
        let shared = shared_memory_for(&spec, &resolved).await;
        let blocks = host_blocks(&spec, shared.as_ref());

        let mut builder = AgentBuilder::new()
            .main_provider(resolved.provider.clone())
            .context_window_tokens(
                resolved
                    .context_window
                    .unwrap_or_else(|| agent_context_window(&spec)),
            )
            .system_prompt(blocks.system_prompt)
            .memory_prompt(blocks.memory_prompt)
            .host_capabilities_manifest(blocks.host_manifest)
            .tool_runtime_hint(format!(
                "Current workspace root: {}. Work inside it unless the prompt says otherwise.",
                spec.cwd.display()
            ))
            .session_store_dir(sessions_dir.clone())
            .session_id(session_id.clone())
            // The agent's own data root — what the TUI passes too: plans and
            // the todo list live next to the session store under ~/.blazer,
            // not in the person's project, which used to grow a `todos/` and a
            // `plans/` directory per agent (encargo 44, point 7).
            .workspace_root(
                sessions_dir
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| sessions_dir.clone()),
            )
            .workspace_dir(spec.cwd.clone())
            // `true` is "no opinion": `BLAZER_COAUTHOR` (or the built-in
            // signature when it is unset) decides, so a host started with
            // `BLAZER_COAUTHOR=off` still signs nothing. Only an explicit
            // `false` (`--no-coauthor`, `coauthor: false`) overrides it.
            .coauthor((!spec.coauthor).then_some(false))
            // `blazer run --tools script`: code mode open from the first turn,
            // as `/tools script` leaves it in the TUI.
            .session_tools(spec.session_tools())
            .host_message_receiver(host_rx)
            .injection_box(inbox)
            .skills_enabled(true)
            .with_hook(Arc::new(PolicyHook { capped }))
            .swarm_events_tx(swarm_tx)
            .session_peers(self.peers.clone(), peer_rx)
            .with_auto_approve_read_only(false);
        // Without this the builder falls back to the text protocol, and a
        // model trained on native calls answers in its own markup.
        if let Some(mode) = resolved.tool_mode {
            builder = builder.tool_mode(mode);
        }
        // In server mode the agent gets the server's own tools (web search,
        // GitHub, mail) through the same base and bearer the TUI uses. In
        // direct mode both are `None` and nothing changes.
        builder = builder
            .server_tool_base_url(resolved.server_tool_base_url.clone())
            .server_auth_token(resolved.server_auth_token.clone())
            // Server mode models its calls through the relay, and the relay is
            // what books them: this process must not write its own line for the
            // same call. Direct mode books locally, as always.
            .billed_by_relay(resolved.connection == "server");
        // The connectors the server owns, exactly as a TUI in server mode gets
        // them: the agent loop runs here, their keys and their address are on
        // the server (AGENTS.md, the one exception). `None` in direct mode, and
        // `None` when the server published none — then this agent keeps exactly
        // the tools it had.
        if let Some(base) = resolved.server_tool_base_url.as_deref() {
            if let Some(connectors) =
                server_connectors_for(base, resolved.server_auth_token.as_deref()).await
            {
                builder = builder
                    .mcp_executor(connectors.clone())
                    .with_hook(Arc::new(blazer_mcp::McpDetectionHook::new(connectors)))
                    .mcp_summary_hint(crate::tui::MCP_PROMPT_HINT.to_string());
            }
        }
        // A profile is a base agent plus prompt/limit overrides, applied with
        // the same builder calls the TUI uses. The explicit mode wins after
        // it, exactly like `/mode`.
        let profile = spec
            .profile
            .as_deref()
            .and_then(|name| profile_settings(&spec.cwd, name));
        if let Some(profile) = &profile {
            if let Some(base) = profile.base.as_deref() {
                builder = builder.use_builtin_agent(base);
            }
            builder = builder.profile_overrides(
                profile.system_prompt.as_deref(),
                profile.max_iterations,
            );
        }
        builder = builder
            .permission_mode(permission_mode_for(&spec.mode))
            .model_name(
                spec.model
                    .clone()
                    .unwrap_or_else(|| pick("unknown", "desconocido").into()),
            )
            .provider_id_opt(spec_provider_id(&spec, name, &self))
            // The `[agents.*]` profiles this installation configured, so the
            // coordinator can hand work to a child on another provider. The
            // file it reads is the one the agent's own connection uses.
            .user_generation(user_generation_for(&spec.cwd, &resolved.connection));
        if let Some(root) = self.mailbox_root.as_deref() {
            builder = builder.durable_event_root_opt(Some(root));
        }
        // The book's zones: this agent's calls belong to the surface that
        // launched it — `mcp`, `cli`, `deck`… — not to the TUI it will never
        // draw on. Without this every host agent filed as `tui`, and `/cost`
        // could not tell a swarm of MCP agents from the person's own typing.
        builder = builder.ledger_surface(Some(spec.origin.clone()));
        // The book this agent bills into. `None` in the daemon: the
        // process-wide book, exactly as before.
        builder = builder.ledger(self.ledger.clone());
        if let Some(steps) = spec.max_steps {
            builder = builder.max_iterations(steps.max(1));
        }
        if !self.provider_catalog(name).is_empty() {
            builder = builder.provider_catalog(self.provider_catalog(name));
        }

        let mut agent = match builder.build(event_tx) {
            Ok(agent) => agent,
            Err(error) => {
                self.finish_slot(
                    name,
                    StopKind::Error {
                        message: tx!(
                            "could not build the agent: {error:#}",
                            "no se pudo construir el agente: {error:#}"
                        ),
                    },
                );
                return;
            }
        };

        // Encargo 272: if another live session of this machine works in the
        // same git worktree, the model gets one note on the runtime channel
        // before this turn's first call — the tail of the turn, never the
        // frozen system prompt, never painted as the person's message. Once
        // per distinct session. Nothing is blocked; it only warns.
        {
            let sharers = self.shared_folder_sharers(&session_id, &spec.cwd).await;
            let new_ones: Vec<blazer_core::shared_folder::Sharer> = {
                let mut state = self.lock();
                match state.agents.get_mut(name) {
                    Some(slot) => sharers
                        .into_iter()
                        .filter(|sharer| slot.shared_folder_noted.insert(sharer.id.clone()))
                        .collect(),
                    None => Vec::new(),
                }
            };
            if !new_ones.is_empty() {
                let note = blazer_core::shared_folder::model_note(&new_ones);
                let _ = agent.runtime_injection_sender().send(note);
            }
        }

        // Two tasks, on purpose:
        //
        // * the agent runs its turn and then `serve_wakes_until_settled`, the
        //   SAME core loop the server uses to stay reachable after a child
        //   finishes. That is the shared path: the TUI schedules the parent's
        //   next turn from its own screen loop, the server and this host do it
        //   from core, and no notification code is duplicated here.
        // * the event handler drains the agent's messages while that happens,
        //   so approvals and questions are answered and a full channel never
        //   blocks the agent mid-turn.
        let handler_host = Arc::clone(&self);
        let handler_name = name.to_string();
        let handler_tx = host_tx.clone();
        let handler = tokio::spawn(async move {
            let mut cancelled = false;
            let mut event_rx = event_rx;
            while let Some(event) = event_rx.recv().await {
                handler_host
                    .apply_event(&handler_name, &handler_tx, event, &mut cancelled)
                    .await;
            }
        });
        // Child results also travel on the TUI's display bridge. Drain it so
        // `agents show` can say a child reported, and so the unbounded channel
        // never grows without a reader.
        let bridge_host = Arc::clone(&self);
        let bridge_name = name.to_string();
        let bridge = tokio::spawn(async move {
            while let Some((parent, message)) = swarm_rx.recv().await {
                bridge_host.observe_child_message(&bridge_name, &parent, message);
            }
        });

        // The turn's future is boxed: it is huge, and held inline here — two of
        // them, one per branch — it overflowed a worker's 2 MB stack. On the
        // heap only a pointer stays in this frame.
        let turn: std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send + '_>> =
            if prompt.trim().is_empty() {
                // A wake: the message is already in the agent's peer queue, and
                // nothing anybody typed is promoted to a user message.
                Box::pin(agent.run_internal_mailbox_turn())
            } else {
                Box::pin(agent.run_with_images(prompt, Vec::new()))
            };
        let run = std::panic::AssertUnwindSafe(turn).catch_unwind().await;
        match run {
            Ok(Ok(())) => {
                // Park until every child that is still working has reported.
                // Returns at once when there was none, so a childless agent
                // keeps the plain one-turn behaviour.
                let settle = std::panic::AssertUnwindSafe(agent.serve_wakes_until_settled())
                    .catch_unwind()
                    .await;
                match settle {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => self.note_turn_error(name, &error),
                    Err(_) => {
                        drop(agent);
                        let _ = handler.await;
                        let _ = bridge.await;
                        self.finish_slot(
                            name,
                            StopKind::Crashed {
                                message: pick(
                                    "the agent process ended without closing",
                                    "el proceso del agente terminó sin cerrar",
                                )
                                .into(),
                            },
                        );
                        self.deliver_what_waited(name);
                        return;
                    }
                }
            }
            Ok(Err(error)) => self.note_turn_error(name, &error),
            Err(_) => {
                drop(agent);
                let _ = handler.await;
                let _ = bridge.await;
                self.finish_slot(
                    name,
                    StopKind::Crashed {
                        message: pick(
                            "the agent process ended without closing",
                            "el proceso del agente terminó sin cerrar",
                        )
                        .into(),
                    },
                );
                self.deliver_what_waited(name);
                return;
            }
        }

        drop(agent);
        drop(host_tx);
        let _ = handler.await;
        let _ = bridge.await;
        self.finish_turn(name, &spec);
        // A message that landed as the turn closed was never read by it. It
        // starts the next one instead of waiting for somebody to write again.
        self.deliver_what_waited(name);
    }

    /// Observe a child result on the display bridge. The wake itself goes
    /// through core (`serve_wakes_until_settled`); this only keeps the text
    /// visible in `agents show` and in the parent's report.
    fn observe_child_message(&self, name: &str, parent: &str, message: AgentMessage) {
        if parent.is_empty() {
            return;
        }
        if let AgentMessage::SubAgentResult {
            session_id,
            output,
            status,
            ..
        } = &message
        {
            self.trace(
                name,
                "child_result",
                Some(session_id.clone()),
                short_text(&format!("{status}: {output}")),
            );
        }
    }

    fn provider_catalog(&self, name: &str) -> HashMap<String, ProviderConfig> {
        self.lock()
            .agents
            .get(name)
            .and_then(|slot| slot.resolved.as_ref())
            .map(|resolved| resolved.catalog.clone())
            .unwrap_or_default()
    }

    /// A turn's failure on its way to the screen. A core error that has words
    /// of its own here is said in the language the person reads; anything else
    /// keeps the sentence the core wrote.
    fn note_turn_error(&self, name: &str, error: &anyhow::Error) {
        let lang = crate::tui::i18n::resolve_lang();
        let message = crate::tui::i18n::session_error_text(&lang, error)
            .unwrap_or_else(|| format!("{error:#}"));
        self.note_error(name, message);
    }

    fn note_error(&self, name: &str, message: String) {
        let mut state = self.lock();
        if let Some(slot) = state.agents.get_mut(name) {
            slot.error = Some(message);
            slot.summary.status = "error".into();
            slot.summary.updated_at = blazer_core::now_ts();
            self.persist_slot(slot);
            state.announce(name);
        }
    }

    async fn apply_event(
        &self,
        name: &str,
        host_tx: &mpsc::UnboundedSender<HostMessage>,
        event: AgentMessage,
        cancelled: &mut bool,
    ) {
        match event {
            AgentMessage::ResponseChunk(text) => {
                let changed = {
                    let mut state = self.lock();
                    match state.agents.get_mut(name) {
                        Some(slot) => {
                            slot.response.push_str(&text);
                            let current = slot.summary.current.as_deref()
                                == Some(pick("answering", "respondiendo"));
                            if !current {
                                slot.summary.current =
                                    Some(pick("answering", "respondiendo").to_string());
                                slot.summary.updated_at = blazer_core::now_ts();
                            }
                            !current
                        }
                        None => false,
                    }
                };
                if changed {
                    self.lock().announce(name);
                }
            }
            AgentMessage::ToolRequest {
                tool_id,
                tool_name,
                args,
                requires_approval,
                risk_warning,
                // A sub-agent's diff belongs to a person it cannot ask: the
                // whole call is refused before this point (`is_subagent`), so
                // there is nothing to paint here (lote 135c).
                preview: _,
                // Lote 168 — the reviewer's sentence rides with a card, and a
                // headless agent has no card: a permission stop carries the
                // tool, its arguments and its risk warning. Only a caller that
                // waits for replies has somebody behind it, and that caller
                // reads the stop, not a sentence.
                review_note: _,
            } => {
                self.trace(name, "tool_requested", Some(tool_name.clone()), summarize_args(&tool_name, &args));
                {
                    let mut state = self.lock();
                    if let Some(slot) = state.agents.get_mut(name) {
                        slot.tool_args.insert(tool_id.clone(), args.clone());
                        note_touched_paths(slot, &tool_name, &args);
                        slot.summary.current = Some(tx!("tool {tool_name}", "herramienta {tool_name}"));
                        slot.summary.updated_at = blazer_core::now_ts();
                    }
                    state.announce(name);
                }
                // The policy is above every mode and every approval: `git push`
                // and paid media never run, and the model always hears why.
                // When the tool would have asked, answer its approval with the
                // refusal so it does not wait; when it would have run straight
                // away, the hook blocks it before execution.
                if let Some(reason) = always_denied_reason(&tool_name, &args) {
                    self.emit_stop(
                        name,
                        StopKind::Permission {
                            id: tool_id.clone(),
                            tool: tool_name.clone(),
                            args: args.clone(),
                            risk_warning: risk_warning.clone(),
                            answerable: false,
                        },
                    );
                    if requires_approval {
                        let _ = host_tx.send(HostMessage::ApproveWithResult {
                            tool_id: tool_id.clone(),
                            result: reason.clone(),
                            is_error: true,
                            approval_origin: Some("denied_by_policy".into()),
                        });
                    }
                    self.record_permission(
                        name,
                        PermissionNote {
                            id: tool_id.clone(),
                            tool: tool_name,
                            args,
                            decision: "denied_by_policy".into(),
                            reason: Some(reason),
                        },
                    );
                    return;
                }
                if !requires_approval {
                    return;
                }
                let wait_replies = self
                    .lock()
                    .agents
                    .get(name)
                    .map(|slot| slot.spec.wait_replies)
                    .unwrap_or(false);
                if !wait_replies {
                    let reason = format!(
                        "La herramienta «{tool_name}» necesita aprobación y no hay nadie para \
                         contestar en esta terminal. No se ejecutó. No la repitas: busca otra vía \
                         y, si es imprescindible, dilo en el informe final."
                    );
                    self.emit_stop(
                        name,
                        StopKind::Permission {
                            id: tool_id.clone(),
                            tool: tool_name.clone(),
                            args: args.clone(),
                            risk_warning: risk_warning.clone(),
                            answerable: false,
                        },
                    );
                    let _ = host_tx.send(HostMessage::ApproveWithResult {
                        tool_id: tool_id.clone(),
                        result: reason.clone(),
                        is_error: true,
                        approval_origin: Some("auto_rejected_no_one_to_ask".into()),
                    });
                    self.record_permission(
                        name,
                        PermissionNote {
                            id: tool_id.clone(),
                            tool: tool_name,
                            args,
                            decision: "auto_rejected_no_one_to_ask".into(),
                            reason: Some(reason),
                        },
                    );
                    return;
                }
                let id = tool_id.clone();
                let (tx, rx) = oneshot::channel();
                let info = PendingInfo {
                    id: id.clone(),
                    kind: "permission".into(),
                    tool: Some(tool_name.clone()),
                    args: Some(args.clone()),
                    question: None,
                    options: Vec::new(),
                    risk_warning: risk_warning.clone(),
                };
                self.register_pending(name, info, tx);
                self.emit_stop(
                    name,
                    StopKind::Permission {
                        id: id.clone(),
                        tool: tool_name.clone(),
                        args: args.clone(),
                        risk_warning,
                        answerable: true,
                    },
                );
                let cancel = self.cancel_of(name);
                let decision = tokio::select! {
                    decision = rx => decision.ok(),
                    _ = cancel.cancelled() => None,
                };
                match decision {
                    Some(ReplyDecision::Allow) => {
                        let policy = always_denied_reason(&tool_name, &args);
                        if let Some(reason) = policy {
                            let _ = host_tx.send(HostMessage::ApproveWithResult {
                                tool_id: id.clone(),
                                result: reason.clone(),
                                is_error: true,
                                approval_origin: Some("denied_by_policy".into()),
                            });
                            self.record_permission(
                                name,
                                PermissionNote {
                                    id,
                                    tool: tool_name,
                                    args,
                                    decision: "denied_by_policy".into(),
                                    reason: Some(reason),
                                },
                            );
                        } else {
                            let _ = host_tx.send(HostMessage::ApproveTool {
                                tool_id: id.clone(),
                            });
                            self.record_permission(
                                name,
                                PermissionNote {
                                    id,
                                    tool: tool_name,
                                    args,
                                    decision: "allow".into(),
                                    reason: None,
                                },
                            );
                        }
                    }
                    Some(ReplyDecision::Deny { reason }) => {
                        let reason = reason.unwrap_or_else(|| "denegado por quien lanzó el agente".into());
                        let text = format!(
                            "La herramienta «{tool_name}» fue denegada y no se ejecutó. Motivo: \
                             {reason}. No la repitas: busca otra vía y sigue."
                        );
                        let _ = host_tx.send(HostMessage::ApproveWithResult {
                            tool_id: id.clone(),
                            result: text,
                            is_error: true,
                            approval_origin: Some("denied_by_user".into()),
                        });
                        self.record_permission(
                            name,
                            PermissionNote {
                                id,
                                tool: tool_name,
                                args,
                                decision: "deny".into(),
                                reason: Some(reason),
                            },
                        );
                    }
                    Some(ReplyDecision::Answer(_)) => {}
                    None => {
                        // Cancelled: nothing to send. The token already told
                        // the agent to stop waiting.
                        *cancelled = true;
                    }
                }
            }
            AgentMessage::AskUserQuestion {
                question,
                options,
                allow_freeform,
                ..
            } => {
                self.trace(name, "question", None, question.clone());
                let wait_replies = self
                    .lock()
                    .agents
                    .get(name)
                    .map(|slot| slot.spec.wait_replies)
                    .unwrap_or(false);
                let id = self.next_question_id(name);
                if !wait_replies {
                    let answer = "No hay nadie para contestar: decide tú lo que sea más \
                                  razonable y dilo en el informe final."
                        .to_string();
                    self.emit_stop(
                        name,
                        StopKind::Question {
                            id: id.clone(),
                            question: question.clone(),
                            options: options.clone(),
                            allow_freeform,
                            answerable: false,
                        },
                    );
                    let _ = host_tx.send(HostMessage::UserInputResponse(answer.clone()));
                    self.record_question(
                        name,
                        QuestionNote {
                            id,
                            question,
                            options,
                            answer: Some(answer),
                            answered: false,
                        },
                    );
                    return;
                }
                let (tx, rx) = oneshot::channel();
                let info = PendingInfo {
                    id: id.clone(),
                    kind: "question".into(),
                    tool: None,
                    args: None,
                    question: Some(question.clone()),
                    options: options.clone(),
                    risk_warning: None,
                };
                self.register_pending(name, info, tx);
                self.emit_stop(
                    name,
                    StopKind::Question {
                        id: id.clone(),
                        question: question.clone(),
                        options: options.clone(),
                        allow_freeform,
                        answerable: true,
                    },
                );
                let cancel = self.cancel_of(name);
                let decision = tokio::select! {
                    decision = rx => decision.ok(),
                    _ = cancel.cancelled() => None,
                };
                match decision {
                    Some(ReplyDecision::Answer(answer)) => {
                        let _ = host_tx.send(HostMessage::UserInputResponse(answer.clone()));
                        self.record_question(
                            name,
                            QuestionNote {
                                id,
                                question,
                                options,
                                answer: Some(answer),
                                answered: true,
                            },
                        );
                    }
                    Some(ReplyDecision::Deny { .. }) | Some(ReplyDecision::Allow) => {
                        let answer = "La persona no ha contestado con una opción: decide tú y \
                                      dilo en el informe."
                            .to_string();
                        let _ = host_tx.send(HostMessage::UserInputResponse(answer.clone()));
                        self.record_question(
                            name,
                            QuestionNote {
                                id,
                                question,
                                options,
                                answer: Some(answer),
                                answered: false,
                            },
                        );
                    }
                    None => *cancelled = true,
                }
            }
            AgentMessage::ToolProgress {
                tool_id: _,
                percent,
                message,
                ..
            } => {
                if percent < 100 {
                    self.trace(name, "tool_progress", None, short_text(&message));
                }
            }
            AgentMessage::ToolCompleted {
                tool_id,
                result,
                parent_tool_id,
            } => {
                {
                    let mut state = self.lock();
                    if let Some(slot) = state.agents.get_mut(name) {
                        // A call a script made inside is the script's work, not
                        // a step of the turn: the person's `max_steps` is how
                        // many rounds of thinking the turn gets, and a loop over
                        // twenty files already has the engine's own ceiling
                        // (`MAX_CALLS`). Counted one by one, a script reached a
                        // turn's cap on its own (10-12).
                        if parent_tool_id.is_none() {
                            slot.steps += 1;
                        }
                        slot.tool_args.remove(&tool_id);
                        slot.summary.current = None;
                        slot.summary.updated_at = blazer_core::now_ts();
                    }
                    state.announce(name);
                }
                self.end_message(name);
                self.enforce_caps(name);
                let text = if result.success {
                    short_text(&result.output)
                } else {
                    short_text(result.error.as_deref().unwrap_or("error"))
                };
                self.trace(name, "tool_finished", None, text);
            }
            AgentMessage::ToolNotRun { tool_name, reason, .. } => {
                self.end_message(name);
                self.trace(
                    name,
                    "tool_not_run",
                    Some(tool_name),
                    short_text(&reason),
                );
            }
            AgentMessage::LlmCallUsage {
                input_tokens,
                output_tokens,
                cached_input_tokens,
                cache_write_input_tokens,
            } => {
                self.record_call_usage(
                    name,
                    TokenUsage {
                        input: input_tokens,
                        output: output_tokens,
                        cached_input: cached_input_tokens,
                        cache_write_input: cache_write_input_tokens,
                    },
                );
                self.enforce_caps(name);
            }
            AgentMessage::ResponseComplete {
                estimated_context_tokens,
                max_context_tokens,
                last_input_tokens,
                last_output_tokens,
                turn_input_tokens,
                turn_output_tokens,
                turn_cached_input_tokens,
                turn_cache_write_input_tokens,
                finish_reason,
                ..
            } => {
                if let Some(slot) = self.lock().agents.get_mut(name) {
                    slot.last_finish_reason = finish_reason;
                }
                let cost = self.record_usage(
                    name,
                    TokenUsage {
                        input: turn_input_tokens,
                        output: turn_output_tokens,
                        cached_input: turn_cached_input_tokens,
                        cache_write_input: turn_cache_write_input_tokens,
                    },
                    estimated_context_tokens,
                );
                let max_cost = self
                    .lock()
                    .agents
                    .get(name)
                    .and_then(|slot| slot.spec.max_cost);
                if let Some(max) = max_cost {
                    if cost.is_some_and(|cost| cost > max) {
                        self.set_forced(
                            name,
                            StopKind::Budget {
                                cost_usd: cost,
                                max_cost: Some(max),
                                reason: pick(
                                    "the spending limit was reached",
                                    "se alcanzó el tope de gasto",
                                )
                                .to_string(),
                            },
                        );
                    }
                }
                let steps_limit = self
                    .lock()
                    .agents
                    .get(name)
                    .and_then(|slot| slot.spec.max_steps);
                if let Some(limit) = steps_limit {
                    let steps = self.lock().agents.get(name).map(|slot| slot.steps).unwrap_or(0);
                    if steps >= limit {
                        self.set_forced(
                            name,
                            StopKind::Budget {
                                cost_usd: cost,
                                max_cost: None,
                                reason: tx!(
                                    "the limit of {limit} steps was reached",
                                    "se alcanzó el tope de {limit} pasos"
                                ),
                            },
                        );
                    }
                }
                if max_context_tokens > 0
                    && estimated_context_tokens * 100 >= max_context_tokens * 98
                {
                    self.set_forced(
                        name,
                        StopKind::ContextFull {
                            context_tokens: estimated_context_tokens as u64,
                            max_context_tokens: max_context_tokens as u64,
                        },
                    );
                }
                let _ = (last_input_tokens, last_output_tokens);
                self.end_message(name);
            }
            AgentMessage::Error { message } => {
                // A conversation the provider refuses for its size is not a
                // broken agent: it is a turn that cannot go on until the
                // history is smaller. Reported as `context_full` it is a stop
                // `send` resumes; as `error` it was a dead end (encargo 44,
                // point 3).
                if blazer_common::provider_error::classify(None, &message)
                    == blazer_common::provider_error::ProviderErrorKind::ContextOverflow
                {
                    let (context_tokens, max_context_tokens) = {
                        let state = self.lock();
                        state
                            .agents
                            .get(name)
                            .map(|slot| {
                                (
                                    slot.summary.context_tokens,
                                    slot.resolved
                                        .as_ref()
                                        .and_then(|resolved| resolved.context_window)
                                        .unwrap_or_else(|| agent_context_window(&slot.spec)),
                                )
                            })
                            .unwrap_or((0, 0))
                    };
                    self.set_forced(
                        name,
                        StopKind::ContextFull {
                            context_tokens,
                            max_context_tokens: max_context_tokens as u64,
                        },
                    );
                }
                self.note_error(name, message.clone());
                self.trace(name, "error", None, short_text(&message));
            }
            AgentMessage::TurnStopped { text } => {
                self.trace(name, "notice", None, short_text(&text));
            }
            other => {
                if let Some(line) = notice_line(&other) {
                    self.trace(name, "notice", None, line);
                }
            }
        }
    }

    fn cancel_of(&self, name: &str) -> CancellationToken {
        self.lock()
            .agents
            .get(name)
            .map(|slot| slot.cancel.clone())
            .unwrap_or_default()
    }

    fn next_question_id(&self, name: &str) -> String {
        let mut state = self.lock();
        let slot = match state.agents.get_mut(name) {
            Some(slot) => slot,
            None => return "q-0".into(),
        };
        let id = format!("q-{}", slot.questions.len() + 1);
        id
    }

    fn register_pending(&self, name: &str, info: PendingInfo, reply: oneshot::Sender<ReplyDecision>) {
        let mut state = self.lock();
        if let Some(slot) = state.agents.get_mut(name) {
            slot.summary.pending = Some(info.clone());
            slot.summary.status = if info.kind == "question" {
                "waiting_question".into()
            } else {
                "waiting_permission".into()
            };
            slot.summary.current = info.question.clone().or_else(|| {
                info.tool
                    .as_ref()
                    .map(|tool| tx!("waiting for permission for {tool}", "esperando permiso para {tool}"))
            });
            slot.summary.updated_at = blazer_core::now_ts();
            slot.pending = Some(PendingRequest {
                info,
                reply: Some(reply),
            });
            state.announce(name);
        }
    }

    fn record_permission(&self, name: &str, note: PermissionNote) {
        let mut state = self.lock();
        if let Some(slot) = state.agents.get_mut(name) {
            slot.permissions.push(note);
            slot.summary.pending = None;
            slot.summary.current = Some(pick("continuing", "siguiendo").to_string());
            slot.summary.status = "running".into();
            slot.summary.updated_at = blazer_core::now_ts();
            self.persist_slot(slot);
            state.announce(name);
        }
    }

    fn record_question(&self, name: &str, note: QuestionNote) {
        let mut state = self.lock();
        if let Some(slot) = state.agents.get_mut(name) {
            slot.questions.push(note);
            slot.summary.pending = None;
            slot.summary.current = Some(pick("continuing", "siguiendo").to_string());
            slot.summary.status = "running".into();
            slot.summary.updated_at = blazer_core::now_ts();
            self.persist_slot(slot);
            state.announce(name);
        }
    }

    /// The turn's tokens, with the provider's cache split when it reported
    /// one: priced fresh, a DeepSeek prompt served 99 % from cache cost 25
    /// times its real price and tripped caps it never reached (15-11).
    fn record_usage(
        &self,
        name: &str,
        turn: TokenUsage,
        context_tokens: usize,
    ) -> Option<f64> {
        let (input, output) = (turn.input, turn.output);
        let mut state = self.lock();
        let Some(slot) = state.agents.get_mut(name) else {
            return None;
        };
        // The turn's own total is the truth: take back what its calls added
        // on the way, then add the total once.
        let live = std::mem::take(&mut slot.live_usage);
        slot.summary.input_tokens = slot.summary.input_tokens.saturating_sub(live.input);
        slot.summary.output_tokens = slot.summary.output_tokens.saturating_sub(live.output);
        if live.cost > 0.0 {
            slot.summary.cost_usd = slot
                .summary
                .cost_usd
                .map(|total| (total - live.cost).max(0.0));
        }
        slot.summary.input_tokens += input;
        slot.summary.output_tokens += output;
        slot.summary.context_tokens = context_tokens as u64;
        slot.summary.updated_at = blazer_core::now_ts();
        let usage = TokenUsage {
            input: input.max(1),
            ..turn
        };
        let cost = estimate_turn_cost(
            Some(&slot.spec.cwd),
            &slot.summary.provider.clone().unwrap_or_default(),
            &slot.summary.model.clone().unwrap_or_default(),
            &usage,
        )
        .map(|estimate| estimate.usd);
        if let Some(cost) = cost {
            let total = slot.summary.cost_usd.unwrap_or(0.0) + cost;
            slot.summary.cost_usd = Some(total);
        }
        let total = slot.summary.cost_usd;
        total
    }

    /// One model call inside a turn: the context it measured, and its tokens
    /// and price added on account until the turn's total replaces them.
    fn record_call_usage(&self, name: &str, call: TokenUsage) {
        let (input, output) = (call.input, call.output);
        let mut state = self.lock();
        let Some(slot) = state.agents.get_mut(name) else {
            return;
        };
        if slot.capped.load(std::sync::atomic::Ordering::SeqCst) {
            slot.calls_after_cap += 1;
        }
        if input > 0 {
            // The prompt of the call just made is the conversation as it
            // stands: the best measure of the context there is mid-turn.
            slot.summary.context_tokens = input;
        }
        slot.summary.input_tokens += input;
        slot.summary.output_tokens += output;
        slot.live_usage.input += input;
        slot.live_usage.output += output;
        let usage = TokenUsage {
            input: input.max(1),
            ..call
        };
        if let Some(cost) = estimate_turn_cost(
            Some(&slot.spec.cwd),
            &slot.summary.provider.clone().unwrap_or_default(),
            &slot.summary.model.clone().unwrap_or_default(),
            &usage,
        )
        .map(|estimate| estimate.usd)
        {
            slot.summary.cost_usd = Some(slot.summary.cost_usd.unwrap_or(0.0) + cost);
            slot.live_usage.cost += cost;
        }
        slot.summary.updated_at = blazer_core::now_ts();
    }

    /// Stop the turn now when the agent has reached its spending or step cap.
    /// Read only at the end of a turn, a cap let an agent go on for the rest of
    /// a turn that can last hours.
    fn enforce_caps(&self, name: &str) {
        let stop = {
            let state = self.lock();
            let Some(slot) = state.agents.get(name) else {
                return;
            };
            if slot.forced_stop.is_some() {
                return;
            }
            let cost = slot.summary.cost_usd;
            if let Some(max) = slot.spec.max_cost.filter(|max| cost.is_some_and(|cost| cost > *max)) {
                Some(StopKind::Budget {
                    cost_usd: cost,
                    max_cost: Some(max),
                    reason: pick(
                        "the spending limit was reached",
                        "se alcanzó el tope de gasto",
                    )
                    .to_string(),
                })
            } else if let Some(limit) = slot.spec.max_steps.filter(|limit| slot.steps >= *limit) {
                Some(StopKind::Budget {
                    cost_usd: cost,
                    max_cost: None,
                    reason: tx!(
                        "the limit of {limit} steps was reached",
                        "se alcanzó el tope de {limit} pasos"
                    ),
                })
            } else {
                None
            }
        };
        let Some(stop) = stop else {
            return;
        };
        self.set_forced(name, stop);
        let state = self.lock();
        if let Some(slot) = state.agents.get(name) {
            slot.capped
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if let Some(tx) = state.agents.get(name).and_then(|slot| slot.host_tx.as_ref()) {
            // The same message Esc sends: the turn and its command stop, and
            // `finish_turn` reports the forced stop rather than `stopped`.
            let _ = tx.send(HostMessage::Cancel);
        }
    }

    fn set_forced(&self, name: &str, stop: StopKind) {
        let mut state = self.lock();
        if let Some(slot) = state.agents.get_mut(name) {
            if slot.forced_stop.is_none() {
                slot.forced_stop = Some(stop);
            }
        }
    }

    /// Close the message the model has been streaming: its text becomes the
    /// turn's last, and it goes to the trace as one line. A turn writes one
    /// message per round of tool calls, and only the last one is the answer —
    /// gluing them produced «Voy a leerlo.Hecho» (Deck, point 2).
    fn end_message(&self, name: &str) {
        let message = self
            .lock()
            .agents
            .get_mut(name)
            .map(|slot| std::mem::take(&mut slot.response))
            .unwrap_or_default();
        if message.trim().is_empty() {
            return;
        }
        if let Some(slot) = self.lock().agents.get_mut(name) {
            slot.final_response = message.clone();
        }
        self.trace(name, "text", None, short_text(&message));
    }

    fn trace(&self, name: &str, kind: &str, tool: Option<String>, text: String) {
        let mut state = self.lock();
        let seq = state.next_seq;
        state.next_seq += 1;
        let record = TraceRecord {
            agent: name.to_string(),
            seq,
            ts: blazer_core::now_ts(),
            kind: kind.to_string(),
            tool,
            text,
        };
        if let Some(slot) = state.agents.get_mut(name) {
            slot.trace.push(record.clone());
            if slot.trace.len() > TRACE_LIMIT {
                let excess = slot.trace.len() - TRACE_LIMIT;
                slot.trace.drain(0..excess);
            }
        }
        let _ = state.broadcast.send(HostEvent::Trace(record));
    }

    fn emit_stop(&self, name: &str, body: StopKind) {
        let mut state = self.lock();
        let seq = state.next_seq;
        state.next_seq += 1;
        let crashed = matches!(body, StopKind::Crashed { .. });
        let event = StopEvent {
            seq,
            agent: name.to_string(),
            ts: blazer_core::now_ts(),
            body,
        };
        if let Some(slot) = state.agents.get_mut(name) {
            slot.stops.push_back(event.clone());
            if crashed {
                slot.crash_pending = true;
            }
            let status = stop_status(&event.body);
            slot.summary.status = status.into();
            slot.summary.updated_at = event.ts.clone();
            // A permission or question stop IS the pending request: clearing
            // it here left `list` saying «waiting for permission» with no id
            // to answer it by. `reply` clears it once answered.
            if !matches!(
                event.body,
                StopKind::Permission { answerable: true, .. } | StopKind::Question { answerable: true, .. }
            ) {
                slot.summary.pending = None;
            }
            self.persist_slot(slot);
        }
        state.announce(name);
        // Queued and broadcast under the same lock: `next_stop` subscribes
        // before reading the queue, so it sees the stop in one or the other.
        let _ = state.broadcast.send(HostEvent::Stop(event.clone()));
        drop(state);
        // Lote 231: a host agent shows no desktop notice. Desktop notices
        // belong to the sessions the person opens in the TUI; who launched
        // this agent hears the stop through `next_stop` / `agent_wait`.
    }

    fn finish_slot(&self, name: &str, body: StopKind) {
        self.emit_stop(name, body.clone());
        let mut state = self.lock();
        if let Some(slot) = state.agents.get_mut(name) {
            slot.summary.queued = false;
            slot.host_tx = None;
            state.announce(name);
        }
        state.live = state.live.saturating_sub(1);
        // A turn that ended early has no live channel any more: say so, so the
        // next message waits in the queue instead of being reported delivered.
        if let Some(session_id) = state
            .agents
            .get(name)
            .map(|slot| slot.summary.session_id.clone())
        {
            self.peers.release_live(&session_id);
            self.peers
                .set_state(&session_id, blazer_core::peer_sessions::PeerState::Idle);
        }
    }

    fn finish_turn(&self, name: &str, spec: &LaunchSpec) {
        // The turn is over: what another session writes now waits in the
        // queue instead of landing nowhere, and the registry says so.
        if let Some(session_id) = self
            .lock()
            .agents
            .get(name)
            .map(|slot| slot.summary.session_id.clone())
        {
            self.peers.release_live(&session_id);
            self.peers
                .set_state(&session_id, blazer_core::peer_sessions::PeerState::Idle);
        }
        let (forced, error, response, cancelled, report, status) = {
            let state = self.lock();
            let Some(slot) = state.agents.get(name) else {
                return;
            };
            let report = build_report(slot, spec);
            let mut forced = slot.forced_stop.clone();
            // The cap was crossed by the call that gave the final answer: the
            // work is done. `budget` here told the caller it was cut short and
            // sent it looking for missing work (casino-gif, 15-11).
            if matches!(forced, Some(StopKind::Budget { .. }))
                && slot.calls_after_cap == 0
                && ended_on_its_own(slot.last_finish_reason.as_deref())
                && slot.error.is_none()
            {
                forced = None;
            }
            (
                forced,
                slot.error.clone(),
                slot.response.clone(),
                slot.cancel.is_cancelled(),
                report,
                slot.summary.status.clone(),
            )
        };
        let body = if let Some(stop) = forced {
            match stop {
                StopKind::Budget {
                    cost_usd,
                    max_cost,
                    reason,
                } => StopKind::Budget {
                    cost_usd,
                    max_cost,
                    reason,
                },
                StopKind::ContextFull {
                    context_tokens,
                    max_context_tokens,
                } => StopKind::ContextFull {
                    context_tokens,
                    max_context_tokens,
                },
                _ => StopKind::Finished {
                    report: report.clone(),
                },
            }
        } else if cancelled || status == "stopped" {
            StopKind::Stopped
        } else if let Some(message) = error {
            StopKind::Error { message }
        } else {
            StopKind::Finished {
                report: report.clone(),
            }
        };
        {
            let mut state = self.lock();
            if let Some(slot) = state.agents.get_mut(name) {
                slot.summary.report = Some(report);
                slot.summary.current = None;
                slot.summary.queued = false;
                slot.summary.updated_at = blazer_core::now_ts();
                slot.finished_turn = true;
            }
            state.live = state.live.saturating_sub(1);
        }
        self.emit_stop(name, body);
        let _ = response;
    }
}

/// The model ended its answer itself, rather than to call a tool, at a length
/// limit or because the turn was cut.
fn ended_on_its_own(finish_reason: Option<&str>) -> bool {
    matches!(finish_reason, Some("stop" | "end_turn" | "stop_sequence"))
}

fn spec_provider_id(_spec: &LaunchSpec, name: &str, host: &Host) -> Option<String> {
    host.lock()
        .agents
        .get(name)
        .and_then(|slot| slot.summary.provider.clone())
}

fn summary_of(slot: &AgentSlot) -> AgentSummary {
    slot.summary.clone()
}

/// How long a stopped agent stays in `list` after its last change.
const LIST_KEEPS_STOPPED_FOR: chrono::Duration = chrono::Duration::hours(24);

/// Whether `list` shows this agent: anything working, anything with a stop
/// nobody has collected yet, and what stopped in the last day. Older ones
/// buried the live agents under the morning's runs. They are only left out
/// of the list: `show`, `send` and `attach` still reach them by name.
fn listed(summary: &AgentSummary, undelivered_stop: bool, now: chrono::DateTime<chrono::Utc>) -> bool {
    if status_is_live(&summary.status) || undelivered_stop {
        return true;
    }
    chrono::DateTime::parse_from_rfc3339(&summary.updated_at)
        .map(|at| now.signed_duration_since(at.with_timezone(&chrono::Utc)) < LIST_KEEPS_STOPPED_FOR)
        .unwrap_or(true)
}

/// Whether this status belongs to an agent that is still working. Everything
/// else is a stop, and a stopped agent's name is free for new work.
pub(crate) fn status_is_live(status: &str) -> bool {
    matches!(
        status,
        "running" | "queued" | "waiting_permission" | "waiting_question"
    )
}

/// The name the host gives an agent whose requested name is no longer free:
/// the same `-2`, `-3`… a sub-agent gets, so two agents are never told apart
/// by the same handle.
fn host_agent_name(requested: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(requested) {
        return requested.to_string();
    }
    (2..)
        .map(|n| format!("{requested}-{n}"))
        .find(|candidate| !taken(candidate))
        .expect("an unbounded range always yields a free name")
}

fn stop_status(kind: &StopKind) -> &'static str {
    match kind {
        StopKind::Finished { .. } => "finished",
        StopKind::Permission { .. } => "waiting_permission",
        StopKind::Question { .. } => "waiting_question",
        StopKind::ContextFull { .. } => "context_full",
        StopKind::Budget { .. } => "budget",
        StopKind::Error { .. } => "error",
        StopKind::Stopped => "stopped",
        StopKind::Crashed { .. } => "crashed",
    }
}

/// Server mode with no credential at all: say what to do instead of letting a
/// bare 401 come back from the relay.
fn no_server_session() -> anyhow::Error {
    anyhow!(
        "{}",
        tx!(
            "not signed in to the server: open the TUI and connect it (`/server on` and `/login`), \
             or export BLAZER_API_TOKEN with a valid token",
            "no hay sesión iniciada con el servidor: abre la TUI y conéctala (`/server on` y `/login`), \
             o exporta BLAZER_API_TOKEN con un token válido"
        )
    )
}

fn server_state_error(error: &server_agent::FetchError, server_url: &str) -> anyhow::Error {
    use server_agent::FetchError;
    match error {
        FetchError::Unauthorized => anyhow!(
            "{}",
            tx!(
                "the server {server_url} refused the saved credential: renew the session in the \
                 TUI (`/login`) or export BLAZER_API_TOKEN",
                "el servidor {server_url} ha rechazado la credencial guardada: renueva la sesión en la \
                 TUI (`/login`) o exporta BLAZER_API_TOKEN"
            )
        ),
        FetchError::Status(status) => anyhow!(
            "{}",
            tx!(
                "the server {server_url} answered {status} when asked for its providers",
                "el servidor {server_url} contestó {status} al preguntarle por sus proveedores"
            )
        ),
        FetchError::Api(message) => {
            anyhow!(
                "{}",
                tx!(
                    "the server {server_url} returned an error: {message}",
                    "el servidor {server_url} devolvió un error: {message}"
                )
            )
        }
        FetchError::Transport(message) => {
            anyhow!(
                "{}",
                tx!(
                    "could not talk to the server {server_url}: {message}",
                    "no se pudo hablar con el servidor {server_url}: {message}"
                )
            )
        }
    }
}

/// A pair the server cannot run: named here, before the agent exists, so the
/// launcher reads it instead of watching the first turn die.
fn server_pair_error(error: server_agent::PairError) -> anyhow::Error {
    use server_agent::PairError;
    match error {
        PairError::UnknownProvider {
            provider_id,
            available,
        } => anyhow!(
            "{}",
            tx!(
                "the server has no provider \"{provider_id}\". Available: {}",
                "el servidor no tiene el proveedor «{provider_id}». Disponibles: {}",
                if available.is_empty() {
                    pick("none", "ninguno").to_string()
                } else {
                    available.join(", ")
                }
            )
        ),
        PairError::NoModel { provider_id } => anyhow!(
            "{}",
            tx!(
                "the server's provider \"{provider_id}\" declares no model: pass --model",
                "el proveedor «{provider_id}» del servidor no declara ningún modelo: pasa --model"
            )
        ),
        PairError::NoPair => anyhow!(
            "no se nombró proveedor ni modelo y el servidor no elige por ti: pasa --provider y --model \
             / no provider and no model were named and the server does not choose for you: pass \
             --provider and --model"
        ),
        PairError::UnknownModel { model, candidates } => anyhow!(
            "ningún proveedor del servidor anuncia «{model}»{}: pasa --provider / no provider on the \
             server announces «{model}»{}: pass --provider",
            if candidates.is_empty() {
                String::new()
            } else {
                format!(" (lo anuncian: {})", candidates.join(", "))
            },
            if candidates.is_empty() {
                String::new()
            } else {
                format!(" (announced by: {})", candidates.join(", "))
            }
        ),
    }
}

fn agent_context_window(_spec: &LaunchSpec) -> usize {
    // Only for a model nobody knows the window of (`ResolvedProvider::
    // context_window` is `None`). Nothing resolves it later: this number is
    // the window the agent works in, so it must not stand in for a known one.
    //
    // The same 32k floor the bar and the server use, not a 128k of its own: an
    // agent whose window its own header reports as 32.8k compacts at 29.5k, and
    // a sub-agent believing 128k would run three turns further before doing it.
    blazer_common::llm::DEFAULT_CONTEXT_WINDOW_TOKENS as usize
}

fn summarize_args(tool: &str, args: &Value) -> String {
    for key in ["command", "path", "file_path", "pattern", "query", "prompt"] {
        if let Some(value) = args.get(key).and_then(Value::as_str) {
            return format!("{tool}: {}", short_text(value));
        }
    }
    short_text(&args.to_string())
}

fn short_text(text: &str) -> String {
    let single = text.replace('\n', " ");
    let trimmed = single.trim();
    if trimmed.chars().count() <= 240 {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(240).collect();
        format!("{prefix}…")
    }
}

/// The conversation an agent left in its session store, as trace lines.
///
/// The session file is the complete record of a run; the trace and a record
/// keep only its tail. Reading it back gives `agent_read` the whole
/// conversation of an agent that finished before this process started —
/// what the person asked and what the model answered, with one line per tool
/// call — under the line numbers `1..n`, in the order the file wrote them.
///
/// Kinds are the ones the live trace uses where they exist (`text` for the
/// model's prose, `tool_finished` for a call, `error` for a failed turn).
/// Written by a person is `user`: no other line kind says who spoke, and a
/// reader that mixes the two is reading a conversation with one voice.
fn transcript_lines(sessions_dir: &Path, session_id: &str, agent: &str) -> Vec<TraceRecord> {
    let path = blazer_core::session::session_file_path(sessions_dir, session_id);
    let Ok(entries) = blazer_core::session::load_entries_from_path(&path) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for entry in entries {
        let (kind, tool, text, ts) = match entry {
            blazer_core::session::SessionEntry::User { content, ts, .. } => {
                ("user", None, content, ts)
            }
            blazer_core::session::SessionEntry::Assistant { content, ts, .. } => {
                ("text", None, content, ts)
            }
            blazer_core::session::SessionEntry::ToolCall {
                name, result, ts, ..
            } => ("tool_finished", Some(name), result, ts),
            blazer_core::session::SessionEntry::TurnFailed { message, ts } => {
                ("error", None, message, ts)
            }
            // Everything else is bookkeeping: usage, the wire copy of the
            // turn, skills, markers. A conversation is what was said.
            _ => continue,
        };
        let seq = lines.len() as u64 + 1;
        lines.push(TraceRecord {
            agent: agent.to_string(),
            seq,
            ts,
            kind: kind.to_string(),
            tool,
            text: short_text(&text),
        });
    }
    lines
}

fn notice_line(message: &AgentMessage) -> Option<String> {
    match message {
        AgentMessage::Compacting => Some(pick("compacting…", "compactando…").to_string()),
        AgentMessage::Compacted {
            messages_compacted, ..
        } => Some(tx!(
            "session compacted ({messages_compacted} messages)",
            "sesión compactada ({messages_compacted} mensajes)"
        )),
        AgentMessage::ToolCallPending { name } => {
            Some(tx!("preparing {name}", "preparando {name}"))
        }
        // The loop is asking again by itself: without this line an agent that
        // goes quiet for another first-byte allowance reads as hung (18-11).
        AgentMessage::ProviderStallRetry {
            waited_secs,
            attempt,
            of,
        } => Some(match waited_secs {
            Some(secs) => tx!(
                "the provider did not answer within {}; retry {attempt} of {of}",
                "el proveedor no respondió en {}; reintento {attempt} de {of}",
                blazer_common::stream_guard::describe_duration(std::time::Duration::from_secs(
                    *secs
                ))
            ),
            None => tx!(
                "the provider did not answer; retry {attempt} of {of}",
                "el proveedor no respondió; reintento {attempt} de {of}"
            ),
        }),
        AgentMessage::ProviderWait { waited_secs } => Some(tx!(
            "waiting for the provider: {waited_secs} s",
            "esperando al proveedor: {waited_secs} s"
        )),
        AgentMessage::UsageWindows(_) => None,
        _ => None,
    }
}

fn note_touched_paths(slot: &mut AgentSlot, tool: &str, args: &Value) {
    let writes = matches!(
        tool,
        "write_file"
            | "edit_file"
            | "notebook_edit"
            | "move_file"
            | "copy_file"
            | "apply_patch"
    );
    for key in [
        "path",
        "file_path",
        "source",
        "destination",
        "old_path",
        "new_path",
    ] {
        if let Some(value) = args.get(key).and_then(Value::as_str) {
            let Some(absolute) = local_path_from(&slot.spec.cwd, value, cfg!(windows)) else {
                continue;
            };
            let shown = absolute.to_string_lossy().to_string();
            if !is_inside(&slot.spec.cwd, &absolute) {
                if !slot.touched_paths.contains(&shown) {
                    slot.touched_paths.push(shown.clone());
                }
            }
            if writes && !slot.write_paths.contains(&shown) {
                slot.write_paths.push(shown);
            }
        }
    }
}

/// The absolute local path a tool argument names, or `None` when it names none.
///
/// A path rooted without a drive letter (`/root/.blazer/tmp/web_fetch/x.md`)
/// is another machine's on Windows: joining it onto the folder slid it under
/// the folder's own drive, so the report listed the server's file as a local
/// one (17-11). Unix has no drive letters and such a path is simply absolute.
fn local_path_from(cwd: &Path, raw: &str, windows: bool) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let path = Path::new(raw);
    if !windows {
        return Some(if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        });
    }
    // The Windows rules, spelled out as text so they can be exercised anywhere.
    let text = raw.replace('\\', "/");
    let has_drive = text.len() >= 2
        && text.as_bytes()[1] == b':'
        && text.as_bytes()[0].is_ascii_alphabetic();
    if has_drive || text.starts_with("//") {
        Some(path.to_path_buf())
    } else if text.starts_with('/') {
        None
    } else {
        Some(cwd.join(path))
    }
}

/// `path` reduced to what two spellings of the same path always share:
/// separators, the drive letter's case, a `\\?\` verbatim prefix, `.` and
/// `..` and a trailing separator stop mattering. `windows` also folds case,
/// because that filesystem does.
fn path_key(path: &str, windows: bool) -> String {
    let mut text = path.trim().to_string();
    if windows {
        // `canonicalize` answers with a verbatim path (`\\?\D:\…`) while tool
        // arguments arrive plain (`D:\…`).
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            text = format!(r"\\{rest}");
        } else if let Some(rest) = text
            .strip_prefix(r"\\?\")
            .or_else(|| text.strip_prefix(r"\\.\"))
        {
            text = rest.to_string();
        }
    }

    let rooted = text.starts_with('/') || text.starts_with('\\');
    let mut segments: Vec<&str> = Vec::new();
    for segment in text.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    let mut key = String::new();
    if rooted {
        key.push('/');
    }
    key.push_str(&segments.join("/"));
    if windows {
        key = key.to_lowercase();
    }
    key
}

/// Whether `path` is `root` or lies below it.
fn path_is_under(root: &Path, path: &Path, windows: bool) -> bool {
    let root = path_key(&root.to_string_lossy(), windows);
    if root.is_empty() {
        return false;
    }
    let path = path_key(&path.to_string_lossy(), windows);
    let prefix = if root.ends_with('/') {
        root.clone()
    } else {
        format!("{root}/")
    };
    path == root || path.starts_with(&prefix)
}

fn is_inside(root: &Path, path: &Path) -> bool {
    let windows = cfg!(windows);
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    path_is_under(&root, &path, windows)
}

/// The notice the person launching a headless agent reads when another live
/// session shares its git worktree (encargo 272). Bilingual, like the host's
/// other answers: the host has no language of its own.
fn shared_folder_notice(sharers: &[blazer_core::shared_folder::Sharer]) -> String {
    let names = sharers
        .iter()
        .map(|sharer| sharer.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "otra sesión viva trabaja en esta misma carpeta de git: {names}. \
         puede haber cambios que no son suyos / \
         another live session is working in this same git folder: {names}. \
         there may be changes that are not yours"
    )
}

fn build_report(slot: &AgentSlot, spec: &LaunchSpec) -> RunReport {
    let (changed, diff) = git_changes(&spec.cwd);
    let mut changed_files = changed;
    for path in &slot.write_paths {
        if !changed_files.contains(path) {
            changed_files.push(path.clone());
        }
    }
    RunReport {
        response: slot.final_response.trim().to_string(),
        changed_files,
        diff_stat: diff,
        outside_paths: slot.touched_paths.clone(),
        permissions: slot.permissions.clone(),
        questions: slot.questions.clone(),
        cost_usd: slot.summary.cost_usd,
        input_tokens: slot.summary.input_tokens,
        output_tokens: slot.summary.output_tokens,
        stop_reason: slot
            .forced_stop
            .as_ref()
            .map(|stop| stop_status(stop).to_string()),
        error: slot.error.clone(),
        // Encargo 272: the report says where the work lives, when the agent
        // was given a worktree of its own.
        worktree: slot.summary.worktree.clone(),
    }
}

/// What the day has cost, from the spending ledger every program fills: the
/// sum of the calls somebody could price, and how many nobody could (an
/// unpriced call is not a zero — it is a hole in the total). `None` when the
/// ledger is off (tests, a program that never turned it on): a `0.00` there
/// would claim nothing was spent.
///
/// The day is the LOCAL one (encargo 277): the ledger stamps every entry in
/// UTC and names its files by UTC day, so the read starts a day before the
/// local midnight and each entry counts on the day it has in the reader's
/// zone — the same filter `/cost` uses. Cutting at the UTC day shows
/// yesterday's figure between midnight and 1 AM in Spain.
fn spend_today(ledger: Option<&blazer_common::ledger::Ledger>) -> (Option<f64>, u64) {
    spend_today_in_zone(ledger, chrono::Local::now(), &chrono::Local)
}

/// [`spend_today`] with the clock and the zone as parameters, so a test can
/// fix both instead of depending on the machine's.
pub(crate) fn spend_today_in_zone<Tz: chrono::TimeZone>(
    ledger: Option<&blazer_common::ledger::Ledger>,
    now: chrono::DateTime<Tz>,
    zone: &Tz,
) -> (Option<f64>, u64)
where
    Tz::Offset: std::fmt::Display,
{
    let Some(ledger) = ledger else {
        return (None, 0);
    };
    // One day of UTC margin before the local day: an entry stamped on the
    // UTC evening can already be today locally, and one stamped early on the
    // UTC day can still be yesterday locally.
    let wide = ledger.read_since(
        &blazer_common::ledger::Period::Today.read_start_day(now.date_naive()),
    );
    let mut total = 0.0;
    let mut unpriced = 0;
    for entry in blazer_common::ledger::entries_in_period_in_zone(
        &wide,
        blazer_common::ledger::Period::Today,
        now,
        zone,
    ) {
        match entry.cost_usd {
            Some(cost) => total += cost,
            None => unpriced += 1,
        }
    }
    (Some(total), unpriced)
}

fn git_changes(cwd: &Path) -> (Vec<String>, Option<String>) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["status", "--porcelain"])
        .output();
    let changed = match status {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| {
                let path = line.get(3..)?.trim();
                if path.is_empty() {
                    return None;
                }
                Some(
                    path.rsplit(" -> ")
                        .next()
                        .unwrap_or(path)
                        .trim_matches('"')
                        .to_string(),
                )
            })
            .collect(),
        _ => Vec::new(),
    };
    let diff = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["diff", "--stat", "--no-color"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|text| !text.is_empty());
    (changed, diff)
}

// =============================================================================
// Socket transport
// =============================================================================

pub trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncStream for T {}

pub struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    name: String,
    /// The pipe instance waiting for the next client. There is always one:
    /// it is created in `bind` and replaced in `accept` *before* the connected
    /// one is handed over. Creating it inside `accept` left the pipe with no
    /// listening instance while a client was being served — and with none at
    /// all whenever the serve loop dropped a pending `accept` — so a client
    /// arriving then got ERROR_PIPE_BUSY (231) or "not found" (17-11, Windows).
    #[cfg(windows)]
    next: tokio::sync::Mutex<tokio::net::windows::named_pipe::NamedPipeServer>,
}

impl Listener {
    pub fn bind(paths: &RuntimePaths) -> Result<Self> {
        std::fs::create_dir_all(&paths.dir)?;
        Self::bind_at(&paths.address())
    }

    /// Listen at an address of this machine: a socket path on Unix, a pipe name
    /// on Windows.
    pub(crate) fn bind_at(address: &str) -> Result<Self> {
        #[cfg(unix)]
        {
            let path = PathBuf::from(address);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).with_context(|| {
                    tx!(
                        "could not create the socket folder at {}",
                        "no pude crear la carpeta del socket en {}",
                        parent.display()
                    )
                })?;
            }
            // A socket left by a host that died is not a live host. Removing
            // it is what lets the next `blazer run` start one.
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            let inner = tokio::net::UnixListener::bind(&path).with_context(|| {
                tx!(
                    "could not listen on {} ({} bytes; a Unix socket does not go past ~108)",
                    "no se pudo escuchar en {} ({} bytes; un socket Unix no pasa de ~108)",
                    path.display(),
                    path.as_os_str().len()
                )
            })?;
            Ok(Self { inner, path })
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            let name = address.to_string();
            let first = ServerOptions::new()
                .first_pipe_instance(false)
                .create(&name)
                .with_context(|| tx!("could not create the pipe {name}", "no se pudo crear la tubería {name}"))?;
            Ok(Self {
                name,
                next: tokio::sync::Mutex::new(first),
            })
        }
    }

    /// Cancel-safe: the serve loop drops this future every time it looks at
    /// whether to leave. On Windows the waiting instance stays in `next`
    /// across that, so the pipe never stops existing while the host is up.
    pub async fn accept(&self) -> Result<Box<dyn AsyncStream>> {
        #[cfg(unix)]
        {
            let (stream, _) = self.inner.accept().await?;
            Ok(Box::new(stream))
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            let mut next = self.next.lock().await;
            next.connect().await?;
            // The replacement listens before the connected instance leaves, so
            // a client arriving while this one is served finds a free instance.
            let fresh = ServerOptions::new()
                .first_pipe_instance(false)
                .create(&self.name)?;
            let connected = std::mem::replace(&mut *next, fresh);
            Ok(Box::new(connected))
        }
    }
}

#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The name of the agents pipe on Windows: `\\.\pipe\blazer-agents-<user>-<hash>`.
///
/// Windows has one flat namespace for named pipes and no folders in it, so the
/// folder a host serves has to be part of the name: without it two hosts with
/// different `BLAZER_AGENTS_DIR` — two checkouts, two profiles, a second host
/// for another project — bind the same pipe, and a client of one talks to the
/// other. The folder enters as the same hash the Unix socket path uses, so one
/// folder is one name on both platforms; the user stays in front of it for a
/// person reading `\\.\pipe` in Process Explorer.
#[cfg(any(windows, test))]
fn windows_pipe_name(dir: &Path) -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "default".into());
    format!(
        r"\\.\pipe\blazer-agents-{user}-{:016x}",
        folder_hash(dir)
    )
}

pub async fn connect(paths: &RuntimePaths) -> Result<Box<dyn AsyncStream>> {
    Ok(connect_at(&paths.address()).await?)
}

/// Connect to an address [`Listener::bind_at`] listens on.
///
/// The error is the system's own, because what it says matters to the caller:
/// nobody listening there is not the same as somebody who did not answer.
pub(crate) async fn connect_at(address: &str) -> std::io::Result<Box<dyn AsyncStream>> {
    #[cfg(unix)]
    {
        let stream = tokio::net::UnixStream::connect(address).await?;
        Ok(Box::new(stream))
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        let name = address;
        // Every instance can be busy for a moment (another client connected
        // just now); Windows says so with ERROR_PIPE_BUSY and the documented
        // answer is to try again shortly. Anything else is the real error.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match ClientOptions::new().open(name) {
                Ok(stream) => return Ok(Box::new(stream)),
                Err(error)
                    if pipe_busy(&error) && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// ERROR_PIPE_BUSY: the pipe exists but none of its instances is free.
#[cfg(any(windows, test))]
fn pipe_busy(error: &std::io::Error) -> bool {
    const ERROR_PIPE_BUSY: i32 = 231;
    error.raw_os_error() == Some(ERROR_PIPE_BUSY)
}

pub(crate) async fn read_request_line(stream: &mut dyn AsyncStream) -> Result<Option<String>> {
    let mut bytes = Vec::new();
    let mut one = [0u8; 1];
    loop {
        let read = stream.read(&mut one).await?;
        if read == 0 {
            return Ok(if bytes.is_empty() {
                None
            } else {
                Some(String::from_utf8_lossy(&bytes).to_string())
            });
        }
        if one[0] == b'\n' {
            return Ok(Some(String::from_utf8_lossy(&bytes).to_string()));
        }
        bytes.push(one[0]);
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(anyhow!(
                "{}",
                tx!("request too large", "petición demasiado grande")
            ));
        }
    }
}

pub(crate) async fn write_json<W: AsyncWrite + Unpin + ?Sized>(
    stream: &mut W,
    value: &impl Serialize,
) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    stream.write_all(&line).await?;
    stream.flush().await?;
    Ok(())
}

/// The `error` line a refusal becomes: the sentence for the person and, when
/// it has one, the word the Deck branches on.
fn error_response(refusal: Refusal) -> Response {
    Response::Error {
        code: refusal.code,
        message: refusal.message,
    }
}

/// What a state line is about: the status, the step the agent is on, the
/// request it waits for, whether it is still queued, and whether it is the
/// session on screen. One of these changing is a line for the client; a report
/// or a counter changing is not.
type StateKey = (String, Option<String>, Option<String>, bool, bool);

fn state_key(agent: &AgentSummary) -> StateKey {
    (
        agent.status.clone(),
        agent.current.clone(),
        agent
            .pending
            .as_ref()
            .map(|pending| format!("{} {}", pending.kind, pending.id)),
        agent.queued,
        agent.focused,
    )
}

/// Write one `state` line, unless the client already has this exact state.
async fn write_state<W: AsyncWrite + Unpin + ?Sized>(
    stream: &mut W,
    sent: &mut HashMap<String, StateKey>,
    agent: AgentSummary,
) -> Result<()> {
    let key = state_key(&agent);
    if sent.get(&agent.name) == Some(&key) {
        return Ok(());
    }
    sent.insert(agent.name.clone(), key);
    write_json(stream, &Response::State { agent }).await
}

/// One order on the wire: the credential the host left, and the request.
async fn write_order(
    stream: &mut dyn AsyncStream,
    paths: &RuntimePaths,
    request: &Request,
) -> Result<()> {
    let order = Order {
        token: paths.read_token()?,
        request: request.clone(),
    };
    write_json(stream, &order).await
}

/// Send one more request line on a connection that is already open: a watch
/// confirming the stops it showed.
pub async fn send_line(stream: &mut dyn AsyncStream,
    paths: &RuntimePaths,
    request: &Request,
) -> Result<()> {
    write_order(stream, paths, request).await
}

/// The host closed the connection before answering. Its own type so the
/// caller can tell "the host left" — worth another try on a new one — from
/// "the host said no", which a retry would only repeat.
#[derive(Debug)]
struct HostWentAway;

impl std::fmt::Display for HostWentAway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            pick(
                "the agents host closed the connection",
                "el anfitrión cerró la conexión"
            )
        )
    }
}

impl std::error::Error for HostWentAway {}

async fn read_response(stream: &mut dyn AsyncStream) -> Result<Response> {
    let line = read_request_line(stream)
        .await?
        .ok_or_else(|| anyhow!(HostWentAway))?;
    Ok(serde_json::from_str(&line)?)
}

/// Whether this error means the host went away before answering: the process
/// ended (a clean end of stream or a reset), or its socket is not there.
fn host_went_away(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind;
    error.chain().any(|cause| {
        cause.is::<HostWentAway>()
            || cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| {
                    matches!(
                        error.kind(),
                        ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionRefused
                            | ErrorKind::ConnectionAborted
                            | ErrorKind::BrokenPipe
                            | ErrorKind::UnexpectedEof
                            | ErrorKind::NotFound
                    )
                })
    })
}

/// The right to be THE host of a folder. The system lets go of it when the
/// process ends, however it ends.
pub struct HostClaim {
    _file: std::fs::File,
}

/// Take the host's place in `paths`, or `None` when another one is serving.
///
/// It has to come before the records are read and before the socket is bound:
/// both assume the previous host is dead. Three `blazer run` at once each
/// started a host, and every one took the socket of the one before and wrote
/// its working agents down as crashed (30-12): the caller heard «crashed»
/// while the agent went on working and spending.
pub async fn claim_host(paths: &RuntimePaths) -> Result<Option<HostClaim>> {
    std::fs::create_dir_all(&paths.dir)?;
    let path = paths.dir.join("host.lock");
    // Long enough for a host that is leaving: it closes its socket first and
    // lets go of the lock last.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .with_context(|| tx!("could not open {}", "no pude abrir {}", path.display()))?;
        let free = match file.try_lock() {
            Ok(()) => true,
            Err(std::fs::TryLockError::WouldBlock) => false,
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(error)
                    .with_context(|| tx!("could not close {}", "no pude cerrar {}", path.display()))
            }
        };
        // Asked with the lock in hand too: a host from before the lock existed
        // holds none, and it is just as alive.
        if connect(paths).await.is_ok() {
            return Ok(None);
        }
        if free {
            return Ok(Some(HostClaim { _file: file }));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(anyhow!(
                "{}",
                tx!(
                    "another agents host holds {} and does not answer",
                    "otro anfitrión de agentes tiene {} y no contesta",
                    paths.dir.display()
                )
            ));
        }
        drop(file);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Connect to the host, starting one if there is none.
pub async fn ensure_host(paths: &RuntimePaths) -> Result<()> {
    if connect(paths).await.is_ok() {
        return Ok(());
    }
    let systemd_user = systemd_user_available();
    spawn_host(paths, systemd_user)?;
    if wait_for_host(paths, Duration::from_secs(if systemd_user { 4 } else { 8 })).await {
        return Ok(());
    }
    // A user manager that would not start the scope must not leave the person
    // without a host: start it the plain way, as before.
    if systemd_user {
        spawn_host(paths, false)?;
        if wait_for_host(paths, Duration::from_secs(8)).await {
            return Ok(());
        }
    }
    Err(anyhow!(host_start_error(paths)))
}

async fn wait_for_host(paths: &RuntimePaths, within: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    while tokio::time::Instant::now() < deadline {
        if connect(paths).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// What to say when nothing answered: the folder, the socket that should have
/// appeared under it, and the daemon's own last words. «no pude arrancar el
/// anfitrión» alone left the person with nothing to act on.
fn host_start_error(paths: &RuntimePaths) -> String {
    let mut message = tx!(
        "could not start the agents host in {} (socket {})",
        "no pude arrancar el anfitrión de agentes en {} (socket {})",
        paths.dir.display(),
        paths.socket_path().display()
    );
    let log = paths.dir.join("host.log");
    if let Ok(text) = std::fs::read_to_string(&log) {
        let tail: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .rev()
            .take(3)
            .collect();
        if !tail.is_empty() {
            let tail = tail.into_iter().rev().collect::<Vec<_>>().join(" | ");
            message.push_str(&format!(": {tail}"));
        }
    }
    message
}

/// The program and arguments that start the host daemon.
///
/// With a systemd user manager, the daemon starts in a scope of its own
/// (`systemd-run --user --scope`). `setsid` alone is not enough: the daemon
/// stays in the cgroup of whatever launched the first agent, and when that
/// cgroup is stopped — restarting the editor the calling agent lives in, which
/// is a systemd scope — systemd kills every process in it, the host and its
/// agents included (seen 15-11: restarting VS Code crashed a running agent).
fn host_launch_command(exe: &Path, systemd_user: bool) -> (std::ffi::OsString, Vec<std::ffi::OsString>) {
    let daemon: Vec<std::ffi::OsString> = ["agents", "serve", "--daemon"]
        .iter()
        .map(std::ffi::OsString::from)
        .collect();
    if systemd_user {
        let mut args: Vec<std::ffi::OsString> = [
            "--user",
            "--scope",
            "--collect",
            "--quiet",
            "--description=Blazer agents host",
        ]
        .iter()
        .map(std::ffi::OsString::from)
        .collect();
        args.push(exe.as_os_str().to_owned());
        args.extend(daemon);
        ("systemd-run".into(), args)
    } else {
        (exe.as_os_str().to_owned(), daemon)
    }
}

/// True when a systemd user manager answers here and `systemd-run` exists.
fn systemd_user_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        let manager = std::env::var_os("XDG_RUNTIME_DIR")
            .map(|dir| Path::new(&dir).join("systemd").join("private").exists())
            .unwrap_or(false);
        let tool = std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| dir.join("systemd-run").is_file())
        });
        manager && tool
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// The binary to start the daemon with. After an update replaced the file a
/// long-lived client (`blazer mcp`, kept open by an editor) was started from,
/// Linux names its own executable `<path> (deleted)`, which cannot be run. The
/// new binary at the same path is the right one to start: seen 15-11, every
/// MCP call failed with «No such file or directory» after an install.
fn launchable_exe(exe: PathBuf) -> PathBuf {
    let text = exe.to_string_lossy();
    if let Some(original) = text.strip_suffix(" (deleted)") {
        let original = PathBuf::from(original);
        if original.is_file() {
            return original;
        }
    }
    exe
}

fn spawn_host(paths: &RuntimePaths, systemd_user: bool) -> Result<()> {
    let exe = launchable_exe(std::env::current_exe()?);
    let (program, args) = host_launch_command(&exe, systemd_user);
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .env("BLAZER_AGENTS_DIR", &paths.dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        // The daemon's own words go to a log the failure can quote: with the
        // output discarded, a socket it could not bind explained nothing.
        .stderr(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(paths.dir.join("host.log"))
                .map(std::process::Stdio::from)
                .unwrap_or_else(|_| std::process::Stdio::null()),
        );
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Detach from the terminal's session so closing the window that
        // launched the first agent does not take the host (and its agents)
        // with it.
        unsafe {
            command
                .as_std_mut()
                .pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
        }
    }
    command.spawn()?;
    Ok(())
}

/// Send one request and read one response. The host starts on first use.
/// Send one request and read its answer.
///
/// A host that is closing (it goes when nothing is left to serve) can cut a
/// connection right after taking a request, which reached the person as
/// «Connection reset by peer». When that happens the request is sent once more
/// — `ensure_host` starts a new host for it — but only if saying it twice
/// changes nothing. `Start`, `Send` and `Reply` are not in that group: the
/// first may already have an agent running, and the others would say a thing
/// or answer a request twice.
pub async fn request(paths: &RuntimePaths, req: &Request) -> Result<Response> {
    let repeatable = !matches!(
        req,
        Request::Start { .. } | Request::Send { .. } | Request::Reply { .. }
    );
    let mut attempts = 0;
    loop {
        attempts += 1;
        match send_request(paths, req).await {
            Ok(response) => return Ok(response),
            Err(error) if attempts == 1 && repeatable && host_went_away(&error) => continue,
            Err(error) => return Err(error),
        }
    }
}

async fn send_request(paths: &RuntimePaths, req: &Request) -> Result<Response> {
    ensure_host(paths).await?;
    let mut stream = connect(paths).await?;
    write_order(&mut *stream, paths, req).await?;
    read_response(&mut *stream).await
}

/// Connect for a streaming request (`watch`). Returns the open stream after
/// writing it. Opening it is retried once on the same terms as `request`: a
/// watch that never said anything took nothing.
pub async fn stream_request(
    paths: &RuntimePaths,
    req: &Request,
) -> Result<Box<dyn AsyncStream>> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        match open_stream(paths, req).await {
            Ok(stream) => return Ok(stream),
            Err(error) if attempts == 1 && host_went_away(&error) => continue,
            Err(error) => return Err(error),
        }
    }
}

async fn open_stream(
    paths: &RuntimePaths,
    req: &Request,
) -> Result<Box<dyn AsyncStream>> {
    ensure_host(paths).await?;
    let mut stream = connect(paths).await?;
    write_order(&mut *stream, paths, req).await?;
    Ok(stream)
}

/// Read one streamed response line.
pub async fn next_response(stream: &mut dyn AsyncStream) -> Result<Option<Response>> {
    match read_request_line(stream).await? {
        Some(line) if line.trim().is_empty() => Ok(None),
        Some(line) => Ok(Some(serde_json::from_str(&line)?)),
        None => Ok(None),
    }
}

/// Open a publisher connection to a host that is already there.
///
/// Never starts one: the TUI keeps its own processes to itself, and a host
/// that is not running means only that no Deck is watching yet. Connect again
/// later.
pub async fn publish(paths: &RuntimePaths, publisher: &str) -> Result<Box<dyn AsyncStream>> {
    let mut stream = connect(paths).await?;
    write_order(
        &mut *stream,
        paths,
        &Request::Publish {
            publisher: publisher.to_string(),
        },
    )
    .await?;
    Ok(stream)
}

/// Write one line on a publisher connection.
///
/// Test-only: the host writes its own lines through `write_json` inside the
/// connection loop.
#[cfg(test)]
pub async fn send_publisher_line(
    stream: &mut dyn AsyncStream,
    line: &PublisherLine,
) -> Result<()> {
    write_json(stream, line).await
}

/// One line the host writes down a publisher connection.
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum HostLine {
    /// An answer: the `ok` to `publish`, and a `state` whose summary carries
    /// the name the host really gave a session it renamed.
    Response(Response),
    /// An order for one of the published sessions.
    Command(PublisherCommand),
}

/// Read one line from a publisher connection, whichever of the two kinds the
/// host wrote.
pub async fn next_host_line(stream: &mut dyn AsyncStream) -> Result<Option<HostLine>> {
    let Some(line) = read_request_line(stream).await? else {
        return Ok(None);
    };
    if line.trim().is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(&line)?;
    if value.get("type").and_then(Value::as_str) == Some("command") {
        Ok(Some(HostLine::Command(serde_json::from_value(value)?)))
    } else {
        Ok(Some(HostLine::Response(serde_json::from_value(value)?)))
    }
}

// =============================================================================
// Server
// =============================================================================

/// How long an idle host waits with no client before it closes.
const IDLE_GRACE: Duration = Duration::from_secs(2);

/// How long an order waits for the publisher that owns the session to say
/// what became of it. The publisher applies orders on its own event loop, so
/// this is generous on purpose: a slow answer is not the same as a lost one,
/// and the Deck's key can wait a few seconds better than it can show a lie.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

pub async fn serve(
    paths: RuntimePaths,
    host: Arc<Host>,
    shutdown: CancellationToken,
    exit_when_idle: bool,
) -> Result<()> {
    // The credential first: a host that is listening before it has a token
    // would refuse its own clients (or, worse, have nothing to refuse them
    // with). Its folder is closed to other users at the same time.
    let token = Arc::new(paths.write_token()?);
    let listener = Listener::bind(&paths)?;
    let clients = Arc::new(AtomicUsize::new(0));
    // When the last client left (or the host started). An idle host leaves
    // only after `IDLE_GRACE` without anyone: `ensure_host` connects once and
    // drops it before sending the real request, and a host that closed in
    // that gap left the request with no socket (17-11, Windows).
    let last_client = Arc::new(std::sync::Mutex::new(tokio::time::Instant::now()));
    let quiet_long_enough = {
        let last_client = Arc::clone(&last_client);
        move || {
            last_client
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .elapsed()
                >= IDLE_GRACE
        }
    };
    let idle = Arc::new(tokio::sync::Notify::new());
    // The connection tasks also notify when the last client leaves, but an
    // agent can finish while no client is connected: without this watchdog
    // the host would sit in `accept()` forever. It also closes the window
    // between `Start` inserting a running slot and the next client arriving.
    let watchdog = {
        let host = Arc::clone(&host);
        let clients = Arc::clone(&clients);
        let idle = Arc::clone(&idle);
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
                // Another session asked one of this host's agents to read
                // something while it was stopped.
                host.peer_wake_pump();
                if exit_when_idle && host.is_idle() && clients.load(Ordering::SeqCst) == 0 {
                    idle.notify_one();
                }
            }
        })
    };
    // The host may leave only after the watchdog has looked once: a host that
    // has just been started for the next client must not close before that
    // client can connect.
    let mut idle_seen = false;
    loop {
        // The decision to leave is taken here, outside the `select`, so the
        // socket can be closed before the host goes: a client that arrives at
        // that point is refused at once — and starts a new host — instead of
        // having its request reset by a host that is already exiting.
        if idle_seen
            && host.is_idle()
            && clients.load(Ordering::SeqCst) == 0
            && quiet_long_enough()
        {
            break;
        }
        let accepted = tokio::select! {
            _ = shutdown.cancelled() => break,
            // Something may have changed (`is_idle`, a client count): look
            // again from the top rather than accept one more connection.
            _ = idle.notified(), if exit_when_idle => {
                idle_seen = true;
                continue;
            }
            accepted = listener.accept() => accepted,
        };
        let stream = match accepted {
            Ok(stream) => stream,
            Err(error) => {
                if shutdown.is_cancelled() {
                    break;
                }
                tracing::warn!("agent host accept failed: {error}");
                continue;
            }
        };
        clients.fetch_add(1, Ordering::SeqCst);
        let host = Arc::clone(&host);
        let clients = Arc::clone(&clients);
        let idle = Arc::clone(&idle);
        let last_client = Arc::clone(&last_client);
        let connection_shutdown = shutdown.clone();
        let connection_token = Arc::clone(&token);
        tokio::spawn(async move {
            if let Err(error) =
                handle_connection(host.clone(), stream, connection_shutdown, connection_token).await
            {
                tracing::debug!("agent host connection ended: {error:#}");
            }
            *last_client
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = tokio::time::Instant::now();
            clients.fetch_sub(1, Ordering::SeqCst);
            if exit_when_idle && host.is_idle() && clients.load(Ordering::SeqCst) == 0 {
                // Nothing left to serve: signal the accept loop and let the
                // host die. The next `blazer run` starts a fresh one.
                // `notify_one` stores a permit for an accept loop that has not
                // armed its `notified()` yet.
                idle.notify_one();
            }
        });
    }
    // Nobody may connect to a host that is leaving: the socket goes first, and
    // only then does this process end.
    drop(listener);
    watchdog.abort();
    // A credential nobody can use: with the socket gone, the token would only
    // be a password to a host that is not there.
    let _ = std::fs::remove_file(paths.token_path());
    Ok(())
}

/// The one line every order travels in: the credential and the order.
///
/// The socket is local, and "local" is every process on the machine. Without a
/// credential, any of them could start agents that spend the person's keys
/// (26.2) — the file permissions alone were the whole control, and the code did
/// not even set those.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Order {
    pub token: String,
    pub request: Request,
}

async fn handle_connection(
    host: Arc<Host>,
    mut stream: Box<dyn AsyncStream>,
    shutdown: CancellationToken,
    token: Arc<String>,
) -> Result<()> {
    let line = match read_request_line(&mut *stream).await? {
        Some(line) => line,
        None => return Ok(()),
    };
    // Parsed in two steps: the credential decides whether the order is read at
    // all, and a caller that has it still gets a real parse error for a request
    // it wrote wrong.
    let value: serde_json::Value = serde_json::from_str(&line)?;
    let given = value
        .get("token")
        .and_then(|token| token.as_str())
        .unwrap_or_default();
    if !tokens_match(&token, given) {
        tracing::warn!("agent host refused an order that carried no valid credential");
        write_json(
            &mut *stream,
            &Response::Error {
                code: Some("unauthorized".to_string()),
                message: "cada orden tiene que llevar la credencial del anfitrión (el fichero \
                          `token` de su carpeta) / every order must carry the host's credential"
                    .to_string(),
            },
        )
        .await?;
        return Ok(());
    }
    let request: Request = serde_json::from_value(
        value
            .get("request")
            .cloned()
            .ok_or_else(|| {
                anyhow!(
                    "{}",
                    tx!(
                        "the order carries no request",
                        "la orden no trae su petición"
                    )
                )
            })?,
    )?;
    match request.clone() {
        Request::Start { cwd, .. } => {
            // A start the host refuses — a bad origin, a folder that is not
            // there — is answered, not dropped: a closed connection left the
            // reason nowhere the person could read it.
            let started = match LaunchSpec::from_request(&request) {
                Ok(spec) => match resolved_provider(&spec) {
                    Ok(resolved) => host.start_discovering(spec, resolved).await,
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            };
            match started {
                Ok((name, session_id, queued)) => {
                    // Encargo 272: the answer says the worktree the agent was
                    // given (when one was asked for) and warns the person when
                    // another live session shares the folder the agent works
                    // in — the worktree, when it has one, not the origin.
                    let (worktree, effective_cwd) = {
                        let state = host.lock();
                        match state.agents.get(&name) {
                            Some(slot) => {
                                (slot.summary.worktree.clone(), slot.summary.cwd.clone())
                            }
                            None => (None, cwd.clone()),
                        }
                    };
                    let notice = {
                        let sharers = host
                            .shared_folder_sharers(&session_id, Path::new(&effective_cwd))
                            .await;
                        (!sharers.is_empty()).then(|| shared_folder_notice(&sharers))
                    };
                    write_json(
                        &mut *stream,
                        &Response::Started {
                            name,
                            session_id,
                            queued,
                            worktree,
                            notice,
                        },
                    )
                    .await?
                }
                Err(error) => {
                    write_json(
                        &mut *stream,
                        &Response::Error {
                            code: None,
                            message: format!("{error:#}"),
                        },
                    )
                    .await?
                }
            }
        }
        Request::List => {
            let ledger = blazer_common::ledger::active();
            let (spend_today_usd, spend_today_unpriced) = spend_today(ledger.as_ref());
            let response = Response::Agents {
                agents: host.list(),
                max_concurrent: host.max_concurrent(),
                spend_today_usd,
                spend_today_unpriced,
            };
            write_json(&mut *stream, &response).await?;
        }
        Request::Profiles { cwd } => {
            let response = Response::Profiles {
                profiles: profile_summaries(cwd.as_deref().map(Path::new)),
            };
            write_json(&mut *stream, &response).await?;
        }
        Request::Show { name, since } => match host.show(&name, since) {
            Some((agent, events)) => {
                write_json(&mut *stream, &Response::Agent { agent, events }).await?
            }
            None => {
                write_json(
                    &mut *stream,
                    &Response::Error {
                        code: Some("not_found".into()),
                        message: tx!(
                            "there is no agent called \"{name}\"",
                            "no hay un agente llamado «{name}»"
                        ),
                    },
                )
                .await?
            }
        },
        Request::Watch {
            names,
            events,
            ack,
            states,
        } => {
            // Split the stream: the write half streams stops; the read half
            // notices the client leaving and, when it confirms what it shows,
            // carries its `AckStop` lines. Without the read half, a watch
            // handler with no further events parked forever in `recv()`, the
            // client count never fell, and the host never closed itself.
            let (mut reader, mut writer) = tokio::io::split(stream);
            // Subscribe before anything is read or answered: a line emitted
            // between the replay snapshot and the subscription would otherwise
            // be in neither and reach nobody.
            let mut rx = host.subscribe();
            write_json(&mut writer, &Response::Ok).await?;
            // A watch that asked for states hears first about the agents that
            // are already here, then about every change: a screen that shows
            // them never has to ask for `List` again.
            let mut states_sent: HashMap<String, StateKey> = HashMap::new();
            if states {
                for agent in host.state_summaries(&names) {
                    if write_state(&mut writer, &mut states_sent, agent).await.is_err() {
                        return Ok(());
                    }
                }
            }
            let mut seen = HashSet::new();
            // The queue is replayed, not emptied. A client that confirms takes
            // each stop out with `AckStop` once it has really shown it; one
            // built before confirmations existed takes it on a good write,
            // one at a time, so a stop behind it is not swallowed with it.
            for event in host.pending_stops(&names) {
                seen.insert(event.seq);
                let (agent, seq) = (event.agent.clone(), event.seq);
                write_json(&mut writer, &Response::Event { event }).await?;
                if !ack {
                    host.ack_stop(&agent, seq);
                }
            }
            if events {
                let replay: Vec<TraceRecord> = {
                    let state = host.lock();
                    let mut replay: Vec<TraceRecord> = Vec::new();
                    for slot in state.agents.values() {
                        if names.is_empty() || names.iter().any(|name| name == &slot.summary.name) {
                            replay.extend(slot.trace.iter().cloned());
                        }
                    }
                    replay.sort_by_key(|event| event.seq);
                    replay
                };
                for record in replay {
                    if seen.insert(record.seq) {
                        write_json(&mut writer, &Response::Trace { record }).await?;
                    }
                }
            }
            // What the client has sent after the request, kept across loop
            // turns: `read` is cancel-safe but a half line is not, so lines
            // are cut here rather than inside the `select!`.
            let mut incoming: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 512];
            loop {
                let event = tokio::select! {
                    _ = shutdown.cancelled() => break,
                    read = reader.read(&mut chunk) => {
                        let Ok(read) = read else { break };
                        if read == 0 {
                            break;
                        }
                        incoming.extend_from_slice(&chunk[..read]);
                        while let Some(end) = incoming.iter().position(|byte| *byte == b'\n') {
                            let line: Vec<u8> = incoming.drain(..=end).collect();
                            if let Ok(Request::AckStop { name, seq }) =
                                serde_json::from_slice::<Request>(&line)
                            {
                                host.ack_stop(&name, seq);
                            }
                        }
                        if incoming.len() > 64 * 1024 {
                            break;
                        }
                        continue;
                    }
                    event = rx.recv() => event,
                };
                let matches_names = |agent: &str| {
                    names.is_empty() || names.iter().any(|name| name == agent)
                };
                let event = match event {
                    Ok(event) => event,
                    // Fell behind the channel: a stop may be among what was
                    // skipped, and the queue still has it.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let mut broken = false;
                        for event in host.pending_stops(&names) {
                            if seen.insert(event.seq) {
                                let (agent, seq) = (event.agent.clone(), event.seq);
                                if write_json(&mut writer, &Response::Event { event }).await.is_err() {
                                    broken = true;
                                    break;
                                }
                                if !ack {
                                    host.ack_stop(&agent, seq);
                                }
                            }
                        }
                        if states {
                            for agent in host.state_summaries(&names) {
                                if write_state(&mut writer, &mut states_sent, agent)
                                    .await
                                    .is_err()
                                {
                                    broken = true;
                                    break;
                                }
                            }
                        }
                        if broken {
                            break;
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                match event {
                    HostEvent::Stop(event) if matches_names(&event.agent) && !seen.contains(&event.seq) => {
                        seen.insert(event.seq);
                        let agent = event.agent.clone();
                        let seq = event.seq;
                        if write_json(&mut writer, &Response::Event { event }).await.is_err() {
                            break;
                        }
                        if !ack {
                            host.ack_stop(&agent, seq);
                        }
                    }
                    HostEvent::Trace(record) if events && matches_names(&record.agent) => {
                        if seen.insert(record.seq) {
                            if write_json(&mut writer, &Response::Trace { record }).await.is_err() {
                                break;
                            }
                        }
                    }
                    HostEvent::State(agent) if states && matches_names(&agent.name) => {
                        if write_state(&mut writer, &mut states_sent, agent)
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        Request::Reply {
            name,
            id,
            decision,
            reason,
            answer,
        } => {
            // A published session's permission belongs to the surface that
            // asked it: the host forwards the answer and reports what it did
            // with it, which is how "already answered" comes back as a code.
            let response = if host.has_published(&name) {
                match host
                    .published_command(
                        &name,
                        CommandKind::Reply {
                            id,
                            decision,
                            reason,
                            answer,
                        },
                    )
                    .await
                {
                    Ok(response) => response,
                    Err(refusal) => error_response(refusal),
                }
            } else {
                match host.reply(&name, &id, &decision, reason, answer) {
                    Ok(()) => Response::Ack,
                    Err(refusal) => error_response(refusal),
                }
            };
            write_json(&mut *stream, &response).await?;
        }
        Request::Send {
            name,
            message,
            interrupt,
            mode,
        } => {
            let response = if host.has_published(&name) {
                // A published session is a conversation somebody has open in
                // their own terminal: the host only relays, and its words go
                // into that session's queue, never into a token of its own. The
                // surface that owns it is the one that interrupts, with its own
                // key, so an order that asks for one here is told the truth
                // instead of being answered with a promise nobody keeps.
                if interrupt {
                    error_response(Refusal::new(
                        "not_interruptible",
                        tx!(
                            "\"{name}\" is a session open in a terminal, not an agents host agent: the message goes into its queue and whoever has it in front interrupts it",
                            "«{name}» es una sesión abierta en una terminal, no un agente del anfitrión: el mensaje entra en su cola y lo interrumpe quien la tiene delante"
                        ),
                    ))
                } else {
                    match host
                        .published_command(&name, CommandKind::Send { message })
                        .await
                    {
                        Ok(response) => response,
                        Err(refusal) => error_response(refusal),
                    }
                }
            } else {
                match host.send_with_mode(&name, &message, interrupt, mode.as_deref()) {
                    Ok(delivery) => Response::Sent { delivery },
                    Err(refusal) => error_response(refusal),
                }
            };
            write_json(&mut *stream, &response).await?;
        }
        Request::Stop { name } => {
            let response = if host.has_published(&name) {
                match host.published_command(&name, CommandKind::Stop).await {
                    Ok(response) => response,
                    Err(refusal) => error_response(refusal),
                }
            } else {
                match host.stop(&name) {
                    Ok(()) => Response::Ack,
                    Err(refusal) => error_response(refusal),
                }
            };
            write_json(&mut *stream, &response).await?;
        }
        Request::Rename { name, new_name } => {
            let response = match host.rename(&name, &new_name) {
                Ok(name) => Response::Renamed { name },
                Err(refusal) => error_response(refusal),
            };
            write_json(&mut *stream, &response).await?;
        }
        Request::Focus { name } => {
            let response = if host.has_published(&name) {
                match host.published_command(&name, CommandKind::Focus).await {
                    Ok(response) => response,
                    Err(refusal) => error_response(refusal),
                }
            } else if host.lock().agents.contains_key(&name) {
                // The host's own agents have no screen of their own: the Deck
                // is what is looking at them.
                error_response(Refusal::new(
                    "not_focusable",
                    tx!(
                        "\"{name}\" was started by the agents host and has no screen to bring to the front",
                        "«{name}» lo lanzó el anfitrión y no tiene pantalla que traer al frente"
                    ),
                ))
            } else {
                error_response(Refusal::not_found(&name))
            };
            write_json(&mut *stream, &response).await?;
        }
        Request::SetModel {
            name,
            model,
            reasoning_effort,
        } => {
            let response = if host.has_published(&name) {
                match host
                    .published_command(
                        &name,
                        CommandKind::SetModel {
                            model,
                            reasoning_effort,
                        },
                    )
                    .await
                {
                    Ok(response) => response,
                    Err(refusal) => error_response(refusal),
                }
            } else if host.lock().agents.contains_key(&name) {
                // A hosted agent resolves its model when it starts. Changing
                // it here would be a different agent under the same name.
                error_response(Refusal::new(
                    "not_supported",
                    tx!(
                        "\"{name}\" was started by the agents host: its model is fixed when it is started",
                        "«{name}» lo lanzó el anfitrión: su modelo se fija al arrancarlo"
                    ),
                ))
            } else {
                error_response(Refusal::not_found(&name))
            };
            write_json(&mut *stream, &response).await?;
        }
        Request::Publish { publisher } => {
            // A publisher is a `watch` in reverse: the connection stays open,
            // orders go down it, and its sessions live only while it does.
            let (id, mut orders) = host.open_publisher(&publisher);
            let (mut reader, mut writer) = tokio::io::split(stream);
            let outcome =
                serve_publisher(&host, id, &mut reader, &mut writer, &mut orders, &shutdown).await;
            host.close_publisher(id);
            outcome?;
        }
        Request::NextStop { names, timeout_ms } => {
            // Without a timeout this waits for hours. A caller that went away
            // (its task stopped, its session closed) must not keep the host
            // up as a client until some agent stops.
            let (mut reader, mut writer) = tokio::io::split(stream);
            let wait = host.next_stop(&names, timeout_ms.map(Duration::from_millis));
            let event = tokio::select! {
                _ = shutdown.cancelled() => None,
                _ = async {
                    let mut byte = [0u8; 1];
                    let _ = reader.read(&mut byte).await;
                } => return Ok(()),
                event = wait => event,
            };
            let response = match event {
                Some(event) => Response::Event { event },
                None => Response::TimedOut,
            };
            write_json(&mut writer, &response).await?
        }
        Request::AckStop { name, seq } => {
            host.ack_stop(&name, seq);
            write_json(&mut *stream, &Response::Ack).await?
        }
        Request::Ping => write_json(&mut *stream, &Response::Ok).await?,
        Request::Shutdown => {
            host.stop_all();
            write_json(&mut *stream, &Response::Ack).await?;
            shutdown.cancel();
        }
    }
    Ok(())
}

/// The life of a publisher connection: `ok`, then its lines in and the orders
/// for its sessions out, until either side goes.
///
/// Kept out of `handle_connection` so every way out of here — a closed socket,
/// a refused write, the host shutting down — comes back through the one place
/// that tells the rest of the host its sessions are gone.
async fn serve_publisher<R, W>(
    host: &Arc<Host>,
    publisher: u64,
    reader: &mut R,
    writer: &mut W,
    orders: &mut mpsc::UnboundedReceiver<PublisherCommand>,
    shutdown: &CancellationToken,
) -> Result<()>
where
    R: AsyncRead + Unpin + ?Sized,
    W: AsyncWrite + Unpin + ?Sized,
{
    write_json(writer, &Response::Ok).await?;
    // Half a line survives a loop turn: `read` is cancel-safe, a cut line is
    // not, so lines are assembled here rather than inside the `select!`.
    let mut incoming: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return Ok(()),
            read = reader.read(&mut chunk) => {
                let read = match read {
                    Ok(0) | Err(_) => return Ok(()),
                    Ok(read) => read,
                };
                incoming.extend_from_slice(&chunk[..read]);
                while let Some(end) = incoming.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = incoming.drain(..=end).collect();
                    // A line the protocol does not have is not a reason to
                    // drop the publisher and every session with it.
                    let Ok(line) = serde_json::from_slice::<PublisherLine>(&line) else {
                        continue;
                    };
                    if let Some(answer) = host.publisher_line(publisher, line) {
                        write_json(writer, &answer).await?;
                    }
                }
                if incoming.len() > 64 * 1024 {
                    return Ok(());
                }
            }
            order = orders.recv() => match order {
                Some(order) => write_json(writer, &order).await?,
                None => return Ok(()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A start order with nothing on it but the folder and the origin: what
    /// `blazer run` and the MCP send.
    fn spec_in(cwd: &Path) -> LaunchSpec {
        LaunchSpec {
            worktree: None,
            prompt: "revisa el log".into(),
            cwd: cwd.to_path_buf(),
            model: None,
            provider: None,
            mode: "chat".into(),
            profile: None,
            connection: None,
            effort: None,
            name: None,
            max_cost: None,
            max_steps: None,
            origin: "cli".into(),
            wait_replies: false,
            coauthor: true,
            tools: Vec::new(),
        }
    }

    /// A mode nobody knows is refused at the door, with the names that do
    /// exist. Taking it as `auto` granted a permission nobody asked for.
    #[test]
    fn a_mode_that_does_not_exist_is_refused_with_the_valid_names() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().to_string();
        let start = |mode: &str| Request::Start {
            worktree: None,
            prompt: "hazlo".into(),
            cwd: cwd.clone(),
            model: Some("m".into()),
            provider: Some("p".into()),
            mode: Some(mode.into()),
            profile: None,
            connection: None,
            effort: None,
            name: None,
            max_cost: None,
            max_steps: None,
            origin: "mcp".into(),
            wait_replies: false,
            coauthor: true,
            tools: Vec::new(),
        };

        let refused = LaunchSpec::from_request(&start("autoo"))
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("autoo"),
            "the refusal names what it read: {refused}"
        );
        for mode in AGENT_PERMISSION_MODES {
            assert!(
                refused.contains(mode),
                "the refusal lists «{mode}»: {refused}"
            );
        }

        // The five the schema declares, and the two the map already knew.
        for mode in [
            "ask", "edit", "auto", "yolo", "plan", "chat", "default", "  AUTO ",
        ] {
            let spec = LaunchSpec::from_request(&start(mode))
                .unwrap_or_else(|error| panic!("«{mode}» must be accepted: {error}"));
            assert_eq!(spec.mode, mode.trim().to_lowercase());
        }
    }

    /// The person's `/cost` could not tell their own typing from the agents
    /// the MCP launched: both filed as `tui`. A host agent now books its calls
    /// under the surface that launched it (`mcp`), so the two zones show apart.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_agent_books_its_call_under_the_surface_that_launched_it() {
        let dir = tempfile::tempdir().unwrap();
        let ledger_dir = tempfile::tempdir().unwrap();
        // The host's agents bill into a book of this test's own, not the
        // process-wide one: with the global one active, another test whose
        // agent finished a call wrote its line here (`left: 2 right: 1`, seen
        // 02-12 — its `fake` provider is this test's too, so nothing could
        // tell them apart). Lote 180, punto 3.
        let host = Arc::new(
            Host::new(2)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime"))
                .with_state_dir(dir.path().join("runtime"))
                .with_ledger(blazer_common::ledger::Ledger::new(ledger_dir.path())),
        );
        // A call that reports no usage books nothing (`record_call` needs a
        // number), so this double says what a real provider says.
        let provider = ScriptedProvider::new(vec![vec![
            StreamEvent::Token {
                content: "listo".into(),
            },
            StreamEvent::Done {
                tokens_predicted: 10,
                tokens_evaluated: 100,
                duration_ms: 1,
                finish_reason: None,
            },
        ]]);
        let mut spec = spec(dir.path(), "de-la-mcp");
        spec.origin = "mcp".into();

        let (name, _, _) = host
            .start_with_test_provider(spec, provider, "fake", "fake-model")
            .unwrap();
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await;
        drop(host);
        assert!(stop.is_some(), "the agent finished");

        // Nobody else writes to this book, so every line in it is this agent's
        // and no filter is needed to say what it left.
        let entries = blazer_common::ledger::Ledger::new(ledger_dir.path()).read_all();
        assert_eq!(entries.len(), 1, "one call, one line: {entries:?}");
        assert_eq!(
            entries[0].surface, "mcp",
            "the zone is the surface that launched the agent"
        );
    }

    /// 30-11: a host agent carried the instructions but not the notes — no
    /// `memory_prompt`, no manifest — so a note saved in the TUI was invisible
    /// to it and `memory_save global` answered "not available". Same machine,
    /// same person: it loads what the TUI loads.
    #[test]
    fn a_host_agent_carries_this_machine_notes_in_its_prompt() {
        let home = crate::tui::test_env::HomeGuard::new();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).expect("create the project");
        let global = home.path().join(".blazer").join("memory");
        std::fs::create_dir_all(&global).expect("create the global folder");
        std::fs::write(
            global.join("aprendido.md"),
            "# Lo aprendido\n\nQue las notas llegan.\n",
        )
        .expect("write the note");

        let blocks = host_blocks(&spec_in(&project), None);

        assert!(
            blocks.memory_prompt.contains("aprendido.md"),
            "the notes of this machine are missing from the host's prompt:\n{}",
            blocks.memory_prompt
        );
        // One copy, from the memory block: asking for the base prompt with
        // memory inside is the double copy the TUI had.
        assert_eq!(
            blocks.system_prompt.matches("Lo aprendido").count(),
            0,
            "the base prompt must not carry the notes"
        );
    }

    /// The other half: what the tools resolve their scopes against.
    #[tokio::test]
    async fn a_host_agent_can_save_a_note_in_the_global_scope() {
        let home = crate::tui::test_env::HomeGuard::new();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).expect("create the project");

        let blocks = host_blocks(&spec_in(&project), None);
        let saved = blazer_core::tools::memory::memory_save(
            &serde_json::json!({
                "scope": "global",
                "path": "desde-el-anfitrion.md",
                "content": "# Desde el anfitrion\n\nGuardado sin pantalla.\n",
            }),
            Some(&blocks.host_manifest),
            None,
        )
        .await
        .expect("memory_save global must work for a host agent");

        let written = home
            .path()
            .join(".blazer")
            .join("memory")
            .join("desde-el-anfitrion.md");
        assert!(
            written.is_file(),
            "expected {}\nanswer was: {saved}",
            written.display()
        );
    }

    /// DA6, the half the host was missing: the project's memory on the server
    /// rides in the prompt of an agent started from the MCP too, exactly as it
    /// rides in the TUI's. A folder linked to a project and a connection in
    /// server mode are what make it reachable — the host passed `&[]` for the
    /// entries, so the person saw the notes of their project and the agent they
    /// launched to work on it did not.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_agent_sees_the_projects_memory_on_the_server() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("token-de-la-tui", SERVER_STATE_TEXT, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);
        store_server_token("token-de-la-tui");
        crate::folder_link::write_in(
            &blazer_core::blazer_workspaces_dir(),
            dir.path(),
            "simracing",
        )
        .expect("the folder is linked to the project");

        let host = host_with(dir.path());
        let (name, _, _) = host
            .start(server_spec(dir.path(), "di algo"))
            .expect("the server-mode agent starts");
        host.wait_stop(&[name], Some(Duration::from_secs(20)))
            .await
            .expect("the agent must stop");

        let calls = relay.chat_calls();
        let first = calls.first().expect("the agent called the relay");
        let sent = serde_json::to_string(&first.body).expect("the call is JSON");
        assert!(
            sent.contains("shared:decisiones.md"),
            "the project's memory is missing from the host's prompt: {sent}"
        );
    }

    /// The other half of the same block: what the memory tools resolve their
    /// scopes against. A note the block names has to be one `memory_read` can
    /// open, or the index advertises a file nobody can read.
    #[test]
    fn a_host_agent_gets_the_shared_scope_in_its_memory_manifest() {
        let home = crate::tui::test_env::HomeGuard::new();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).expect("create the project");
        let shared = HostSharedMemory {
            base_url: "http://127.0.0.1:9".into(),
            slug: "simracing".into(),
            entries: vec![blazer_common::agentsmd::RemoteMemoryEntry {
                scope: blazer_core::tools::memory::SHARED_SCOPE.to_string(),
                name: "decisiones.md".into(),
                title: Some("Decisiones del proyecto".into()),
                description: None,
            }],
        };

        let blocks = host_blocks(&spec_in(&project), Some(&shared));

        assert!(
            blocks.memory_prompt.contains("shared:decisiones.md"),
            "the block must name the note the way `memory_read` takes it:\n{}",
            blocks.memory_prompt
        );
        let manifest: serde_json::Value =
            serde_json::from_str(&blocks.host_manifest).expect("the manifest is JSON");
        assert_eq!(
            manifest["memory"]["remote"]["projectScope"],
            serde_json::json!("project:simracing"),
            "the tools cannot resolve `shared:` for a host agent: {manifest}"
        );
    }

    // 17-11, Windows: the report listed INFORME.md and other files inside the
    // agent's own folder as "outside", because the comparison did not
    // normalize separators, the drive's case or the `\\?\` prefix that
    // canonicalize answers with.
    #[test]
    fn files_inside_the_folder_are_inside_however_windows_spells_them() {
        let cwd = Path::new(r"D:\root\agente");
        for written in [
            r"D:\root\agente\INFORME.md",
            "D:/root/agente/INFORME.md",
            r"d:\ROOT\agente\INFORME.md",
            r"\\?\D:\root\agente\INFORME.md",
            r"D:\root\agente\.\INFORME.md",
        ] {
            let absolute = local_path_from(cwd, written, true).expect(written);
            assert!(path_is_under(cwd, &absolute, true), "{written}");
        }
        for outside in [
            r"D:\root\agente\..\otro\INFORME.md",
            r"D:\root\agente-old\informe.md",
        ] {
            let absolute = local_path_from(cwd, outside, true).expect(outside);
            assert!(!path_is_under(cwd, &absolute, true), "{outside}");
        }
    }

    // 17-11, Windows: `/root/.blazer/tmp/web_fetch/…md` — a server's path —
    // came out as `D:/root/.blazer/tmp/web_fetch/…md`, a file on the agent's
    // drive, because the path was joined onto the folder like a relative one.
    #[test]
    fn a_server_path_is_not_a_file_on_this_machine() {
        let cwd = Path::new(r"D:\root\agente");
        assert_eq!(
            local_path_from(cwd, "/root/.blazer/tmp/web_fetch/x.md", true),
            None
        );
        // Relative paths still resolve against the folder.
        let relative = local_path_from(cwd, r"dist\out.txt", true).expect("relative");
        assert_eq!(
            path_key(&relative.to_string_lossy(), true),
            path_key(r"D:\root\agente\dist\out.txt", true)
        );
        // On Unix a rooted path is this machine's, and the folder's own files
        // compare inside.
        let unix = local_path_from(Path::new("/home/j/agente"), "/home/j/agente/x.md", false);
        assert_eq!(unix, Some(PathBuf::from("/home/j/agente/x.md")));
        assert!(path_is_under(
            Path::new("/home/j/agente"),
            &PathBuf::from("/home/j/agente/x.md"),
            false
        ));
    }

    /// 04-12: the agents pipe followed the user and not the folder, so two
    /// hosts with different `BLAZER_AGENTS_DIR` — two checkouts, two profiles,
    /// a second `blazer agents serve` for another project — bound the same name
    /// and the second one's clients talked to the first. One folder is one
    /// pipe, the way one folder is one socket on Unix.
    #[test]
    fn one_agents_folder_is_one_pipe() {
        let a = Path::new("/home/j/uno/agents");
        let b = Path::new("/home/j/otro/agents");

        assert_ne!(
            windows_pipe_name(a),
            windows_pipe_name(b),
            "dos carpetas de agentes distintas no pueden compartir tubería"
        );
        assert_eq!(windows_pipe_name(a), windows_pipe_name(a));

        let name = windows_pipe_name(a);
        assert!(name.starts_with(r"\\.\pipe\blazer-agents-"), "{name}");
        // A pipe name is one segment: a backslash after the prefix would make
        // Windows read a folder that does not exist.
        let tail = name.trim_start_matches(r"\\.\pipe\");
        assert!(!tail.contains('\\'), "{tail}");
        // And the folder is in it as a fixed-width hash, not as the path.
        let hash = tail.rsplit('-').next().unwrap();
        assert_eq!(hash.len(), 16, "{tail}");
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{tail}");
    }

    /// 17-11, Windows: a client that finds every pipe instance busy waits and
    /// tries again; only ERROR_PIPE_BUSY means that, not any other failure.
    #[test]
    fn only_error_pipe_busy_counts_as_a_busy_pipe() {
        assert!(pipe_busy(&std::io::Error::from_raw_os_error(231)));
        assert!(!pipe_busy(&std::io::Error::from_raw_os_error(2)));
        assert!(!pipe_busy(&std::io::Error::other("otro")));
    }

    /// 18-11: a first-byte stall is retried by the loop, and the host's trace
    /// says so — an agent that goes quiet for another five minutes with no
    /// line about it reads as hung.
    #[test]
    fn a_first_byte_retry_leaves_a_line_in_the_hosts_trace() {
        let line = notice_line(&AgentMessage::ProviderStallRetry {
            waited_secs: Some(300),
            attempt: 1,
            of: 2,
        })
        .expect("a line");
        assert_eq!(line, "el proveedor no respondió en 5 min; reintento 1 de 2");

        let untimed = notice_line(&AgentMessage::ProviderStallRetry {
            waited_secs: None,
            attempt: 2,
            of: 2,
        })
        .expect("a line");
        assert_eq!(untimed, "el proveedor no respondió; reintento 2 de 2");
    }

    use serde_json::json;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex as StdMutex;

    use blazer_common::llm::{ChatInput, LlmHealth, StreamEvent};

    #[test]
    fn with_a_user_manager_the_host_starts_in_a_scope_of_its_own() {
        let exe = Path::new("/opt/blazer/bin/blazer");
        let (program, args) = host_launch_command(exe, true);
        assert_eq!(program, "systemd-run");
        let args: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(&args[..3], ["--user", "--scope", "--collect"]);
        let at = args
            .iter()
            .position(|arg| arg == "/opt/blazer/bin/blazer")
            .expect("the daemon runs inside the scope");
        assert_eq!(&args[at + 1..], ["agents", "serve", "--daemon"]);
    }

    #[test]
    fn a_client_whose_binary_was_replaced_starts_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("blazer");
        std::fs::write(&installed, b"new binary").unwrap();
        let deleted = PathBuf::from(format!("{} (deleted)", installed.display()));
        assert_eq!(launchable_exe(deleted), installed);
        // A path that is really gone stays as it was: the spawn error names it.
        let gone = PathBuf::from(format!("{} (deleted)", dir.path().join("nada").display()));
        assert_eq!(launchable_exe(gone.clone()), gone);
        assert_eq!(launchable_exe(installed.clone()), installed);
    }

    #[test]
    fn the_list_leaves_out_agents_that_stopped_more_than_a_day_ago() {
        let now = chrono::Utc::now();
        let summary = |status: &str, hours_ago: i64| AgentSummary {
            worktree: None,
            name: "a".into(),
            session_id: "s".into(),
            status: status.into(),
            model: None,
            provider: None,
            cwd: "/x".into(),
            mode: "auto".into(),
            origin: "mcp".into(),
            started_at: (now - chrono::Duration::hours(hours_ago + 1)).to_rfc3339(),
            updated_at: (now - chrono::Duration::hours(hours_ago)).to_rfc3339(),
            current: None,
            cost_usd: None,
            input_tokens: 0,
            output_tokens: 0,
            context_tokens: 0,
            context_window: None,
            profile: None,
            connection: None,
            queued: false,
            pending: None,
            report: None,
            children: Vec::new(),
            focused: false,
            ext: None,
            quota_remaining: None,
            quota_resets_at: None,
            title: None,
        };
        assert!(listed(&summary("finished", 2), false, now));
        assert!(!listed(&summary("finished", 30), false, now));
        assert!(!listed(&summary("crashed", 30), false, now));
        // Still working, or a stop nobody collected: always listed.
        assert!(listed(&summary("running", 30), false, now));
        assert!(listed(&summary("crashed", 30), true, now));
    }

    #[test]
    fn without_a_user_manager_the_host_starts_directly() {
        let exe = Path::new("/opt/blazer/bin/blazer");
        let (program, args) = host_launch_command(exe, false);
        assert_eq!(program, "/opt/blazer/bin/blazer");
        assert_eq!(args, ["agents", "serve", "--daemon"]);
    }

    // ------------------------------------------------------------------
    // A fake provider whose answers are scripted as text-protocol tool calls.
    // ------------------------------------------------------------------
    struct ScriptedProvider {
        inputs: StdMutex<Vec<ChatInput>>,
        scripts: StdMutex<VecDeque<Vec<StreamEvent>>>,
    }

    impl ScriptedProvider {
        fn new(scripts: Vec<Vec<StreamEvent>>) -> Arc<Self> {
            Arc::new(Self {
                inputs: StdMutex::new(Vec::new()),
                scripts: StdMutex::new(VecDeque::from(scripts)),
            })
        }
    }

    fn done() -> StreamEvent {
        StreamEvent::Done {
            tokens_predicted: 0,
            tokens_evaluated: 0,
            duration_ms: 0,
            finish_reason: None,
        }
    }

    fn text(content: &str) -> Vec<StreamEvent> {
        vec![
            StreamEvent::Token {
                content: content.into(),
            },
            done(),
        ]
    }

    /// A tool call as a text-mode model writes it.
    ///
    /// Built by serde, not by `format!`: a Windows path carries `\`, and `\U`,
    /// `\t` or `\n` inside a hand-written JSON are escapes, so the call arrived
    /// unreadable and the test that wanted a tool ran none (lotes 130 and 130b).
    fn tool_call(name: &str, arguments: serde_json::Value) -> String {
        format!(
            "<tool_call>{}</tool_call>",
            serde_json::json!({ "name": name, "arguments": arguments })
        )
    }

    /// The same, with the `cwd` a fixture needs on the arguments.
    fn tool_call_with_cwd(name: &str, arguments: serde_json::Value, cwd: &Path) -> String {
        let mut arguments = arguments;
        if let serde_json::Value::Object(fields) = &mut arguments {
            fields.insert(
                "cwd".into(),
                serde_json::Value::String(cwd.display().to_string()),
            );
        }
        tool_call(name, arguments)
    }

    impl LlmProvider for ScriptedProvider {
        fn health(
            &self,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            self.inputs.lock().unwrap().push(input);
            let events = self
                .scripts
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| text("fin"));
            let (tx, rx) = mpsc::channel(8);
            tokio::spawn(async move {
                for event in events {
                    let _ = tx.send(event).await;
                }
            });
            rx
        }
    }

    /// A provider that answers by what it is asked: the compaction's summary
    /// request gets a summary, the first `rounds` conversation calls get a
    /// tool call, and the rest get the answer. Scripted queues cannot express
    /// that, because the compaction call lands wherever the ladder decides.
    struct AnsweringProvider {
        inputs: StdMutex<Vec<ChatInput>>,
        rounds: std::sync::atomic::AtomicUsize,
        max_rounds: usize,
        filler: String,
    }

    impl AnsweringProvider {
        fn new(max_rounds: usize) -> Arc<Self> {
            // ~3.3k tokens per answer: enough that a few rounds cross a 20k
            // window's Auto trigger, which is the point.
            let filler = (0..2_300).map(|n| format!("l{n} ")).collect::<String>();
            Arc::new(Self {
                inputs: StdMutex::new(Vec::new()),
                rounds: std::sync::atomic::AtomicUsize::new(0),
                max_rounds,
                filler,
            })
        }
    }

    impl LlmProvider for AnsweringProvider {
        fn health(
            &self,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            self.inputs.lock().unwrap().push(input.clone());
            let events = if input
                .messages
                .iter()
                .any(|message| message.content.contains("[Compaction request]"))
            {
                text("<COMPACTION><BRIEF>tres rondas de trabajo</BRIEF></COMPACTION>")
            } else {
                let round = self
                    .rounds
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if round < self.max_rounds {
                    // Different commands: the repeat guard would stop a run of
                    // identical calls.
                    text(&format!(
                        "{}\n<tool_call>{{\"name\": \"bash\", \"arguments\": {{\"command\": \"echo r{round}\"}}}}</tool_call>",
                        self.filler
                    ))
                } else {
                    text("listo")
                }
            };
            let (tx, rx) = mpsc::channel(8);
            tokio::spawn(async move {
                for event in events {
                    let _ = tx.send(event).await;
                }
            });
            rx
        }
    }

    fn spec(cwd: &Path, prompt: &str) -> LaunchSpec {
        LaunchSpec {
            worktree: None,
            prompt: prompt.into(),
            cwd: cwd.to_path_buf(),
            model: Some("fake-model".into()),
            provider: Some("fake".into()),
            mode: "auto".into(),
            profile: None,
            connection: None,
            effort: None,
            name: None,
            max_cost: None,
            max_steps: None,
            origin: "cli".into(),
            wait_replies: false,
            coauthor: true,
            tools: Vec::new(),
        }
    }

    fn host_with(root: &Path) -> Arc<Host> {
        Arc::new(
            Host::new(3)
                .with_sessions_root(root.join("sessions"))
                .with_mailbox_root(root.join("swarm-runtime")),
        )
    }

    async fn wait_for<F: Future<Output = bool>>(future: F) -> bool {
        tokio::time::timeout(Duration::from_secs(15), future)
            .await
            .unwrap_or(false)
    }

    /// Polls `done` for up to fifteen seconds: the host's own clock instead of
    /// a fixed sleep that either wastes a minute or flakes.
    async fn until(mut done: impl FnMut() -> bool) -> bool {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok()
    }

    /// One agent as `list` shows it, by name.
    fn listed_agent(host: &Arc<Host>, name: &str) -> Option<crate::agents_proto::AgentSummary> {
        host.list().into_iter().find(|agent| agent.name == name)
    }

    // ---- the worktree of one's own (encargo 272) ---------------------------

    /// `git` for the fixture, with its own identity and without the machine's
    /// config, like the core worktree tests: a `commit.gpgsign` in somebody's
    /// global file must not turn these tests red.
    fn git_ok(dir: &Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    /// A git repository with one commit holding `a.txt` = "v1". `None` when
    /// this machine has no git.
    fn git_repo() -> Option<tempfile::TempDir> {
        if !std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
        {
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        if !git_ok(dir.path(), &["init", "-q"]) {
            return None;
        }
        std::fs::write(dir.path().join("a.txt"), "v1\n").unwrap();
        git_ok(dir.path(), &["add", "a.txt"]);
        git_ok(dir.path(), &["commit", "-q", "-m", "uno"]);
        Some(dir)
    }

    /// A start that asks for a worktree puts the agent in it: outside the
    /// repository, under Blazer's base folder, on its own branch from the
    /// current HEAD. The summary, the listing and the report say where it
    /// works, and nothing is deleted when the agent finishes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_start_with_worktree_puts_the_agent_in_its_own_worktree() {
        // The worktree goes under Blazer's base folder: without owning it, a
        // sibling test's temporary home can vanish halfway through the checkout.
        let _home = crate::tui::test_env::HomeGuard::new();
        let Some(repo) = git_repo() else { return };
        let dir = tempfile::tempdir().unwrap();
        let host = host_with(dir.path());
        let provider = ScriptedProvider::new(vec![text("listo")]);
        let mut spec = spec(repo.path(), "trabaja en tu worktree");
        spec.worktree = Some("fix-auth".into());

        let (name, _, _) = host
            .start_with_test_provider(spec, provider, "fake", "fake-model")
            .expect("the start takes the worktree");

        let agent = listed_agent(&host, &name).expect("listed");
        let wt = agent.worktree.clone().expect("the summary carries the worktree");
        assert_eq!(wt.branch, "blazer/fix-auth");
        assert!(
            wt.path.ends_with("fix-auth"),
            "under the base folder, by name: {}",
            wt.path
        );
        assert!(
            !wt.path.starts_with(repo.path().to_string_lossy().as_ref()),
            "outside the repository: {}",
            wt.path
        );
        assert_eq!(agent.cwd, wt.path, "the agent works in the worktree");
        // The branch starts at the origin's current HEAD.
        let head = git_output(repo.path(), &["rev-parse", "HEAD"]);
        let branch_head = git_output(Path::new(&wt.path), &["rev-parse", "HEAD"]);
        assert_eq!(head, branch_head);
        assert!(!wt.origin_dirty, "a clean origin is not dirty");

        // Nothing is deleted when the agent finishes, and the listing and the
        // report still say where the work lives.
        let _ = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await;
        assert!(
            Path::new(&wt.path).is_dir(),
            "the worktree is kept, not cleaned up"
        );
        let agent = listed_agent(&host, &name).expect("still listed");
        assert!(agent.worktree.is_some(), "the listing still shows it");
        assert!(
            agent.report.and_then(|report| report.worktree).is_some(),
            "the final report says it too"
        );
    }

    /// One git command's stdout, trimmed; empty when it fails.
    fn git_output(dir: &Path, args: &[&str]) -> String {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .unwrap_or_default()
    }

    /// A repeated name is a clear error, and the existing worktree is never
    /// reused or overwritten.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_repeated_worktree_name_is_refused_and_nothing_is_overwritten() {
        // Owns the base folder the worktree goes under, as the test above does.
        let _home = crate::tui::test_env::HomeGuard::new();
        let Some(repo) = git_repo() else { return };
        let dir = tempfile::tempdir().unwrap();
        let host = host_with(dir.path());
        let mut first_spec = spec(repo.path(), "x");
        first_spec.worktree = Some("fix".into());
        let (name, _, _) = host
            .start_with_test_provider(
                first_spec,
                ScriptedProvider::new(vec![text("listo")]),
                "fake",
                "fake-model",
            )
            .expect("the first start takes the name");
        let first = listed_agent(&host, &name)
            .and_then(|agent| agent.worktree)
            .expect("the first worktree");
        std::fs::write(Path::new(&first.path).join("mine.txt"), "work").unwrap();

        let mut second_spec = spec(repo.path(), "x");
        second_spec.worktree = Some("fix".into());
        let error = host
            .start_with_test_provider(
                second_spec,
                ScriptedProvider::new(vec![text("listo")]),
                "fake",
                "fake-model",
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("fix"),
            "the error names the name: {error}"
        );
        assert!(
            Path::new(&first.path).join("mine.txt").exists(),
            "the existing worktree is never overwritten"
        );
        let _ = host
            .wait_stop(&[name], Some(Duration::from_secs(15)))
            .await;
    }

    /// An agent name already in use is refused before the worktree exists: a
    /// refused start must not leave a folder and a branch nobody works in.
    #[test]
    fn a_refused_agent_name_leaves_no_worktree_behind() {
        let Some(repo) = git_repo() else { return };
        let dir = tempfile::tempdir().unwrap();
        let host = host_with(dir.path());
        host.lock().agents.insert("vega".into(), a_slot("vega", "running"));
        let mut spec = spec(repo.path(), "x");
        spec.name = Some("vega".into());
        spec.worktree = Some("huerfano".into());
        let error = host
            .start_with_test_provider(
                spec,
                ScriptedProvider::new(vec![text("listo")]),
                "fake",
                "fake-model",
            )
            .unwrap_err();
        assert!(error.to_string().contains("vega"), "{error}");
        assert_eq!(git_output(repo.path(), &["branch", "--list", "blazer/huerfano"]), "");
    }

    /// Only an agent with a turn in flight shares the folder: a finished one
    /// stays registered for messages, and would warn for ever.
    #[tokio::test]
    async fn a_finished_agent_does_not_share_the_folder() {
        use blazer_core::peer_sessions::{PeerHome, PeerRegistration, PeerState};
        let Some(repo) = git_repo() else { return };
        let dir = tempfile::tempdir().unwrap();
        let host = host_with(dir.path());
        let _inbox = host.peers.register(PeerRegistration {
            id: "otro".into(),
            name: "vega".into(),
            project: "repo".into(),
            cwd: Some(repo.path().to_string_lossy().to_string()),
            machine: "casa".into(),
            home: PeerHome::Instance,
            state: PeerState::Idle,
        });
        assert!(host.shared_folder_sharers("yo", repo.path()).await.is_empty());
        host.peers.set_state("otro", PeerState::Working);
        assert_eq!(host.shared_folder_sharers("yo", repo.path()).await.len(), 1);
    }

    /// A folder that is not a git repository is a clear error, and no agent is
    /// left behind.
    #[test]
    fn a_worktree_in_a_folder_without_git_is_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let host = host_with(dir.path());
        let mut spec = spec(dir.path(), "x");
        spec.worktree = Some("fix".into());
        let error = host
            .start_with_test_provider(
                spec,
                ScriptedProvider::new(vec![text("listo")]),
                "fake",
                "fake-model",
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("worktree"),
            "the error says what failed: {error}"
        );
        assert!(host.list().is_empty(), "no agent was left behind");
    }

    /// Unsaved changes in the origin are reported in the answer and do not
    /// travel to the worktree.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unsaved_changes_in_the_origin_are_reported_and_do_not_travel() {
        let Some(repo) = git_repo() else { return };
        std::fs::write(repo.path().join("a.txt"), "v2 sin guardar\n").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let host = host_with(dir.path());
        let mut spec = spec(repo.path(), "x");
        spec.worktree = Some("sucio".into());

        let (name, _, _) = host
            .start_with_test_provider(
                spec,
                ScriptedProvider::new(vec![text("listo")]),
                "fake",
                "fake-model",
            )
            .expect("the start takes the worktree");
        let wt = listed_agent(&host, &name)
            .and_then(|agent| agent.worktree)
            .expect("the worktree");
        assert!(wt.origin_dirty, "the unsaved change is reported");
        let text = std::fs::read_to_string(Path::new(&wt.path).join("a.txt")).unwrap();
        assert_eq!(text, "v1\n", "unsaved changes do not travel");
        let _ = host
            .wait_stop(&[name], Some(Duration::from_secs(15)))
            .await;
    }

    /// A worktree name that is not a single folder name is refused at the
    /// door, before anything is created.
    #[test]
    fn a_worktree_name_that_is_not_a_folder_name_is_refused_at_the_door() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().to_string();
        for bad in ["a/b", "a\\b", "..", "."] {
            let request = Request::Start {
                worktree: Some(bad.into()),
                prompt: "x".into(),
                cwd: cwd.clone(),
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
                tools: Vec::new(),
            };
            let error = LaunchSpec::from_request(&request).unwrap_err();
            assert!(
                error.to_string().contains("worktree"),
                "{bad:?} is refused with words: {error}"
            );
        }
    }

    /// One agent as the host keeps it, without starting anything: renaming is
    /// about the handle and the record, not about a provider.
    fn a_slot(name: &str, status: &str) -> AgentSlot {
        let session_id = uuid::Uuid::new_v4().to_string();
        AgentSlot {
            spec: LaunchSpec {
                worktree: None,
                name: Some(name.into()),
                ..spec_in(Path::new("/tmp"))
            },
            resolved: None,
            summary: crate::agents_proto::AgentSummary {
                worktree: None,
                name: name.into(),
                session_id,
                status: status.into(),
                model: Some("deepseek-v4.1-flash".into()),
                provider: Some("opencode-go".into()),
                cwd: "/tmp".into(),
                mode: "auto".into(),
                origin: "mcp".into(),
                started_at: "2026-12-02T09:00:00Z".into(),
                updated_at: "2026-12-02T09:10:00Z".into(),
                current: None,
                cost_usd: Some(0.5),
                input_tokens: 10,
                output_tokens: 2,
                context_tokens: 42,
                context_window: Some(200_000),
                profile: None,
                connection: Some("direct".into()),
                queued: false,
                pending: None,
                report: None,
                children: Vec::new(),
                focused: false,
                ext: None,
                quota_remaining: None,
                quota_resets_at: None,
                title: None,
            },
            cancel: CancellationToken::new(),
            host_tx: None,
            inbox: None,
            messages_sent: 0,
            shared_folder_noted: HashSet::new(),
            pending: None,
            stops: VecDeque::new(),
            trace: Vec::new(),
            trace_from_record: false,
            tool_args: HashMap::new(),
            write_paths: Vec::new(),
            touched_paths: Vec::new(),
            permissions: Vec::new(),
            questions: Vec::new(),
            response: String::new(),
            final_response: String::new(),
            error: None,
            forced_stop: None,
            steps: 0,
            live_usage: LiveUsage::default(),
            calls_after_cap: 0,
            last_finish_reason: None,
            capped: Arc::default(),
            finished_turn: true,
            crash_pending: false,
        }
    }

    /// Reported 18-11: the TUI renames its agents, the host's had no way to.
    /// The rename follows the rules the core uses to name a member (trimmed,
    /// lowercase, `-` for anything that is not a letter, a digit or a dash),
    /// keeps the session, moves the queued stops and the tracked name, and
    /// refuses a name another agent already answers to instead of handing out
    /// `-2` behind the caller's back.
    #[test]
    fn renaming_a_host_agent_keeps_the_session_and_refuses_taken_names() {
        let dir = tempfile::TempDir::new().expect("a temp dir");
        let host = Arc::new(Host::new(3).with_state_dir(dir.path().to_path_buf()));
        let session_id;
        {
            let mut state = host.lock();
            let mut slot = a_slot("vega", "finished");
            session_id = slot.summary.session_id.clone();
            slot.stops.push_back(StopEvent {
                agent: "vega".into(),
                seq: 1,
                ts: "2026-12-02T09:10:00Z".into(),
                body: StopKind::Finished {
                    report: blazer_common::agent_bus::RunReport {
                        worktree: None,
                        response: "hecho".into(),
                        ..Default::default()
                    },
                },
            });
            state.agents.insert("vega".into(), slot);
            state.agents.insert("lyra".into(), a_slot("lyra", "finished"));
        }
        let mut states = host.lock().broadcast.subscribe();

        let took = host
            .rename("vega", "  Rigel Nueva ")
            .expect("the rename goes through");
        assert_eq!(took, "rigel-nueva", "same rules as the core's names");

        assert!(host.show("vega", None).is_none(), "the old handle is gone");
        let (renamed, _) = host.show("rigel-nueva", None).expect("the new handle");
        assert_eq!(renamed.session_id, session_id, "the session is the same");
        // A stop already queued must be collectable by the name the caller
        // knows the agent by now, not by the one it was born with.
        {
            let state = host.lock();
            let slot = &state.agents["rigel-nueva"];
            assert_eq!(slot.stops[0].agent, "rigel-nueva");
            assert_eq!(slot.spec.name.as_deref(), Some("rigel-nueva"));
        }
        // And a screen following the agent hears about it under the new name.
        match states.try_recv().expect("the state line") {
            HostEvent::State(summary) => assert_eq!(summary.name, "rigel-nueva"),
            other => panic!("expected a state line, got {other:?}"),
        }

        assert_eq!(
            host.rename("rigel-nueva", "lyra").unwrap_err().code.as_deref(),
            Some("name_taken"),
            "a name another agent has is refused, not suffixed"
        );
        assert_eq!(
            host.rename("rigel-nueva", " ... ").unwrap_err().code.as_deref(),
            Some("invalid_name"),
            "nothing usable is left after the rules are applied"
        );
        assert_eq!(
            host.rename("nadie", "otro").unwrap_err().code.as_deref(),
            Some("not_found")
        );
        // The record on disk carries the new name: a host that restarts shows
        // the agent under the handle the person gave it.
        let record = std::fs::read_to_string(
            records_dir(dir.path()).join(format!("{session_id}.json")),
        )
        .expect("the record");
        assert!(
            record.contains("\"rigel-nueva\""),
            "the persisted record kept the old name: {record}"
        );
    }

    // ------------------------------------------------------------------
    // Tool-calling mode (15-11): the host must ask, like the TUI does
    // ------------------------------------------------------------------

    #[test]
    fn the_host_reads_the_tool_mode_the_way_the_tui_does() {
        use blazer_common::llm::{DirectProviderCatalogEntry, ToolMode};
        let mut entry = DirectProviderCatalogEntry {
            id: "opencode-go".into(),
            base_url: "http://localhost".into(),
            ..Default::default()
        };
        entry.model_tool_call.insert("deepseek-v4.1-flash".into(), true);
        let catalog = vec![entry];

        // Nothing forced: the catalogue's flag makes it native.
        assert_eq!(
            host_tool_mode(None, Some("opencode-go"), "deepseek-v4.1-flash", &catalog),
            ToolMode::Native
        );
        // `[connection] tool_mode = "text"` wins, as in the TUI.
        let forced = ConnectionToml {
            tool_mode: Some("text".into()),
            ..Default::default()
        };
        assert_eq!(
            host_tool_mode(Some(&forced), Some("opencode-go"), "deepseek-v4.1-flash", &catalog),
            ToolMode::Text
        );
        // An endpoint the catalogue does not know follows its API format.
        let responses = ConnectionToml {
            api_format: Some("responses".into()),
            ..Default::default()
        };
        assert_eq!(
            host_tool_mode(Some(&responses), Some("custom"), "m", &catalog),
            ToolMode::Native
        );
    }

    #[test]
    fn the_host_uses_the_models_real_window_not_a_flat_128k() {
        // 15-11: a headless DeepSeek agent (1M window) died at 124k of a
        // hard-coded 128k, because the host never asked the catalogue.
        use blazer_common::llm::DirectProviderCatalogEntry;
        let mut entry = DirectProviderCatalogEntry {
            id: "opencode-go".into(),
            base_url: "http://localhost".into(),
            ..Default::default()
        };
        entry
            .model_context_sizes
            .insert("deepseek-v4.1-flash".into(), 1_000_000);
        let catalog = vec![entry];

        assert_eq!(
            host_context_window(None, "opencode-go", "deepseek-v4.1-flash", &catalog),
            Some(1_000_000)
        );
        // `[connection.model_context_sizes]` wins, as in the TUI.
        let mut connection = ConnectionToml::default();
        connection
            .model_context_sizes
            .insert("deepseek-v4.1-flash".into(), 300_000);
        assert_eq!(
            host_context_window(Some(&connection), "opencode-go", "deepseek-v4.1-flash", &catalog),
            Some(300_000)
        );
        // Unknown everywhere: no window, and the caller keeps its fallback.
        assert_eq!(host_context_window(None, "nadie", "m", &catalog), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_native_tool_mode_reaches_the_request_as_native_tools() {
        // Before this, the host never called `AgentBuilder::tool_mode`, every
        // headless agent ran the text protocol, and DeepSeek's own markup for
        // a tool call ended the run as if it were the answer.
        let dir = tempfile::tempdir().unwrap();
        let provider = ScriptedProvider::new(vec![text("hecho")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider_in_tool_mode(
                spec(dir.path(), "lee algo"),
                provider.clone(),
                "fake",
                "fake-model",
                blazer_common::llm::ToolMode::Native,
            )
            .unwrap();
        host.wait_stop(&[name], Some(Duration::from_secs(15)))
            .await
            .expect("the agent must stop");

        let inputs = provider.inputs.lock().unwrap();
        let first = inputs.first().expect("one request");
        assert!(
            first.tools.as_ref().is_some_and(|tools| !tools.is_empty()),
            "a native-mode agent must advertise its tools natively"
        );
    }

    // ------------------------------------------------------------------
    // Choosing provider, model and connection without a profile (17-11)
    // ------------------------------------------------------------------

    /// A typo in `profile` used to be ignored: the host fell back to whatever
    /// the TUI's active connection was and ran the work on a model nobody
    /// asked for. It has to say so, and say which profiles do exist.
    #[test]
    fn an_unknown_profile_is_an_error_that_names_the_ones_that_exist() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("blazer-server.toml"),
            "[agents.rapido]\nbase = \"execute\"\nprovider = \"opencode-go\"\nmodel = \"deepseek-v4.1-flash\"\n\n[agents.lento]\nprovider = \"local\"\nmodel = \"qwen\"\n",
        )
        .unwrap();

        let mut launch = spec(dir.path(), "x");
        launch.profile = Some("fantasma".into());
        let message = format!("{:#}", resolved_provider(&launch).err().expect("the launch is refused"));
        assert!(
            message.contains("no existe el perfil «fantasma»"),
            "the error names the profile: {message}"
        );
        assert!(
            message.contains("rapido") && message.contains("lento"),
            "and lists the ones the config has: {message}"
        );
        assert!(
            message.contains("provider + model") && message.contains("agent_models"),
            "and says what to do instead: {message}"
        );
    }

    /// With no `[agents.*]` at all the message must still read as a sentence.
    #[test]
    fn an_unknown_profile_says_there_are_none_when_the_config_has_none() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let mut launch = spec(dir.path(), "x");
        launch.profile = Some("fantasma".into());
        let message = format!("{:#}", resolved_provider(&launch).err().expect("the launch is refused"));
        assert!(
            message.contains("Perfiles: ninguno"),
            "no profiles is said out loud: {message}"
        );
    }

    /// The listing the error borrows: the same files `profile_settings` reads,
    /// the first one to declare a name winning, exactly like the lookup.
    #[test]
    fn the_profiles_are_listed_from_the_files_the_lookup_reads() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        // The global file is the one `profile_files` reads: `BLAZER_HOME`,
        // which `HomeGuard` has just pointed at its temp folder. `dirs::home_dir`
        // ignores `HOME` on Windows, so this test both read and wrote the
        // person's own profile there (lote 130).
        let global = blazer_core::blazer_dir();
        std::fs::create_dir_all(&global).unwrap();
        std::fs::write(
            global.join("config.toml"),
            "[agents.de-la-tui]\nprovider = \"opencode-go\"\nmodel = \"deepseek-v4.1-flash\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("blazer-config.toml"),
            "[agents.rapido]\nbase = \"execute\"\nprovider = \"opencode-go\"\nmodel = \"deepseek-v4.1-flash\"\n",
        )
        .unwrap();
        // The same name in two files: the first file read is the one that
        // answers, so the listing must not show the loser.
        std::fs::write(
            dir.path().join("blazer-server.toml"),
            "[agents.rapido]\nprovider = \"otro\"\nmodel = \"otro-modelo\"\n\n[agents.del-servidor]\nprovider = \"otro\"\n",
        )
        .unwrap();

        let profiles = list_profiles(dir.path());
        let names: Vec<&str> = profiles.iter().map(|profile| profile.name.as_str()).collect();
        assert_eq!(names, vec!["rapido", "del-servidor", "de-la-tui"]);
        let rapido = &profiles[0];
        assert_eq!(rapido.provider.as_deref(), Some("opencode-go"));
        assert_eq!(rapido.model.as_deref(), Some("deepseek-v4.1-flash"));
        assert_eq!(rapido.base.as_deref(), Some("execute"));
    }

    /// `tools: ["script"]` (`blazer run --tools script`) opens code mode for
    /// that agent, the way `/tools script` does in the TUI; the agent is built
    /// with the door open. A tool nobody can open that way is refused here.
    #[test]
    fn a_start_can_open_code_mode_and_nothing_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let start = |tools: &[&str]| Request::Start {
            worktree: None,
            prompt: "hola".into(),
            cwd: dir.path().to_string_lossy().to_string(),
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
            tools: tools.iter().map(|tool| tool.to_string()).collect(),
        };
        let open = LaunchSpec::from_request(&start(&["script"])).unwrap();
        assert!(open.session_tools().run_script);
        assert!(!open.session_tools().browser && !open.session_tools().computer_use);
        let closed = LaunchSpec::from_request(&start(&[])).unwrap();
        assert_eq!(closed.session_tools(), blazer_core::tools::SessionTools::CLOSED);
        let error = LaunchSpec::from_request(&start(&["navegador"]))
            .expect_err("a tool nobody knows is refused")
            .to_string();
        assert!(error.contains("«navegador»"), "the error names it: {error}");
        // Kept as asked, so the record a recovered agent restarts from says it.
        assert_eq!(open.tools, vec!["script".to_string()]);
    }

    /// Lote 222, punto 7: `blazer run --browser` (and `--computer-use`) open
    /// that door for the agent being started, the way `/tools browser` does in
    /// the TUI — they travel the same `tools` list code mode does.
    #[test]
    fn a_start_can_open_the_browser_and_the_desktop_doors() {
        let dir = tempfile::tempdir().unwrap();
        let start = |tools: &[&str]| Request::Start {
            worktree: None,
            prompt: "hola".into(),
            cwd: dir.path().to_string_lossy().to_string(),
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
            tools: tools.iter().map(|tool| tool.to_string()).collect(),
        };
        let open = LaunchSpec::from_request(&start(&["browser", "computer-use"])).unwrap();
        assert!(open.session_tools().browser, "the browser door is open");
        assert!(open.session_tools().computer_use, "the desktop door too");
        assert!(!open.session_tools().run_script, "code mode stays shut");
        assert_eq!(
            open.tools,
            vec!["browser".to_string(), "computer-use".to_string()]
        );
    }

    /// `connection` is `direct` or `server`, nothing else: a typo must be an
    /// error here, not a launch that quietly takes the other route.
    #[test]
    fn a_connection_that_is_neither_direct_nor_server_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let start = |connection: Option<&str>| Request::Start {
            worktree: None,
            prompt: "hola".into(),
            cwd: dir.path().to_string_lossy().to_string(),
            model: None,
            provider: None,
            mode: None,
            profile: None,
            connection: connection.map(str::to_string),
            effort: None,
            name: None,
            max_cost: None,
            max_steps: None,
            origin: "cli".into(),
            wait_replies: false,
            coauthor: true,
            tools: Vec::new(),
        };
        for asked in ["direct", "server", " Server "] {
            let spec = LaunchSpec::from_request(&start(Some(asked)))
                .unwrap_or_else(|error| panic!("«{asked}» must be accepted: {error:#}"));
            assert_eq!(spec.connection.as_deref(), Some(asked.trim().to_lowercase().as_str()));
        }
        assert_eq!(LaunchSpec::from_request(&start(None)).unwrap().connection, None);
        let error = LaunchSpec::from_request(&start(Some("remoto")))
            .expect_err("a connection nobody knows is refused")
            .to_string();
        assert!(error.contains("«remoto»"), "the error names it: {error}");
        assert!(
            error.contains("direct") && error.contains("server"),
            "and the two that exist: {error}"
        );
    }

    /// The choice belongs to the agent: `client.toml` may be in server mode,
    /// and an agent asked for `direct` must not go near the server at all.
    #[test]
    fn a_launch_can_choose_the_connection_over_the_one_in_client_toml() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("blazer-client.toml"),
            "[connection]\nmode = \"server\"\nserver_url = \"http://127.0.0.1:1\"\nprovider = \"custom\"\nbase_url = \"http://127.0.0.1:9/v1\"\nmodel_name = \"elegido\"\n",
        )
        .unwrap();

        // Nothing asked: the file decides, and its server is not reachable.
        let mut launch = spec(dir.path(), "x");
        launch.model = None;
        assert!(
            resolved_provider(&launch).is_err(),
            "the file's server mode is honoured when nobody says otherwise"
        );

        // Asked for direct: the server in the file is not consulted.
        launch.connection = Some("direct".into());
        launch.provider = Some("custom".into());
        let resolved = resolved_provider(&launch).expect("direct goes nowhere near the server");
        assert_eq!(resolved.connection, "direct");
        assert_eq!(resolved.provider_id, "custom");
        assert_eq!(resolved.model, "elegido");
        assert_eq!(resolved.server_tool_base_url, None);
        assert_eq!(resolved.server_auth_token, None);
    }

    /// Asking for the server without a `server_url` used to land on
    /// `http://localhost:8080`, which is the machine the agent is already on
    /// and not the server this person configured.
    #[test]
    fn a_server_connection_without_a_server_url_says_which_file_to_fix() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("blazer-client.toml"),
            "[connection]\nmode = \"direct\"\nprovider = \"custom\"\nbase_url = \"http://127.0.0.1:9/v1\"\nmodel_name = \"elegido\"\n",
        )
        .unwrap();

        let mut launch = spec(dir.path(), "x");
        launch.connection = Some("server".into());
        let message = format!(
            "{:#}",
            resolved_provider(&launch).err().expect("there is no server to talk to")
        );
        assert!(message.contains("server_url"), "it names the missing key: {message}");
        assert!(
            !message.contains("localhost:8080"),
            "and never falls back to a made-up address: {message}"
        );
    }

    // ------------------------------------------------------------------
    // What this machine can run (`agent_models`), 17-11
    // ------------------------------------------------------------------

    /// The project files a launch reads, written once for both tests below.
    fn write_models_fixture(dir: &Path, models: &[String], connection: &str) {
        let providers = serde_json::json!({
            "providers": [{
                "id": "prueba",
                "label": "Prueba",
                "baseUrl": "http://127.0.0.1:9/v1",
                "apiKey": "clave-que-no-sale",
                "defaultModel": models.first().cloned().unwrap_or_default(),
                "models": models,
            }]
        });
        std::fs::write(
            dir.join("blazer-providers.json"),
            serde_json::to_string_pretty(&providers).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("blazer-client.toml"), connection).unwrap();
    }

    /// `agent_models` is how a launcher learns what exists on this machine
    /// without guessing a profile. It carries no key and no token: a model
    /// reads this answer.
    #[test]
    fn the_models_report_lists_providers_profiles_and_the_server() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("token-del-informe", SERVER_STATE_TEXT, |_| "hecho".into());
        write_models_fixture(
            dir.path(),
            &["m1".to_string(), "m2".to_string()],
            &format!(
                "[connection]\nmode = \"server\"\nserver_url = \"{}\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
                relay.url
            ),
        );
        std::fs::write(
            dir.path().join("blazer-server.toml"),
            "[agents.rapido]\nbase = \"execute\"\nprovider = \"prueba\"\nmodel = \"m2\"\n",
        )
        .unwrap();
        store_server_token("token-del-informe");

        let report = models_report(Some(dir.path()), None);

        // The server is the one that knows which pair it runs on.
        assert_eq!(report["active"]["connection"], "server");
        assert_eq!(report["active"]["provider"], "qwencloud");
        assert_eq!(report["active"]["model"], "qwen4-max-preview");
        assert_eq!(report["profiles"][0]["name"], "rapido");
        assert_eq!(report["profiles"][0]["provider"], "prueba");
        assert_eq!(report["profiles"][0]["base"], "execute");

        let direct = report["direct"].as_array().expect("a list of providers");
        let prueba = direct
            .iter()
            .find(|entry| entry["id"] == "prueba")
            .expect("the configured provider is listed");
        assert_eq!(prueba["label"], "Prueba");
        assert_eq!(prueba["default_model"], "m1");
        assert_eq!(prueba["models"], serde_json::json!(["m1", "m2"]));
        assert_eq!(prueba["more"], 0);

        let server = &report["server"];
        assert_eq!(server["url"], relay.url);
        let ids: Vec<&str> = server["providers"]
            .as_array()
            .expect("the server's providers")
            .iter()
            .filter_map(|provider| provider["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["qwencloud", "deepseek"]);
        assert_eq!(server["providers"][0]["active_model"], "qwen4-max-preview");

        let text = report.to_string();
        assert!(
            !text.contains("clave-que-no-sale"),
            "a provider key must never leave here: {text}"
        );
        assert!(
            !text.contains("token-del-informe"),
            "nor the account token: {text}"
        );
    }

    /// Forty models are enough to choose from; naming a provider gets the
    /// whole list. With no server configured there is no `server` key at all.
    #[test]
    fn the_models_report_caps_each_provider_unless_you_name_it() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let models: Vec<String> = (1..=45).map(|n| format!("modelo-{n}")).collect();
        write_models_fixture(
            dir.path(),
            &models,
            "[connection]\nmode = \"direct\"\nprovider = \"prueba\"\nmodel_name = \"modelo-1\"\n",
        );

        let all = models_report(Some(dir.path()), None);
        assert_eq!(all["active"]["connection"], "direct");
        assert_eq!(all["active"]["provider"], "prueba");
        let prueba = all["direct"]
            .as_array()
            .expect("a list of providers")
            .iter()
            .find(|entry| entry["id"] == "prueba")
            .expect("the configured provider is listed");
        assert_eq!(prueba["models"].as_array().unwrap().len(), 40);
        assert_eq!(prueba["models"][39], "modelo-40");
        assert_eq!(prueba["more"], 5);
        assert!(
            all.get("server").is_none(),
            "no server configured, so no server key: {all}"
        );

        let one = models_report(Some(dir.path()), Some("prueba"));
        let direct = one["direct"].as_array().expect("a list of providers");
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0]["models"].as_array().unwrap().len(), 45);
        assert_eq!(direct[0]["more"], 0);
    }

    /// Seen on the deploy machine (17-11): the server lists every provider
    /// models.dev knows (~350), and the report claimed the connection was
    /// «server» for a TUI set to direct. Only what the server can actually
    /// run is listed — configured, or its active one, the TUI's own rule — and
    /// the active connection is the file's.
    #[test]
    fn the_models_report_keeps_the_files_connection_and_the_servers_usable_providers() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let state = SERVER_STATE_TEXT.replace(
            "        ]\n    }",
            r#"        ,{
                "id": "sin-clave",
                "label": "Sin clave",
                "provider": "openai",
                "baseUrl": "https://sin-clave.example",
                "models": ["m"],
                "configured": false
            }
        ]
    }"#,
        );
        assert!(state.contains("sin-clave"), "the fixture grew a provider");
        let relay = FakeRelay::start("t0k", state, |_| "hecho".into());
        write_models_fixture(
            dir.path(),
            &["m1".to_string()],
            &format!(
                "[connection]\nmode = \"direct\"\nserver_url = \"{}\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
                relay.url
            ),
        );
        store_server_token("t0k");

        let report = models_report(Some(dir.path()), None);

        assert_eq!(report["active"]["connection"], "direct");
        assert_eq!(report["active"]["provider"], "prueba");
        assert_eq!(report["active"]["model"], "m1");
        let ids: Vec<&str> = report["server"]["providers"]
            .as_array()
            .expect("the server's providers")
            .iter()
            .filter_map(|provider| provider["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["qwencloud", "deepseek"]);
    }

    /// A key saved with `/key` lives in the auth store, not in a providers
    /// file: the host runs on it, so the report has to list that provider.
    #[test]
    fn a_provider_with_a_stored_key_is_listed() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        write_models_fixture(
            dir.path(),
            &["m1".to_string()],
            "[connection]\nmode = \"direct\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
        );
        blazer_common::auth::store_provider_api_key("tui", "opencode-go", "clave-guardada")
            .expect("the auth store is writable");

        let report = models_report(Some(dir.path()), None);

        let direct = report["direct"].as_array().expect("a list of providers");
        assert!(
            direct.iter().any(|entry| entry["id"] == "opencode-go"),
            "the provider with a stored key is there: {report}"
        );
        assert!(!report.to_string().contains("clave-guardada"));
    }

    /// A server that does not answer is a line in the answer, not a failure:
    /// the direct providers are still worth listing.
    #[test]
    fn a_server_that_cannot_be_read_is_an_error_field_and_nothing_more() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        write_models_fixture(
            dir.path(),
            &["m1".to_string()],
            "[connection]\nmode = \"server\"\nserver_url = \"http://127.0.0.1:1\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
        );
        store_server_token("token-viejo");

        let report = models_report(Some(dir.path()), None);
        let error = report["server"]["error"].as_str().expect("an explanation");
        assert!(error.contains("127.0.0.1:1"), "it names the server: {error}");
        assert!(
            !report["direct"].as_array().unwrap().is_empty(),
            "the local providers are still there"
        );
        assert_eq!(report["active"]["connection"], "server");
    }

    // ------------------------------------------------------------------
    // How hard to think (`effort`), 54-2
    // ------------------------------------------------------------------

    /// A start order written the way the MCP writes it — as JSON — so a field
    /// the practice drops fails here as a missing level, not as a compile
    /// error that hides which half broke.
    fn start_in(dir: &Path, extra: &str) -> Request {
        // The path goes in as JSON, by serde: a Windows path carries `\`, and
        // `\U` or `\t` in a hand-written JSON are escapes (lote 130b).
        let cwd = serde_json::to_string(&dir.display().to_string()).expect("a json string");
        let json = format!(
            r#"{{"type":"start","prompt":"x","cwd":{cwd},"origin":"mcp"{extra}}}"#,
        );
        serde_json::from_str(&json).expect("a start order")
    }

    /// The provider and model a fixture has, the effort a start resolves to.
    fn resolved_effort(dir: &Path, extra: &str) -> Option<String> {
        let spec = LaunchSpec::from_request(&start_in(dir, extra)).expect("a start");
        resolved_provider(&spec)
            .expect("the direct provider resolves")
            .catalog["prueba"]
            .reasoning_effort
            .clone()
    }

    /// `effort` reaches the model. In direct mode that is the provider config's
    /// `reasoning_effort`, which every request of the agent carries.
    #[test]
    fn the_effort_a_start_asks_for_reaches_the_direct_provider() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        write_models_fixture(
            dir.path(),
            &["m1".to_string()],
            "[connection]\nmode = \"direct\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
        );

        assert_eq!(
            resolved_effort(dir.path(), r#","effort":"max""#).as_deref(),
            Some("max"),
            "the level the caller asked for is the one the agent runs on"
        );
        assert_eq!(
            resolved_effort(dir.path(), r#","effort":"  XHIGH  ""#).as_deref(),
            Some("xhigh"),
            "the words are the TUI's, whatever the case and the spaces"
        );
    }

    /// Who decides: what the launcher asked for, then the profile, then
    /// `[connection] reasoning_effort`. A profile already says how hard its
    /// agent should think; an explicit level is the caller overruling it for
    /// this one agent, and it must win.
    #[test]
    fn the_explicit_effort_beats_the_profile_and_the_profile_the_connection() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        write_models_fixture(
            dir.path(),
            &["m1".to_string()],
            "[connection]\nmode = \"direct\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\nreasoning_effort = \"low\"\n",
        );
        std::fs::write(
            dir.path().join("blazer-config.toml"),
            "[agents.rapido]\nprovider = \"prueba\"\nmodel = \"m1\"\nreasoning_effort = \"high\"\n",
        )
        .unwrap();

        assert_eq!(
            resolved_effort(dir.path(), r#","profile":"rapido","effort":"max""#).as_deref(),
            Some("max"),
            "the caller's level beats the profile's"
        );
        assert_eq!(
            resolved_effort(dir.path(), r#","profile":"rapido""#).as_deref(),
            Some("high"),
            "the profile beats the connection's"
        );
        assert_eq!(
            resolved_effort(dir.path(), "").as_deref(),
            Some("low"),
            "with neither, the connection decides, as it always did"
        );
    }

    /// «auto» and «default» are instructions too: send nothing and let the
    /// model's own default stand, even when the profile or the file would have
    /// said otherwise. An empty level is not an instruction at all.
    #[test]
    fn an_effort_of_auto_sends_nothing_and_clears_the_profiles() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        write_models_fixture(
            dir.path(),
            &["m1".to_string()],
            "[connection]\nmode = \"direct\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\nreasoning_effort = \"low\"\n",
        );
        std::fs::write(
            dir.path().join("blazer-config.toml"),
            "[agents.rapido]\nprovider = \"prueba\"\nmodel = \"m1\"\nreasoning_effort = \"high\"\n",
        )
        .unwrap();

        assert_eq!(
            resolved_effort(dir.path(), r#","profile":"rapido","effort":"auto""#),
            None,
            "«auto» means the provider decides, not «inherit the profile»"
        );
        assert_eq!(
            resolved_effort(dir.path(), r#","profile":"rapido","effort":"default""#),
            None,
            "«default» is the same word for it"
        );
        assert_eq!(
            resolved_effort(dir.path(), r#","profile":"rapido","effort":"""#).as_deref(),
            Some("high"),
            "a level left empty says nothing, so the profile still decides"
        );
    }

    /// A level nobody accepts is refused where it is written: hours later it
    /// would be the provider's own 400, nowhere near the caller's typo, and
    /// the answer says which words exist.
    #[test]
    fn an_effort_nobody_accepts_is_refused_by_name() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        write_models_fixture(
            dir.path(),
            &["m1".to_string()],
            "[connection]\nmode = \"direct\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
        );

        let message = format!(
            "{:#}",
            LaunchSpec::from_request(&start_in(dir.path(), r#","effort":"turbo""#))
                .err()
                .expect("«turbo» is not a level")
        );
        assert!(message.contains("turbo"), "it names what was written: {message}");
        assert!(
            message.contains("xhigh"),
            "and the levels that exist: {message}"
        );
    }

    /// In server mode the level has to travel in the relay's body: the relay is
    /// the side that knows the endpoint, so it is the one that translates it
    /// (the TUI's own turns already ride this way).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_relay_hears_the_effort_a_server_agent_was_started_with() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("token-del-esfuerzo", SERVER_STATE_TEXT, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);
        store_server_token("token-del-esfuerzo");

        let host = host_with(dir.path());
        let asked = LaunchSpec::from_request(&start_in(
            dir.path(),
            r#","connection":"server","effort":"xhigh""#,
        ))
        .expect("a server start");
        let (name, _, _) = host.start(asked).expect("the server-mode agent starts");
        host.wait_stop(&[name], Some(Duration::from_secs(20)))
            .await
            .expect("the agent must stop");

        let body = relay
            .chat_calls()
            .first()
            .expect("the agent called the relay")
            .body
            .clone();
        assert_eq!(
            body["reasoning_effort"], "xhigh",
            "the relay has to hear the level untranslated: {body}"
        );

        // Without one, nothing is asked for: the relay's own model-wide value
        // stays in charge, as it does for a person who never ran `/effort`.
        let plain = LaunchSpec::from_request(&start_in(dir.path(), r#","connection":"server""#))
            .expect("a server start");
        let (name, _, _) = host.start(plain).expect("the agent starts");
        host.wait_stop(&[name], Some(Duration::from_secs(20)))
            .await
            .expect("the agent must stop");
        let body = relay
            .chat_calls()
            .last()
            .expect("the agent called the relay")
            .body
            .clone();
        assert!(
            body.get("reasoning_effort").is_none(),
            "no level is not the same as «auto»: {body}"
        );
    }

    /// `agent_models` is how a caller decides what to put in `effort`, so it
    /// says the levels each model admits **where somebody knows them**, and
    /// says nothing where nobody does: a made-up list is a 400 in the
    /// provider's own words, far from whoever wrote the guess.
    #[test]
    fn the_models_report_says_which_efforts_a_model_admits() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        // models.dev publishes the ladder per model; this is where it lands in
        // the catalogue. `m2` has none, and it must not make one up.
        std::fs::write(
            dir.path().join("blazer-providers.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "providers": [{
                    "id": "prueba",
                    "label": "Prueba",
                    "baseUrl": "http://127.0.0.1:9/v1",
                    "apiKey": "clave-que-no-sale",
                    "defaultModel": "m1",
                    "models": ["m1", "m2"],
                    "modelEffortValues": {"m1": ["low", "high"]},
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("blazer-client.toml"),
            "[connection]\nmode = \"direct\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
        )
        .unwrap();

        let report = models_report(Some(dir.path()), None);
        let prueba = report["direct"]
            .as_array()
            .expect("a list of providers")
            .iter()
            .find(|entry| entry["id"] == "prueba")
            .expect("the configured provider is listed");

        assert_eq!(
            prueba["efforts"]["m1"],
            serde_json::json!(["low", "high"]),
            "the ladder models.dev publishes for that exact model: {report}"
        );
        assert!(
            prueba["efforts"].get("m2").is_none(),
            "nobody describes m2, so nothing is claimed about it: {report}"
        );
        assert_eq!(
            prueba["models"],
            serde_json::json!(["m1", "m2"]),
            "the model list keeps its shape: the levels are a second answer"
        );
    }

    /// A provider nobody describes gets no `efforts` key at all. The
    /// hand-written table answers «OpenAI-compatible» for anything it does not
    /// recognise, and repeating that here would have a caller send a level the
    /// model may reject.
    #[test]
    fn the_models_report_says_nothing_about_efforts_it_does_not_know() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        write_models_fixture(
            dir.path(),
            &["m1".to_string(), "m2".to_string()],
            "[connection]\nmode = \"direct\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
        );

        let report = models_report(Some(dir.path()), None);
        let prueba = report["direct"]
            .as_array()
            .expect("a list of providers")
            .iter()
            .find(|entry| entry["id"] == "prueba")
            .expect("the configured provider is listed");
        assert!(
            prueba.get("efforts").is_none(),
            "nobody knows this model's ladder, so the report says nothing: {report}"
        );
    }

    /// The server is the one that knows the models only it carries, so its own
    /// ladders answer first for its models (`modelEffortValues` in
    /// `/api/backend`). A model it says nothing about is not given a ladder it
    /// never announced.
    #[test]
    fn the_models_report_says_the_efforts_the_server_announces() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let state = SERVER_STATE_TEXT.replace(
            "\"modelOutputTokens\": {\"qwen4-max-preview\": 32768},",
            "\"modelOutputTokens\": {\"qwen4-max-preview\": 32768},\n                \
             \"modelEffortValues\": {\"qwen4-max-preview\": [\"low\", \"high\"]},",
        );
        assert!(
            state.contains("modelEffortValues"),
            "the fixture grew the field"
        );
        let relay = FakeRelay::start("token-del-esfuerzo", state, |_| "hecho".into());
        write_models_fixture(
            dir.path(),
            &["m1".to_string()],
            &format!(
                "[connection]\nmode = \"server\"\nserver_url = \"{}\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
                relay.url
            ),
        );
        store_server_token("token-del-esfuerzo");

        let report = models_report(Some(dir.path()), None);
        let qwen = report["server"]["providers"]
            .as_array()
            .expect("the server's providers")
            .iter()
            .find(|provider| provider["id"] == "qwencloud")
            .expect("the active provider is listed");
        assert_eq!(
            qwen["efforts"]["qwen4-max-preview"],
            serde_json::json!(["low", "high"]),
            "the levels the server announced for its model: {report}"
        );
        assert_eq!(
            qwen["efforts"].as_object().map(serde_json::Map::len),
            Some(1),
            "and only for the model it described: {report}"
        );
    }

    /// The connection a launch resolved is part of the agent's identity, so it
    /// survives a restart exactly like its profile does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_summary_carries_the_connection_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime"))
                .with_state_dir(&state),
        );
        let provider = ScriptedProvider::new(vec![text("listo")]);
        let (name, session_id, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();
        let before = host
            .list()
            .into_iter()
            .find(|agent| agent.name == name)
            .expect("listed");
        assert_eq!(before.connection.as_deref(), Some("direct"));
        let _ = host
            .wait_stop(&[name], Some(Duration::from_secs(15)))
            .await
            .expect("the agent finishes");
        drop(host);

        let restarted = recovered_host(dir.path(), &state);
        let after = restarted
            .list()
            .into_iter()
            .find(|agent| agent.session_id == session_id)
            .expect("the record survives");
        assert_eq!(after.connection.as_deref(), Some("direct"));
    }

    /// A server-mode agent used to get the relay and nothing else: no web
    /// search, no GitHub, no mail, while the TUI on the same server had them
    /// all. The host hands its builder the same base and bearer the TUI does.
    #[test]
    fn a_server_mode_agent_carries_the_servers_tool_endpoint() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("token-de-la-tui", SERVER_STATE_TEXT, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);
        store_server_token("token-de-la-tui");

        let resolved =
            resolved_provider(&server_spec(dir.path(), "di algo")).expect("the server resolves");
        assert_eq!(resolved.connection, "server");
        assert_eq!(
            resolved.server_tool_base_url.as_deref(),
            Some(relay.url.as_str()),
            "the agent asks the server for its tools at the address the file names"
        );
        assert_eq!(
            resolved.server_auth_token.as_deref(),
            Some("token-de-la-tui"),
            "with the credential `/login` minted, the one the server accepts"
        );
    }

    // ------------------------------------------------------------------
    // Phase 1
    // ------------------------------------------------------------------

    /// 16-11 (Deck, point 3): `Start` only knew `cli` and `mcp`, so the Deck
    /// (or FenixPad, or anything else with a name of its own) could not say
    /// where an agent came from.
    #[test]
    fn any_short_name_is_a_valid_origin() {
        let dir = tempfile::tempdir().unwrap();
        let start = |origin: &str| Request::Start {
            worktree: None,
            prompt: "hola".into(),
            cwd: dir.path().to_string_lossy().to_string(),
            model: None,
            provider: None,
            mode: None,
            profile: None,
            connection: None,
            effort: None,
            name: None,
            max_cost: None,
            max_steps: None,
            origin: origin.into(),
            wait_replies: false,
            coauthor: true,
            tools: Vec::new(),
        };
        for origin in ["cli", "mcp", "deck", "fenixpad", "a", "deck-2"] {
            let spec = LaunchSpec::from_request(&start(origin)).unwrap();
            assert_eq!(spec.origin, origin);
        }
        // Surrounding spaces are not a reason to refuse one.
        assert_eq!(
            LaunchSpec::from_request(&start(" deck ")).unwrap().origin,
            "deck"
        );
        for origin in ["", "Deck", "fenix pad", "deck_2", "ñ", &"x".repeat(33)] {
            let error = LaunchSpec::from_request(&start(origin))
                .expect_err(&format!("«{origin}» is not a short name"))
                .to_string();
            assert!(error.contains("origen"), "unclear error for «{origin}»: {error}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fake_agent_finishes_and_the_session_carries_its_origin() {
        let dir = tempfile::tempdir().unwrap();
        let provider = ScriptedProvider::new(vec![text("hecho: 2+2=4")]);
        let host = host_with(dir.path());
        let (name, session_id, queued) = host
            .start_with_test_provider(
                spec(dir.path(), "suma"),
                provider,
                "fake",
                "fake-model",
            )
            .unwrap();
        assert!(!queued);

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the agent must stop");
        match stop.body {
            StopKind::Finished { report } => {
                assert!(report.response.contains("2+2=4"));
            }
            other => panic!("expected finished, got {other:?}"),
        }

        let sessions = dir.path().join("sessions");
        let index = blazer_core::load_session_index_in_dir(&sessions).unwrap();
        let entry = index
            .iter()
            .find(|entry| entry.id == session_id)
            .expect("the session must be indexed");
        assert_eq!(entry.origin.as_deref(), Some("cli"));
    }

    /// 16-11 (Deck, point 2): the report glued every loose text of the turn
    /// together with nothing in between — «Voy a leerlo.Hecho» — and the final
    /// answer came last, buried. It is the turn's last message, and only that.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_report_is_the_turns_last_message_not_every_text_of_the_turn() {
        let dir = tempfile::tempdir().unwrap();
        let call = tool_call_with_cwd("bash", serde_json::json!({ "command": "echo hola" }), dir.path());
        let provider = ScriptedProvider::new(vec![
            text(&format!("Voy a leer el fichero.\n{call}")),
            text("Hecho: el fichero dice hola."),
        ]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(
                spec(dir.path(), "lee el fichero"),
                provider,
                "fake",
                "fake-model",
            )
            .unwrap();

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the agent must stop");
        match stop.body {
            StopKind::Finished { report } => assert_eq!(
                report.response, "Hecho: el fichero dice hola.",
                "the report is the final answer, not the turn's loose texts"
            ),
            other => panic!("expected finished, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dangerous_command_stops_for_permission_and_is_not_executed() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("should-not-exist");
        // Critical in the current classifier (pipe to shell), and inert if it
        // ever ran: port 9 on localhost is the discard port.
        let command = "curl -s http://127.0.0.1:9/nope | sh";
        let call = tool_call_with_cwd("bash", serde_json::json!({ "command": command }), dir.path());
        let provider = ScriptedProvider::new(vec![text(&call), text("no puedo ejecutarlo")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(
                spec(dir.path(), "ejecuta"),
                provider.clone(),
                "fake",
                "fake-model",
            )
            .unwrap();

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("a stop must arrive");
        match stop.body {
            StopKind::Permission {
                tool,
                answerable,
                ref args,
                ..
            } => {
                assert_eq!(tool, "bash");
                assert!(!answerable, "nobody was there to answer");
                assert!(args["command"].as_str().unwrap().contains("curl"));
            }
            other => panic!("expected a permission stop, got {other:?}"),
        }
        let finished = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the agent must finish after the refusal");
        assert!(
            matches!(finished.body, StopKind::Finished { .. }),
            "expected finished, got {:?}",
            finished.body
        );
        assert!(!target.exists());

        // The model must have been told why, not left guessing.
        let inputs = provider.inputs.lock().unwrap();
        let second = inputs.get(1).expect("the agent must take a second step");
        let joined = format!("{:?}", second.messages);
        assert!(
            joined.contains("no hay nadie") || joined.contains("No se ejecutó"),
            "the refusal reason must reach the model: {joined}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_denied_permission_with_reason_reaches_the_model() {
        let dir = tempfile::tempdir().unwrap();
        // `skill_write` asks for approval in every mode and is a local tool,
        // so this exercises the waiting path without a risky shell command.
        let call = "<tool_call>{\"name\": \"skill_write\", \"arguments\": {\"name\": \"prueba\", \"description\": \"x\", \"body\": \"# prueba\"}}</tool_call>";
        let provider = ScriptedProvider::new(vec![text(call), text("vale, sin skill")]);
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "prueba");
        launch.wait_replies = true;
        let (name, _, _) = host
            .start_with_test_provider(launch, provider.clone(), "fake", "fake-model")
            .unwrap();

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .unwrap_or_else(|| {
                panic!(
                    "permission stop; agentes: {:?}; inputs: {}",
                    host.list(),
                    provider.inputs.lock().unwrap().len()
                )
            });
        let id = match stop.body {
            StopKind::Permission {
                id, answerable, ..
            } => {
                assert!(answerable);
                id
            }
            other => panic!("expected permission, got {other:?}"),
        };
        host.reply(&name, &id, "deny", Some("no toques sudo".into()), None)
            .unwrap();
        let finished = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("finished");
        assert!(matches!(finished.body, StopKind::Finished { .. }));

        let inputs = provider.inputs.lock().unwrap();
        let joined = format!("{:?}", inputs.last().unwrap().messages);
        assert!(
            joined.contains("no toques sudo"),
            "the reason must reach the model: {joined}"
        );
    }

    /// Lote 232, punto 1: escribir a un agente que trabaja no corta lo que está
    /// haciendo. `send` mandaba siempre `HostMessage::Steer`, que dispara el
    /// token de la herramienta en vuelo: un `cargo build` se quedaba en «Command
    /// cancelled: the turn was stopped» y el modelo leía que su comando había
    /// fallado. Un mensaje espera al hueco entre dos herramientas.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_message_to_a_working_agent_waits_between_tools_and_does_not_cut_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("marker.txt");
        let call = tool_call_with_cwd(
            "bash",
            serde_json::json!({ "command": "sleep 2; echo hola > marker.txt" }),
            dir.path(),
        );
        let provider = ScriptedProvider::new(vec![text(&call), text("hecho, con el aviso leído")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(
                spec(dir.path(), "lanza la orden"),
                provider.clone(),
                "fake",
                "fake-model",
            )
            .unwrap();

        // Let the command get going before anybody writes to the agent.
        let in_flight = wait_for(until(|| {
            listed_agent(&host, &name).is_some_and(|agent| {
                agent
                    .current
                    .as_deref()
                    .is_some_and(|current| current.contains("bash"))
            })
        }))
        .await;
        assert!(in_flight, "the command never started: {:?}", host.list());

        let delivery = host
            .send(&name, "no hace falta que sigas con eso", false)
            .expect("a working agent takes a message");
        assert_eq!(
            delivery,
            SendDelivery::BetweenTools,
            "a message that does not interrupt is read between two tools"
        );

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(30)))
            .await
            .expect("the turn ends");
        assert!(
            matches!(stop.body, StopKind::Finished { .. }),
            "nothing failed: {:?}",
            stop.body
        );
        assert!(
            marker.exists(),
            "the command in flight finished: a message must not cut it"
        );

        let inputs = provider.inputs.lock().unwrap();
        let joined = format!("{:?}", inputs.last().unwrap().messages);
        assert!(
            joined.contains("no hace falta"),
            "the model must read the message: {joined}"
        );
        assert!(
            !joined.contains("Command cancelled"),
            "the command was not cancelled: {joined}"
        );
    }

    /// The other half of punto 1: when the caller asks for it, the message does
    /// cut the call or the command in flight, and the agent goes on with it.
    /// «Interrumpir» is a change of direction, not a failure: the stop that
    /// comes out of it is `finished`, never `error`, never `stopped`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_interrupting_message_cuts_the_command_and_the_agent_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("marker.txt");
        let call = tool_call_with_cwd(
            "bash",
            serde_json::json!({ "command": "sleep 30; echo hola > marker.txt" }),
            dir.path(),
        );
        let provider = ScriptedProvider::new(vec![text(&call), text("cambio de rumbo")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(
                spec(dir.path(), "lanza la orden"),
                provider.clone(),
                "fake",
                "fake-model",
            )
            .unwrap();

        assert!(
            wait_for(until(|| {
                listed_agent(&host, &name).is_some_and(|agent| {
                    agent
                        .current
                        .as_deref()
                        .is_some_and(|current| current.contains("bash"))
                })
            }))
            .await,
            "the command never started: {:?}",
            host.list()
        );

        // An interruption is asked for: the command in flight is cut and the
        // agent goes on with the words.
        host.send(&name, "deja eso y haz lo otro", true)
            .expect("a working agent takes an interruption");

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(30)))
            .await
            .expect("the turn ends");
        assert!(
            matches!(stop.body, StopKind::Finished { .. }),
            "an interruption is not a failure: {:?}",
            stop.body
        );
        assert!(
            !marker.exists(),
            "the command in flight was cut, as asked"
        );

        let inputs = provider.inputs.lock().unwrap();
        let joined = format!("{:?}", inputs.last().unwrap().messages);
        assert!(
            joined.contains("deja eso y haz lo otro"),
            "the agent goes on with the message: {joined}"
        );
    }

    /// Lote 232, punto 1, la carrera que se reportó: un `agent_reply allow`
    /// recién contestado y un mensaje que llega mientras el agente aún espera el
    /// permiso. El mensaje cortaba con el token de VIDA del agente, el turno
    /// moría y el aviso se quedaba sin leer, con el agente parado y nadie
    /// mirando. Un mensaje nunca deja al agente en `error`, y lo que llega justo
    /// al cerrar un turno arranca otro.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_message_that_lands_on_a_fresh_permission_starts_a_turn_and_never_errors() {
        let dir = tempfile::tempdir().unwrap();
        let call = tool_call_with_cwd(
            "bash",
            serde_json::json!({ "command": "sleep 2; echo hola > marker.txt" }),
            dir.path(),
        );
        let provider = ScriptedProvider::new(vec![
            text(&call),
            text("atendido el aviso"),
            text("y otra vez"),
        ]);
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "lanza la orden");
        // `ask`: every command waits for the person, which is the window the
        // report walked into.
        launch.mode = "ask".into();
        launch.wait_replies = true;
        let (name, _, _) = host
            .start_with_test_provider(launch, provider.clone(), "fake", "fake-model")
            .unwrap();

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(30)))
            .await
            .expect("a permission stop");
        let id = match stop.body {
            StopKind::Permission {
                id, answerable, ..
            } => {
                assert!(answerable);
                id
            }
            other => panic!("expected a permission stop, got {other:?}"),
        };

        // The message lands between the person's `allow` and the command, which
        // is the window the report walked into: it asks to interrupt, so it cuts
        // the wait instead of queueing behind a permission nobody may ever give.
        let delivery = host
            .send(&name, "espera, antes de eso, otra cosa", true)
            .expect("a message reaches an agent waiting for a permission");
        assert_eq!(
            delivery,
            SendDelivery::Interrupted,
            "it asked to cut, so it cut the wait"
        );
        // The person's `allow` and the message arrive together, the way the
        // report describes it: the answer is already given and the command has
        // not started. The interruption is first in the agent's channel, so it
        // is what the wait sees.
        let _ = host.reply(&name, &id, "allow", None, None);
        // The wait is over before the command runs: the agent has left the
        // permission it was parked on, so this is that window and not a lucky
        // interleaving.
        let left_the_wait = tokio::time::timeout(Duration::from_secs(5), until(|| {
            listed_agent(&host, &name).is_some_and(|agent| agent.status != "waiting_permission")
        }))
        .await
        .unwrap_or(false);
        assert!(left_the_wait, "the agent never left the permission it waited on");

        // Whatever the interleaving, the message ends up answered by a turn and
        // the agent never ends in `error`: not by dying on the lifetime token
        // with the words unread (the reported race), not by being left
        // «finished» with an empty report.
        let mut seen: Vec<String> = Vec::new();
        let answered = wait_for(async {
            loop {
                let Some(stop) = host
                    .wait_stop(&[name.clone()], Some(Duration::from_secs(10)))
                    .await
                else {
                    break false;
                };
                seen.push(format!("{:?}", stop.body));
                if matches!(stop.body, StopKind::Error { .. }) {
                    break false;
                }
                if let StopKind::Finished { report } = &stop.body {
                    if report.response.contains("atendido el aviso") {
                        break true;
                    }
                }
            }
        })
        .await;
        assert!(
            answered,
            "the message must be answered by a turn, and never end in error: {seen:?}"
        );

        let inputs = provider.inputs.lock().unwrap();
        let joined = format!(
            "{:?}",
            inputs.last().expect("the model is asked again").messages
        );
        assert!(
            joined.contains("espera, antes de eso"),
            "the message is read by the turn it lands on, or by a new one: {joined}"
        );
    }

    /// The other half of the promise: what is still waiting when the turn ends
    /// starts the next one. The turn is over (the status is a stop `resume`
    /// takes) and the words are still in the inbox, so they are read by a new
    /// turn instead of sitting there until somebody writes again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_message_still_waiting_when_the_turn_ends_starts_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let host = host_with(dir.path());
        let provider = ScriptedProvider::new(vec![text("leído al fin")]);
        {
            let mut state = host.lock();
            let mut slot = a_slot("agente-1", "finished");
            slot.spec.cwd = dir.path().to_path_buf();
            // What `send` leaves behind when the turn closes before reading it.
            let inbox = Arc::new(blazer_core::injection_box::InjectionBox::default());
            inbox.push(blazer_core::injection_box::PendingInjection {
                id: "agente-1-msg-1".into(),
                text: "esto se quedó sin leer".into(),
                note: None,
                images: Vec::new(),
                images_stored: false,
                locked: false,
                after_turn: false,
                steer: false,
            });
            slot.inbox = Some(inbox);
            state.agents.insert("agente-1".into(), slot);
        }
        host.attach_test_provider("agente-1", provider.clone(), "fake", "fake-model");

        host.deliver_what_waited("agente-1");

        let stop = host
            .wait_stop(&["agente-1".into()], Some(Duration::from_secs(15)))
            .await
            .expect("the new turn ends");
        match stop.body {
            StopKind::Finished { report } => {
                assert_eq!(report.response, "leído al fin", "the new turn answered");
            }
            other => panic!("expected the new turn to finish, got {other:?}"),
        }
        let inputs = provider.inputs.lock().unwrap();
        let joined = format!("{:?}", inputs.last().expect("a provider call").messages);
        assert!(
            joined.contains("esto se quedó sin leer"),
            "the words that waited are the new turn's: {joined}"
        );
    }

    /// Lote 232, punto 3: el modo de un agente ya lanzado se puede cambiar. Para
    /// uno parado, el turno nuevo arranca en ese modo; para uno que trabaja,
    /// desde la siguiente herramienta. `list` y `read` dicen el vigente, y el
    /// nombre se comprueba en la puerta como el de `agent_start`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mode_sent_to_a_stopped_agent_is_the_one_its_next_turn_runs_in() {
        let dir = tempfile::tempdir().unwrap();
        let call = tool_call_with_cwd("bash", serde_json::json!({ "command": "echo hola" }), dir.path());
        // `auto` runs it straight away; `ask` stops for a permission.
        let provider = ScriptedProvider::new(vec![text("listo"), text(&call), text("ya")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(
                spec(dir.path(), "hazlo"),
                provider.clone(),
                "fake",
                "fake-model",
            )
            .unwrap();
        assert!(wait_status(&host, &name, "finished").await);
        assert_eq!(
            listed_agent(&host, &name).map(|agent| agent.mode),
            Some("auto".to_string()),
            "the list says the mode it is in"
        );

        // A mode nobody knows is refused at the door, with the names that do.
        let refused = host
            .send_with_mode(&name, "sigue", false, Some("autoo"))
            .expect_err("a mode that does not exist is refused");
        assert!(
            refused.to_string().contains("autoo"),
            "the refusal names what it read: {refused}"
        );
        assert_eq!(
            listed_agent(&host, &name).map(|agent| agent.mode),
            Some("auto".to_string()),
            "a refused mode changes nothing"
        );

        let delivery = host
            .send_with_mode(&name, "ahora con cuidado", false, Some("ask"))
            .expect("a stopped agent takes a mode");
        assert_eq!(delivery, SendDelivery::NewTurn);
        assert_eq!(
            listed_agent(&host, &name).map(|agent| agent.mode),
            Some("ask".to_string()),
            "the list says the mode it is in now"
        );

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the new turn asks");
        assert!(
            matches!(stop.body, StopKind::Permission { .. }),
            "the new turn runs in `ask`, so the command waits for the person: {:?}",
            stop.body
        );
    }

    /// The other half of punto 3: a mode sent to an agent that is working is in
    /// force from its next tool. The turn in flight is not cut — nothing is
    /// asked to be cut — and the call that follows is judged in the new mode.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mode_sent_to_a_working_agent_is_in_force_from_the_next_tool() {
        let dir = tempfile::tempdir().unwrap();
        let first = tool_call_with_cwd(
            "bash",
            serde_json::json!({ "command": "sleep 1; echo uno" }),
            dir.path(),
        );
        let second = tool_call_with_cwd("bash", serde_json::json!({ "command": "echo dos" }), dir.path());
        let provider = ScriptedProvider::new(vec![text(&first), text(&second), text("fin")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(
                spec(dir.path(), "hazlo"),
                provider.clone(),
                "fake",
                "fake-model",
            )
            .unwrap();
        assert!(
            wait_for(until(|| {
                listed_agent(&host, &name).is_some_and(|agent| {
                    agent
                        .current
                        .as_deref()
                        .is_some_and(|current| current.contains("bash"))
                })
            }))
            .await,
            "the first command never started: {:?}",
            host.list()
        );

        let delivery = host
            .send_with_mode(&name, "a partir de ahora pregunta", false, Some("ask"))
            .expect("a working agent takes a mode");
        assert_eq!(
            delivery,
            SendDelivery::BetweenTools,
            "a mode is not a reason to cut anything"
        );

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(30)))
            .await
            .expect("a stop");
        assert!(
            matches!(stop.body, StopKind::Permission { .. }),
            "the second call is judged in `ask`: {:?}",
            stop.body
        );
        assert_eq!(
            listed_agent(&host, &name).map(|agent| agent.mode),
            Some("ask".to_string()),
            "the list says the mode in force"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_question_with_nobody_to_answer_is_rejected_and_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let call = "<tool_call>{\"name\": \"ask_user\", \"arguments\": {\"question\": \"¿qué hago?\", \"options\": [\"a\", \"b\"]}}</tool_call>";
        let provider = ScriptedProvider::new(vec![text(call), text("decidí yo")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "pregunta"), provider, "fake", "fake-model")
            .unwrap();
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("question stop");
        match stop.body {
            StopKind::Question { answerable, .. } => assert!(!answerable),
            other => panic!("expected a question stop, got {other:?}"),
        }
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("finished");
        match stop.body {
            StopKind::Finished { report } => {
                assert_eq!(report.questions.len(), 1);
                assert!(!report.questions[0].answered);
                assert!(report.questions[0]
                    .answer
                    .as_deref()
                    .unwrap_or_default()
                    .contains("No hay nadie"));
            }
            other => panic!("expected finished, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn push_is_denied_even_when_the_caller_approves_it() {
        let dir = tempfile::tempdir().unwrap();
        let call = "<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"git push origin main\"}}</tool_call>";
        let provider = ScriptedProvider::new(vec![text(call), text("no puedo")]);
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "publica");
        launch.wait_replies = true;
        let (name, _, _) = host
            .start_with_test_provider(launch, provider, "fake", "fake-model")
            .unwrap();
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("a stop");
        match stop.body {
            StopKind::Permission {
                answerable, ref args, ..
            } => {
                assert!(!answerable, "policy denials cannot be approved");
                assert!(args["command"].as_str().unwrap().contains("git push"));
            }
            other => panic!("expected a policy permission stop, got {other:?}"),
        }
        let finished = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the agent ends");
        if let StopKind::Finished { report } = finished.body {
            let permission = report
                .permissions
                .iter()
                .find(|note| note.tool == "bash")
                .expect("the push attempt must be recorded");
            assert_eq!(permission.decision, "denied_by_policy");
        }
    }

    // ------------------------------------------------------------------
    // Phase 2
    // ------------------------------------------------------------------

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_that_happened_without_a_watch_still_arrives_later() {
        let dir = tempfile::tempdir().unwrap();
        let provider = ScriptedProvider::new(vec![text("listo")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();
        // Nothing is watching yet; wait until the run has ended by polling the
        // queue. This is exactly the "nobody was connected" case.
        assert!(
            wait_for(async {
                loop {
                    if !host.drain_stops(&[name.clone()]).is_empty() {
                        // Put it back is impossible; instead assert it came out.
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await,
            "the stop must be waiting even with no watcher"
        );
    }

    // ------------------------------------------------------------------
    // Restart: the host's own records, not the session transcript, say what
    // was running when the process died.
    // ------------------------------------------------------------------
    fn write_state_record(
        state: &Path,
        name: &str,
        session_id: &str,
        cwd: &Path,
        status: &str,
    ) {
        let dir = state.join("agents");
        std::fs::create_dir_all(&dir).unwrap();
        let record = json!({
            "version": 1,
            "name": name,
            "session_id": session_id,
            "cwd": cwd.to_string_lossy(),
            "model": "fake-model",
            "provider": "fake",
            "mode": "auto",
            "profile": null,
            "origin": "cli",
            "started_at": "2026-11-15T00:00:00Z",
            "updated_at": "2026-11-15T00:00:00Z",
            "status": status,
            "max_cost": null,
            "max_steps": null,
            "wait_replies": false,
            "last_prompt": "hola",
            "crash_pending": false
        });
        std::fs::write(
            dir.join(format!("{session_id}.json")),
            serde_json::to_string_pretty(&record).unwrap(),
        )
        .unwrap();
    }

    fn recovered_host(root: &Path, state: &Path) -> Arc<Host> {
        Arc::new(
            Host::new(3)
                .with_sessions_root(root.join("sessions"))
                .with_mailbox_root(root.join("swarm-runtime"))
                .with_state_dir(state),
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_finished_stop_survives_the_host_that_produced_it() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime"))
                .with_state_dir(&state),
        );
        let provider = ScriptedProvider::new(vec![text("sobrevive")]);
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();
        // Let it finish without draining the stop, as a client that closed
        // before opening `watch` would.
        for _ in 0..200 {
            if host
                .list()
                .iter()
                .any(|agent| agent.name == name && agent.status == "finished")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(host);

        let restarted = recovered_host(dir.path(), &state);
        let stop = restarted
            .wait_stop(&[name], Some(Duration::from_secs(2)))
            .await
            .expect("the finished stop was not lost with the old host");
        match stop.body {
            StopKind::Finished { report } => assert_eq!(report.response, "sobrevive"),
            other => panic!("expected finished, got {other:?}"),
        }
        // Once delivered, the stop is gone from the record too: a later host
        // must not announce it again.
        let agent = restarted
            .list()
            .into_iter()
            .find(|agent| agent.name == "agente-1")
            .expect("listed");
        let raw = std::fs::read_to_string(
            state
                .join("agents")
                .join(format!("{}.json", agent.session_id)),
        )
        .unwrap();
        let record: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(record["pending_stops"], serde_json::json!([]));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_finished_agent_is_not_resurrected_as_crashed() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime"))
                .with_state_dir(&state),
        );
        let provider = ScriptedProvider::new(vec![text("listo")]);
        let (name, session_id, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();
        let _ = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("finished");

        let restarted = recovered_host(dir.path(), &state);
        let agent = restarted
            .list()
            .into_iter()
            .find(|agent| agent.name == name)
            .expect("the record persists");
        assert_eq!(agent.session_id, session_id);
        assert_eq!(agent.status, "finished");
        // The finished stop is still pending if nobody drained it; what must
        // never happen is that it comes back as `crashed`.
        if let Some(stop) = restarted
            .wait_stop(&[name], Some(Duration::from_millis(100)))
            .await
        {
            assert!(
                matches!(stop.body, StopKind::Finished { .. }),
                "a finished agent came back as {stop:?}"
            );
        }
    }

    /// 16-11 (Deck, point 1): after a restart the host remembered the agent's
    /// name and status, but nothing of what it had done — `list` showed no
    /// report, no cost and zero tokens, and `show` had no lines at all.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restarted_host_keeps_the_report_the_cost_and_the_lines() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime"))
                .with_state_dir(&state),
        );
        let provider = ScriptedProvider::new(vec![priced_answer("informe sobrevive", 1_000, None)]);
        let (name, session_id, _) = host
            .start_with_test_provider(
                spec(dir.path(), "x"),
                provider,
                "opencode-go",
                "deepseek-v4.1-flash",
            )
            .unwrap();
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the agent finishes");
        assert!(matches!(stop.body, StopKind::Finished { .. }));
        let before = host
            .list()
            .into_iter()
            .find(|agent| agent.name == name)
            .expect("listed");
        let report = before.report.clone().expect("the report is in memory");
        let cost = before.cost_usd.expect("the model is priced");
        let (_, lines) = host.show(&name, None).expect("the lines are in memory");
        assert!(!lines.is_empty(), "the run left no lines");
        drop(host);

        let restarted = recovered_host(dir.path(), &state);
        let after = restarted
            .list()
            .into_iter()
            .find(|agent| agent.session_id == session_id)
            .expect("the record survives");
        assert_eq!(
            after.report.as_ref().map(|report| report.response.clone()),
            Some(report.response.clone())
        );
        assert_eq!(after.cost_usd, Some(cost));
        assert_eq!(after.input_tokens, before.input_tokens);
        assert_eq!(after.output_tokens, before.output_tokens);
        assert_eq!(after.context_tokens, before.context_tokens);
        let (_, recovered) = restarted
            .show(&name, None)
            .expect("show after a restart must still have the lines");
        let texts = |traces: &[TraceRecord]| -> Vec<String> {
            traces.iter().map(|line| line.text.clone()).collect()
        };
        // The lines of a record are the last 200 of the run, so what comes back
        // is the conversation the run left in its session store: the answer it
        // ended with is in it, and more of it than the tail of the trace.
        assert!(
            texts(&recovered)
                .iter()
                .any(|text| text.contains(&report.response)),
            "the answer must survive the restart: {:?}",
            texts(&recovered)
        );
        assert!(
            texts(&recovered).len() > texts(&lines).len(),
            "the whole conversation, not the tail of the trace: {:?}",
            texts(&recovered)
        );
    }

    /// The report's question (183, §4, lote 4): a record keeps only the last
    /// 200 lines of a run, so `agent_read` of an agent that finished before
    /// this process started answered a tail — the prompt that started it was
    /// not in it at all, and neither was most of what it said. The session
    /// store has the whole conversation; that is what it is for.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn agent_read_reads_the_whole_conversation_of_a_finished_agent() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime"))
                .with_state_dir(&state),
        );
        let provider = ScriptedProvider::new(vec![text("la respuesta del agente")]);
        let (name, _, _) = host
            .start_with_test_provider(
                spec(dir.path(), "la pregunta del encargo"),
                provider,
                "fake",
                "fake-model",
            )
            .unwrap();
        host.wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the agent finishes");
        drop(host);

        let restarted = recovered_host(dir.path(), &state);
        let (_, conversation) = restarted
            .show(&name, None)
            .expect("the agent is still there after the restart");
        let texts: Vec<String> = conversation
            .iter()
            .map(|line| line.text.clone())
            .collect();
        assert!(
            texts.iter().any(|text| text == "la pregunta del encargo"),
            "the prompt that started the agent is missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "la respuesta del agente"),
            "the answer is missing: {texts:?}"
        );
        assert!(
            conversation.windows(2).all(|pair| pair[0].seq < pair[1].seq),
            "the lines come in the order the conversation was written"
        );
    }

    /// 16-11 (Deck, point 4): the ring on a key is a percentage of the window
    /// the agent works in, and a key says which profile it runs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_summary_carries_the_window_and_the_profile_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime"))
                .with_state_dir(&state),
        );
        let provider = ScriptedProvider::new(vec![text("listo")]);
        let mut launch = spec(dir.path(), "x");
        launch.profile = Some("rapido".into());
        let (name, session_id, _) = host
            .start_with_test_provider_in_window(
                launch,
                provider,
                "fake",
                "fake-model",
                1_000_000,
            )
            .unwrap();
        let before = host
            .list()
            .into_iter()
            .find(|agent| agent.name == name)
            .expect("listed");
        assert_eq!(before.context_window, Some(1_000_000));
        assert_eq!(before.profile.as_deref(), Some("rapido"));
        let _ = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the agent finishes");
        drop(host);

        let restarted = recovered_host(dir.path(), &state);
        let after = restarted
            .list()
            .into_iter()
            .find(|agent| agent.session_id == session_id)
            .expect("the record survives");
        assert_eq!(after.context_window, Some(1_000_000));
        assert_eq!(after.profile.as_deref(), Some("rapido"));
    }

    /// One ledger line, as the TUI and the host write them.
    fn ledger_line(
        id: &str,
        ts: &str,
        cost: Option<f64>,
    ) -> blazer_common::ledger::LedgerEntry {
        blazer_common::ledger::LedgerEntry {
            user: None,
            id: id.into(),
            ts: ts.into(),
            surface: "tui".into(),
            session_id: "s1".into(),
            subagent: false,
            parent_session: None,
            provider: "opencode-go".into(),
            model: "deepseek-v4.1-flash".into(),
            modality: blazer_common::ledger::Modality::Llm,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: 10,
            cached_input_tokens: None,
            cache_write_tokens: None,
            output_tokens: 5,
            latency_ms: None,
            cost_usd: cost,
            cost_source: if cost.is_some() {
                blazer_common::ledger::CostSource::Computed
            } else {
                blazer_common::ledger::CostSource::Unknown
            },
            cache: None,
            cache_diagnostics: None,
        }
    }

    /// 16-11 (Deck, point 5): the auxiliary screen shows what the day has
    /// cost, whoever spent it. A call with no known price is counted apart,
    /// never as a zero. Without a ledger there is no figure at all.
    ///
    /// Encargo 277: the day is the LOCAL one. With the zone fixed at +01:00,
    /// a call stamped 23:30Z already belongs to the next local day and one
    /// stamped 22:30Z still to the UTC day — cutting at the UTC day would
    /// count both for the same day. The clock and the zone are parameters,
    /// so the test does not depend on the machine's.
    #[test]
    fn todays_spend_counts_each_call_on_its_local_day() {
        use chrono::Datelike;
        assert_eq!(spend_today(None), (None, 0));

        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        // The last day of the current UTC month: every entry below is stamped
        // on that day, in the current UTC month's file, which `read_since`
        // always reads; locally the fixture already crosses into the next
        // month, so the month boundary is exercised too.
        let real_today = chrono::Utc::now().date_naive();
        let first_of_next = if real_today.month() == 12 {
            chrono::NaiveDate::from_ymd_opt(real_today.year() + 1, 1, 1)
        } else {
            chrono::NaiveDate::from_ymd_opt(real_today.year(), real_today.month() + 1, 1)
        }
        .unwrap();
        let day = first_of_next - chrono::Duration::days(1);
        let at = |hour: u32, minute: u32| {
            format!("{}T{hour:02}:{minute:02}:00Z", day.format("%Y-%m-%d"))
        };
        // 23:45Z on that day is 00:45 on the next one in +01:00: the local
        // day (and month) has already changed, the UTC one has not.
        let now = chrono::DateTime::parse_from_rfc3339(&at(23, 45))
            .unwrap()
            .with_timezone(&zone);

        let dir = tempfile::tempdir().unwrap();
        let ledger = blazer_common::ledger::Ledger::new(dir.path());
        // 00:30 locally on the next day: today.
        ledger
            .append(&ledger_line("late", &at(23, 30), Some(0.25)))
            .unwrap();
        // 23:30 locally on the UTC day: still yesterday locally.
        ledger
            .append(&ledger_line("early", &at(22, 30), Some(0.5)))
            .unwrap();
        ledger
            .append(&ledger_line("unpriced", &at(23, 45), None))
            .unwrap();
        // Another day altogether.
        let older = day - chrono::Duration::days(1);
        ledger
            .append(&ledger_line(
                "older",
                &format!("{}T10:00:00Z", older.format("%Y-%m-%d")),
                Some(9.0),
            ))
            .unwrap();

        let (total, unpriced) = spend_today_in_zone(Some(&ledger), now, &zone);
        assert_eq!(total, Some(0.25), "only the call past local midnight counts");
        assert_eq!(unpriced, 1);
    }

    #[test]
    fn a_running_record_left_on_disk_comes_back_as_crashed() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let session_id = "11111111-1111-4111-8111-111111111111";
        write_state_record(&state, "agente-1", session_id, dir.path(), "running");

        let host = recovered_host(dir.path(), &state);
        let agent = host
            .list()
            .into_iter()
            .find(|agent| agent.name == "agente-1")
            .expect("the record survives the process");
        assert_eq!(agent.session_id, session_id);
        assert_eq!(agent.status, "crashed");
        assert_eq!(agent.cwd, dir.path().to_string_lossy());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_crash_of_a_dead_host_is_a_pending_stop_for_watch() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let session_id = "22222222-2222-4222-8222-222222222222";
        write_state_record(&state, "agente-1", session_id, dir.path(), "running");

        let host = recovered_host(dir.path(), &state);
        let stop = host
            .wait_stop(&["agente-1".into()], Some(Duration::from_secs(2)))
            .await
            .expect("the crash is a pending stop");
        match stop.body {
            StopKind::Crashed { message } => {
                assert!(message.contains("anfitrión"), "message: {message}");
            }
            other => panic!("expected crashed, got {other:?}"),
        }
    }

    fn create_history(root: &Path, session_id: &str, truncated_tail: bool) {
        let sessions = root.join("sessions");
        let mut store = blazer_core::SessionStore::new_in_dir(&sessions, session_id).unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "hola".into(),
                ts: blazer_core::now_ts(),
                kind: None,
            })
            .unwrap();
        store
            .append(&blazer_core::SessionEntry::Assistant {
                content: "respuesta".into(),
                thinking: None,
                ts: blazer_core::now_ts(),
                input_tokens: None,
                output_tokens: None,
                model: Some("fake-model".into()),
                provider: Some("fake".into()),
                kind: None,
            })
            .unwrap();
        if truncated_tail {
            use std::io::Write;
            let path = sessions.join(session_id).join("conversation.jsonl");
            let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
            file.write_all(b"{\"type\":\"user\",\"content\":\"cort")
                .unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn send_to_a_crashed_agent_resumes_the_same_session() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let session_id = "33333333-3333-4333-8333-333333333333";
        create_history(dir.path(), session_id, false);
        write_state_record(&state, "agente-1", session_id, dir.path(), "running");

        let host = recovered_host(dir.path(), &state);
        let provider = ScriptedProvider::new(vec![text("retomado")]);
        host.attach_test_provider("agente-1", provider.clone(), "fake", "fake-model");
        // The recovered crash is its own pending stop; consume it before
        // looking at the resumed turn's stop.
        let _ = host.drain_stops(&["agente-1".into()]);
        host.send("agente-1", "sigue", false).unwrap();

        let stop = host
            .wait_stop(&["agente-1".into()], Some(Duration::from_secs(15)))
            .await
            .expect("the resumed turn finishes");
        assert!(matches!(stop.body, StopKind::Finished { .. }));
        let agent = host
            .list()
            .into_iter()
            .find(|agent| agent.name == "agente-1")
            .expect("still listed");
        assert_eq!(agent.session_id, session_id, "the same session is resumed");
        let inputs = provider.inputs.lock().unwrap();
        assert!(
            inputs.iter().any(|input| input
                .messages
                .iter()
                .any(|message| message.content.contains("hola"))),
            "the old history reached the resumed turn"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_truncated_last_line_does_not_prevent_resuming() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("runtime");
        let session_id = "44444444-4444-4444-8444-444444444444";
        create_history(dir.path(), session_id, true);
        write_state_record(&state, "agente-1", session_id, dir.path(), "running");

        let host = recovered_host(dir.path(), &state);
        let provider = ScriptedProvider::new(vec![text("tras la línea rota")]);
        host.attach_test_provider("agente-1", provider.clone(), "fake", "fake-model");
        let _ = host.drain_stops(&["agente-1".into()]);
        host.send("agente-1", "continúa", false).unwrap();

        let stop = host
            .wait_stop(&["agente-1".into()], Some(Duration::from_secs(15)))
            .await
            .expect("the turn runs despite the truncated line");
        assert!(matches!(stop.body, StopKind::Finished { .. }));
        assert!(
            !provider.inputs.lock().unwrap().is_empty(),
            "the model was called with the readable history"
        );
        let loaded = blazer_core::load_protocol_session(&dir.path().join("sessions"), session_id);
        assert!(loaded.is_ok(), "the session still loads: {loaded:?}");
    }

    // ------------------------------------------------------------------
    // Server mode (encargo 42): the host talks to `blazer-server` the way the
    // TUI does, against a fake relay that demands the account token.
    // ------------------------------------------------------------------

    use std::io::{Read, Write};

    const SERVER_STATE_TEXT: &str = r#"{
        "activeProviderId": "qwencloud",
        "activeProviderLabel": "Qwen",
        "activeModel": "qwen4-max-preview",
        "activeToolMode": "text",
        "providers": [
            {
                "id": "qwencloud",
                "label": "Qwen",
                "provider": "openai",
                "baseUrl": "https://qwen.example",
                "activeModel": "qwen4-max-preview",
                "models": ["qwen4-max-preview"],
                "contextSize": 262144,
                "modelContextSizes": {"qwen4-max-preview": 262144},
                "modelOutputTokens": {"qwen4-max-preview": 32768},
                "visionSupported": false
            },
            {
                "id": "deepseek",
                "label": "DeepSeek",
                "provider": "openai",
                "baseUrl": "https://deepseek.example",
                "activeModel": "deepseek-v4.1-flash",
                "models": ["deepseek-v4.1-flash"],
                "contextSize": 1000000,
                "modelContextSizes": {"deepseek-v4.1-flash": 1000000},
                "modelOutputTokens": {"deepseek-v4.1-flash": 8192},
                "visionSupported": true,
                "configured": true
            }
        ]
    }"#;

    /// What `/api/memory/project:<slug>` answers: one note of the project's
    /// memory, named the way `memory_read` takes it (`shared:decisiones.md`).
    const SHARED_MEMORY_INDEX: &str =
        r#"[{"name":"decisiones.md","title":"Decisiones del proyecto"}]"#;

    #[derive(Clone, Debug)]
    struct RelayCall {
        path: String,
        authorization: Option<String>,
        body: serde_json::Value,
    }

    /// A `blazer-server` stand-in: `/api/backend`, `/api/backend/model-metadata`,
    /// the project's memory index and the SSE relay, all behind the bearer the
    /// real one demands. Every call is recorded so a test can say what actually
    /// went over the wire.
    struct FakeRelay {
        url: String,
        calls: Arc<StdMutex<Vec<RelayCall>>>,
    }

    impl FakeRelay {
        fn start(
            token: &'static str,
            state: impl Into<String>,
            answer: fn(&serde_json::Value) -> String,
        ) -> Self {
            let state = state.into();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let calls: Arc<StdMutex<Vec<RelayCall>>> = Arc::new(StdMutex::new(Vec::new()));
            let recorded = Arc::clone(&calls);
            std::thread::spawn(move || {
                while let Ok((mut stream, _)) = listener.accept() {
                    let Some(call) = read_relay_call(&mut stream) else {
                        continue;
                    };
                    recorded.lock().unwrap().push(call.clone());
                    let authorized = call.authorization.as_deref() == Some(token)
                        || call.authorization.as_deref() == Some(&format!("Bearer {}", token));
                    let (status, content_type, body) = if !authorized {
                        ("401 Unauthorized", "application/json", "{}".to_string())
                    } else if call.path.starts_with("/api/backend/model-metadata") {
                        (
                            "200 OK",
                            "application/json",
                            r#"{"providerId":"x","model":"y","toolMode":"native"}"#.to_string(),
                        )
                    } else if call.path == "/api/backend" {
                        ("200 OK", "application/json", state.to_string())
                    } else if call.path.starts_with("/api/memory/project:") {
                        (
                            "200 OK",
                            "application/json",
                            SHARED_MEMORY_INDEX.to_string(),
                        )
                    } else if call.path.starts_with("/v1/chat/completions") {
                        let text = answer(&call.body);
                        (
                            "200 OK",
                            "text/event-stream",
                            format!(
                                "data: {}\n\ndata: [DONE]\n\n",
                                serde_json::json!({
                                    "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": "stop"}]
                                })
                            ),
                        )
                    } else {
                        ("404 Not Found", "application/json", "{}".to_string())
                    };
                    let reply = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes());
                }
            });
            Self { url, calls }
        }

        fn chat_calls(&self) -> Vec<RelayCall> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.path.starts_with("/v1/chat/completions"))
                .cloned()
                .collect()
        }
    }

    fn read_relay_call(stream: &mut std::net::TcpStream) -> Option<RelayCall> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
        let mut lines = head.lines();
        let request_line = lines.next().unwrap_or_default().to_string();
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_string();
        let mut authorization = None;
        let mut content_length = 0usize;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_string();
            if name == "authorization" {
                authorization = Some(value);
            } else if name == "content-length" {
                content_length = value.parse().unwrap_or(0);
            }
        }
        let mut body = buffer[header_end..].to_vec();
        while body.len() < content_length {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        let body = serde_json::from_slice::<serde_json::Value>(&body)
            .unwrap_or(serde_json::Value::Null);
        Some(RelayCall {
            path,
            authorization,
            body,
        })
    }

    /// A `client.toml` that puts the host in server mode against `relay`, with
    /// a provider key in `api_key` — the credential the host used to send to a
    /// relay that is behind the accounts layer.
    fn write_server_connection(dir: &Path, relay: &FakeRelay) {
        let toml = format!(
            "[connection]\nmode = \"server\"\nserver_url = \"{}\"\napi_key = \"clave-de-proveedor\"\nmodel_name = \"qwen4-max-preview\"\n",
            relay.url
        );
        std::fs::write(dir.join("blazer-client.toml"), toml).unwrap();
    }

    fn store_server_token(token: &str) {
        blazer_common::auth::store_provider_api_key("tui", "blazer-server", token)
            .expect("the auth store is writable");
    }

    fn server_spec(dir: &Path, prompt: &str) -> LaunchSpec {
        LaunchSpec {
            worktree: None,
            provider: None,
            model: None,
            ..spec(dir, prompt)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_host_sends_the_servers_own_token_to_the_relay() {
        // The relay is behind `api_auth::require_token`, and the credential a
        // server-mode run needs is the one `/login` minted — not the provider
        // key sitting in `client.toml`. Sending that one is a 401 on the first
        // request, which is how every `blazer run` in server mode failed.
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("token-de-la-tui", SERVER_STATE_TEXT, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);
        store_server_token("token-de-la-tui");

        let host = host_with(dir.path());
        let (name, _, _) = host
            .start(server_spec(dir.path(), "di algo"))
            .expect("the server-mode agent starts");
        host.wait_stop(&[name], Some(Duration::from_secs(20)))
            .await
            .expect("the agent must stop");

        let calls = relay.chat_calls();
        let first = calls.first().expect("the agent called the relay");
        assert_eq!(
            first.authorization.as_deref(),
            Some("Bearer token-de-la-tui"),
            "the relay must receive the logged-in token, not the provider key"
        );
    }

    /// The headless host's calls name their conversation too, even though its
    /// relay client is built without one (`relay_client`, not
    /// `relay_client_for`).
    ///
    /// It matters twice: without an id the relay cannot keep the run in the
    /// llama-server slot that holds its cache, and it cannot book the call at
    /// all (`booked_stream` writes a line only when a conversation is named) —
    /// while the agent itself does not book it either, because in server mode it
    /// is `billed_by_relay`. A top-level agent has no parent to name.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_agent_names_its_own_conversation_to_the_relay() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("token-de-la-tui", SERVER_STATE_TEXT, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);
        store_server_token("token-de-la-tui");

        let host = host_with(dir.path());
        let (name, _, _) = host
            .start(server_spec(dir.path(), "di algo"))
            .expect("the server-mode agent starts");
        host.wait_stop(&[name], Some(Duration::from_secs(20)))
            .await
            .expect("the agent must stop");

        let calls = relay.chat_calls();
        let first = calls.first().expect("the agent called the relay");
        let session = first
            .body
            .get("blazer_session_id")
            .and_then(|id| id.as_str())
            .unwrap_or_default();
        assert!(
            !session.trim().is_empty(),
            "a relayed call with no conversation is a call nobody books: {}",
            first.body
        );
        assert!(
            first.body.get("blazer_session_parent").is_none(),
            "a top-level agent has no parent to name: {}",
            first.body
        );
    }

    /// Decided on 30-11: «Agentes del MCP: no en la web. Locales, efímeros, con el
    /// control remoto apagado». The remote control is a TUI channel — one
    /// owner socket that announces a session to the server, which then lists
    /// it as remote — and the MCP host never had it: no `/remote` order, no
    /// `RemoteLink`, and its own protocol (`agent_bus.rs`) has no order to
    /// change a session's mode or take a snapshot, which is what offering one
    /// would need. This pins that shut: a host agent started the way the MCP
    /// starts them may talk to the relay (a model request) and must not open
    /// the remote control's socket behind the person's back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_agent_is_never_announced_to_the_server() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("token-de-la-tui", SERVER_STATE_TEXT, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);
        store_server_token("token-de-la-tui");

        let host = host_with(dir.path());
        let mut spec = server_spec(dir.path(), "di algo");
        spec.origin = "mcp".into();
        let (name, _, _) = host.start(spec).expect("the MCP agent starts");
        host.wait_stop(&[name.clone()], Some(Duration::from_secs(20)))
            .await
            .expect("the agent must stop");

        let paths: Vec<String> = relay
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.path.clone())
            .collect();
        // Not an empty list: the agent really talked to the server (its model
        // request went through the relay), so the check below is over traffic.
        assert!(
            paths.iter().any(|path| path.starts_with("/v1/chat/completions")),
            "the server-mode agent reached the relay: {paths:?}"
        );
        assert!(
            paths.iter().all(|path| !path.starts_with("/ws/remote")),
            "a host agent opened the remote control's socket: {paths:?}"
        );

        // And it does not wear the marker the server paints remote sessions
        // with: an MCP agent is nobody's remote session.
        let (summary, _) = host
            .show(&name, None)
            .expect("the agent is still on record after it stopped");
        assert_eq!(summary.origin, blazer_core::MCP_ORIGIN);
        assert_ne!(
            summary.origin,
            blazer_common::remote_session::REMOTE_ORIGIN,
            "the remote marker belongs to a TUI session offered to the server"
        );

        // Where it is seen instead: the MCP's own list reads `host.list()`
        // (`Request::List` in `mcp_stdio.rs`), so the agent is there after it
        // stopped and the person's picker is not the only place it could be.
        let listed = host.list();
        assert!(
            listed.iter().any(|agent| agent.name == name),
            "the agent is gone from the MCP's own list: {listed:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_mode_request_names_the_provider_and_model_it_is_addressed_to() {
        // `blazer run --provider X --model Y` used to lose the provider: the
        // host only ever sent the model, and the relay routes by the pair. A
        // bare model two providers share then went to whichever was active.
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("t0k", SERVER_STATE_TEXT, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);
        store_server_token("t0k");

        let host = host_with(dir.path());
        let mut spec = server_spec(dir.path(), "di algo");
        spec.provider = Some("deepseek".into());
        spec.model = Some("deepseek-v4.1-flash".into());
        let (name, _, _) = host.start(spec).expect("the agent starts");
        host.wait_stop(&[name.clone()], Some(Duration::from_secs(20)))
            .await
            .expect("the agent must stop");

        let calls = relay.chat_calls();
        let first = calls.first().expect("the agent called the relay");
        assert_eq!(
            first.body.get("provider_id").and_then(|v| v.as_str()),
            Some("deepseek"),
            "the request must name the provider the flag asked for"
        );
        assert_eq!(
            first.body.get("model").and_then(|v| v.as_str()),
            Some("deepseek-v4.1-flash")
        );
        let (summary, _) = host.show(&name, None).expect("the agent exists");
        assert_eq!(summary.provider.as_deref(), Some("deepseek"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_provider_the_server_does_not_have_fails_before_anything_runs() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("t0k", SERVER_STATE_TEXT, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);
        store_server_token("t0k");

        let host = host_with(dir.path());
        let mut spec = server_spec(dir.path(), "di algo");
        spec.provider = Some("no-existe".into());
        let error = host.start(spec).expect_err("the launch is refused");
        let message = format!("{error:#}");
        assert!(
            message.contains("el servidor no tiene el proveedor «no-existe»"),
            "the error names the provider in Spanish: {message}"
        );
        assert!(
            message.contains("qwencloud") && message.contains("deepseek"),
            "and the ones the server does have: {message}"
        );
        assert!(
            relay.chat_calls().is_empty(),
            "nothing was sent to the relay"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_mode_run_without_a_credential_says_what_to_do() {
        // The old path sent `client.toml`'s key and let the relay answer 401
        // mid-turn, which reads as a model failure, not as "log in".
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("t0k", SERVER_STATE_TEXT, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);

        let host = host_with(dir.path());
        let error = host
            .start(server_spec(dir.path(), "di algo"))
            .expect_err("the launch is refused");
        let message = format!("{error:#}");
        assert!(
            message.contains("no hay sesión iniciada con el servidor"),
            "the error says what is missing: {message}"
        );
        assert!(
            message.contains("abre la TUI"),
            "and what to do about it: {message}"
        );
        assert!(
            relay.calls.lock().unwrap().is_empty(),
            "nothing reached the server"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_server_decides_the_tool_protocol_and_the_request_carries_it_natively() {
        // In server mode the protocol belongs to the server (`/api/backend`
        // says `activeToolMode`). The host used to leave it unset, so every
        // server-mode agent ran the text protocol: a model trained on native
        // calls answered with its own markup and the turn ended there.
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let native_state = SERVER_STATE_TEXT.replace(
            "\"activeToolMode\": \"text\"",
            "\"activeToolMode\": \"native\"",
        );
        let relay = FakeRelay::start("t0k", native_state, |_| "hecho".into());
        write_server_connection(dir.path(), &relay);
        store_server_token("t0k");

        let host = host_with(dir.path());
        let (name, _, _) = host
            .start(server_spec(dir.path(), "di algo"))
            .expect("the agent starts");
        host.wait_stop(&[name], Some(Duration::from_secs(20)))
            .await
            .expect("the agent must stop");

        let calls = relay.chat_calls();
        let first = calls.first().expect("the agent called the relay");
        assert!(
            first
                .body
                .get("tools")
                .and_then(|v| v.as_array())
                .is_some_and(|tools| !tools.is_empty()),
            "a native-mode agent must advertise its tools natively"
        );
    }

    /// The parent answers by asking for a child on the `rapido` profile
    /// (another server provider); the child answers with text. A second parent
    /// request already carrying the child's result closes the turn.
    fn answer_by_server_provider(body: &serde_json::Value) -> String {
        let provider = body
            .get("provider_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if provider == "deepseek" {
            return "resultado del hijo".into();
        }
        if serde_json::to_string(body)
            .unwrap_or_default()
            .contains("resultado del hijo")
        {
            return "listo".into();
        }
        // Lote 262: sub_agent is deferred, so its call is validated against
        // the published schema, which requires `type` (the profile overrides
        // it at runtime, but the schema still asks for it). The scripted call
        // speaks the published contract.
        "<tool_call>{\"name\": \"sub_agent\", \"arguments\": {\"type\": \"execute\", \"profile\": \"rapido\", \"task\": \"tarea del hijo\", \"mode\": \"blocking\"}}</tool_call>".into()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_child_on_another_server_provider_reaches_it_through_the_relay() {
        // The reported case: a parent on a model only the server has (Qwen4 Max
        // Preview) handing work to DeepSeek children. The host gave its agent
        // an empty provider catalog, so the child died with "provider
        // 'deepseek' is not available to the parent runtime".
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let relay = FakeRelay::start("t0k", SERVER_STATE_TEXT, answer_by_server_provider);
        write_server_connection(dir.path(), &relay);
        store_server_token("t0k");
        // The profile is how a parent names a provider other than its own.
        std::fs::write(
            dir.path().join("blazer-server.toml"),
            "[agents.rapido]\nbase = \"execute\"\nprovider = \"deepseek\"\nmodel = \"deepseek-v4.1-flash\"\n",
        )
        .unwrap();

        let host = host_with(dir.path());
        let (name, _, _) = host
            .start(server_spec(dir.path(), "delega en un hijo"))
            .expect("the parent starts");
        let stop = host
            .wait_stop(&[name], Some(Duration::from_secs(40)))
            .await
            .expect("the parent finishes after the child reports");
        match stop.body {
            StopKind::Finished { report } => assert!(
                report.response.contains("listo") || report.response.contains("resultado del hijo"),
                "the parent saw the child's result: {}",
                report.response
            ),
            other => panic!("expected finished, got {other:?}"),
        }

        let calls = relay.chat_calls();
        let child = calls
            .iter()
            .find(|call| call.body.get("provider_id").and_then(|v| v.as_str()) == Some("deepseek"))
            .unwrap_or_else(|| {
                let sent: Vec<_> = calls
                    .iter()
                    .map(|call| call.body.get("provider_id").cloned())
                    .collect();
                panic!("the child's request reached the relay; providers sent: {sent:?}")
            });
        assert_eq!(
            child.body.get("model").and_then(|v| v.as_str()),
            Some("deepseek-v4.1-flash")
        );
        assert_eq!(
            child.authorization.as_deref(),
            Some("Bearer t0k"),
            "the child goes through the same authenticated relay"
        );
        assert!(
            child
                .body
                .get("tools")
                .and_then(|v| v.as_array())
                .is_some_and(|tools| !tools.is_empty()),
            "the child asked the server for its own tool protocol (native)"
        );
    }

    // ------------------------------------------------------------------
    // Sub-agents: the parent stays reachable after its first turn, and a
    // child's result wakes it through the same core loop the server uses.
    // ------------------------------------------------------------------
    struct RoutingProvider {
        inputs: StdMutex<Vec<ChatInput>>,
    }

    impl RoutingProvider {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                inputs: StdMutex::new(Vec::new()),
            })
        }
    }

    impl LlmProvider for RoutingProvider {
        fn health(
            &self,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            self.inputs.lock().unwrap().push(input.clone());
            let mut text = input.system.clone();
            for message in &input.messages {
                text.push('\n');
                text.push_str(&message.content);
            }
            let answer = if text.contains("sub_agent_result") {
                "el padre recibió el resultado"
            } else if text.contains("tarea del hijo") {
                "resultado del hijo"
            } else if text.contains("delega en un hijo") {
                "<tool_call>{\"name\": \"sub_agent\", \"arguments\": {\"type\": \"execute\", \"task\": \"tarea del hijo\", \"mode\": \"async\", \"name\": \"hijo\"}}</tool_call>"
            } else {
                "lanzo el hijo y espero"
            };
            let (tx, rx) = mpsc::channel(8);
            let answer = answer.to_string();
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamEvent::Token { content: answer })
                    .await;
                let _ = tx.send(done()).await;
            });
            rx
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_child_result_wakes_the_parent_and_the_parent_finishes() {
        // The core writes each sub-agent's sidecar under `blazer_dir()`, not
        // under the host's sessions root. Without this guard the test wrote
        // `sessions/subagent/<id>/agent.json` into the real ~/.blazer, and it
        // failed now and then when another test moved HOME at the same time.
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let provider = RoutingProvider::new();
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(
                spec(dir.path(), "delega en un hijo"),
                provider.clone(),
                "fake",
                "fake-model",
            )
            .unwrap();

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(30)))
            .await
            .expect("the parent must finish after the child reports");
        match stop.body {
            StopKind::Finished { report } => {
                assert!(
                    report.response.contains("el padre recibió el resultado"),
                    "the parent's final answer came after the wake: {}",
                    report.response
                );
            }
            other => panic!("expected finished, got {other:?}"),
        }

        let (summary, _) = host.show(&name, None).expect("the parent exists");
        // El nombre del hijo es siempre una estrella; «hijo» es la etiqueta del
        // encargo que propuso el coordinador, y es como se le reconoce (lote 226).
        assert!(
            summary
                .children
                .iter()
                .any(|child| child.label.as_deref() == Some("hijo")),
            "the child hangs under the parent: {:?}",
            summary.children
        );
        let inputs = provider.inputs.lock().unwrap();
        assert!(
            inputs
                .iter()
                .any(|input| input.messages.iter().any(|message| message
                    .content
                    .contains("resultado del hijo"))),
            "the child result reached the parent's context"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_host_closes_itself_when_no_agent_or_client_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let provider = ScriptedProvider::new(vec![text("listo")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();
        let _ = host
            .wait_stop(&[name], Some(Duration::from_secs(15)))
            .await
            .expect("the agent finishes");
        // Finished agents stay in the map so `list` can show recent work, but
        // the host is free to close: it asks about live work, not map size.
        assert!(!host.is_empty(), "the recent agent is still listed");
        assert!(
            host.is_idle(),
            "a host whose only agents are finished has nothing to serve"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_host_stays_up_while_an_agent_is_still_starting_and_closes_after_it_stops() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let host = host_with(dir.path());
        let provider = Arc::new(BlockingProvider::new());
        let (name, _, _) = host
            .start_with_test_provider(
                spec(dir.path(), "tarda en arrancar"),
                provider.clone(),
                "fake",
                "fake-model",
            )
            .unwrap();
        // The runner is inside its first provider call: a live slot exists
        // but no client does, which is the window that must not close the
        // host.
        for _ in 0..100 {
            if provider.started() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(provider.started() > 0, "the agent reached the provider");
        assert!(!host.is_idle(), "a running slot means the host has work");

        let shutdown = CancellationToken::new();
        let server = tokio::spawn({
            let host = host.clone();
            let paths = paths.clone();
            let shutdown = shutdown.clone();
            async move { serve(paths, host, shutdown, true).await }
        });
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // A client that connects and vanishes, like a `run` that never got
        // to open its watch: the host must still be there when it looks.
        drop(connect(&paths).await.expect("the host is listening"));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !server.is_finished(),
            "the host closed while the agent was still starting"
        );

        provider.release();
        let stop = host
            .wait_stop(&[name], Some(Duration::from_secs(15)))
            .await
            .expect("the agent finishes");
        assert!(matches!(stop.body, StopKind::Finished { .. }));
        // The join result is not what this asserts: the host task finished.
        let _ = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("the host closes once nothing is live and no client remains");
    }

    /// 17-11, seen on Windows: `ensure_host` connects once to see whether a
    /// host is there and drops that connection at once; the real request
    /// connects right after. An idle host saw its last client leave and closed
    /// in between, so the request found no pipe. A host with nothing to do
    /// waits a moment without clients before it goes.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_idle_host_does_not_close_between_a_probe_and_the_real_request() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("agentes"));
        let host = Arc::new(Host::new(3).with_state_dir(dir.path().join("estado")));
        let shutdown = CancellationToken::new();
        let server = tokio::spawn({
            let host = host.clone();
            let paths = paths.clone();
            let shutdown = shutdown.clone();
            async move { serve(paths, host, shutdown, true).await }
        });
        for _ in 0..100 {
            if paths.socket_path().exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        drop(connect(&paths).await.expect("the probe connects"));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            connect(&paths).await.is_ok(),
            "the request right after the probe finds the host"
        );

        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("an idle host still closes once nobody comes back")
            .unwrap()
            .unwrap();
    }

    /// A socket that plays host: one request per connection, and the first
    /// `drops` connections are closed without an answer — a host that went
    /// away mid-request. The rest are answered with `Ok`. Returns the request
    /// lines it read.
    #[cfg(unix)]
    fn fake_host(paths: &RuntimePaths, drops: usize) -> Arc<StdMutex<Vec<String>>> {
        std::fs::create_dir_all(&paths.dir).unwrap();
        // A real host leaves the credential before it listens; a client without
        // one does not send its order (26.2), so the fake host leaves one too.
        paths.write_token().unwrap();
        let listener = tokio::net::UnixListener::bind(paths.socket_path()).unwrap();
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let recorder = Arc::clone(&seen);
        tokio::spawn(async move {
            let mut dropped = 0;
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut line = Vec::new();
                let mut one = [0u8; 1];
                loop {
                    match stream.read(&mut one).await {
                        Ok(0) => break,
                        Ok(_) if one[0] == b'\n' => break,
                        Ok(_) => line.push(one[0]),
                        Err(_) => break,
                    }
                }
                if line.is_empty() {
                    continue;
                }
                recorder
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&line).to_string());
                if dropped < drops {
                    dropped += 1;
                    // Gone without an answer.
                    continue;
                }
                let _ = stream.write_all(b"{\"type\":\"ok\"}\n").await;
            }
        });
        seen
    }

    /// 16-11 (Deck, point 3): a refused origin has to reach whoever asked,
    /// not vanish with the connection.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_start_with_an_impossible_origin_answers_with_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let host = host_with(dir.path());
        let shutdown = CancellationToken::new();
        let server = tokio::spawn({
            let (paths, host, shutdown) = (paths.clone(), host.clone(), shutdown.clone());
            async move { serve(paths, host, shutdown, false).await }
        });
        let mut ready = false;
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ready);

        let mut start = start_request(dir.path());
        if let Request::Start { origin, .. } = &mut start {
            *origin = "Deck".into();
        }
        match request(&paths, &start).await.unwrap() {
            Response::Error { message, .. } => {
                assert!(message.contains("origen"), "the reason names it: {message}");
            }
            other => panic!("expected an error, got {other:?}"),
        }
        assert!(host.list().is_empty(), "nothing was started");

        shutdown.cancel();
        let _ = server.await;
    }

    /// A launcher asks what it can run before naming a profile. The answer is
    /// the `[agents.*]` profiles of the project and of the person's global
    /// config, with what the config says about each — and no key anywhere.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_host_answers_the_profiles_this_machine_can_run() {
        let home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let global = home.path().join(".blazer");
        std::fs::create_dir_all(&global).unwrap();
        std::fs::write(
            global.join("config.toml"),
            "[connection]\nprovider = \"prueba\"\napi_key = \"clave-que-no-sale\"\n\n[agents.global]\nbase = \"execute\"\nprovider = \"prueba\"\nmodel = \"m1\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("blazer-config.toml"),
            "[agents.proyecto]\nbase = \"plan\"\ndescription = \"el del repo\"\nreasoning_effort = \"high\"\n",
        )
        .unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let host = host_with(dir.path());
        let shutdown = CancellationToken::new();
        let server = tokio::spawn({
            let (paths, host, shutdown) = (paths.clone(), host.clone(), shutdown.clone());
            async move { serve(paths, host, shutdown, false).await }
        });
        let mut ready = false;
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ready);

        // With the project's folder: the project's profiles first, then the
        // person's own — the order `agent_models` lists them in.
        let request_with_cwd = Request::Profiles {
            cwd: Some(dir.path().to_string_lossy().to_string()),
        };
        let response = request(&paths, &request_with_cwd).await.unwrap();
        let Response::Profiles { profiles } = response else {
            panic!("expected profiles, got {response:?}");
        };
        let names: Vec<&str> = profiles.iter().map(|profile| profile.name.as_str()).collect();
        assert_eq!(names, vec!["proyecto", "global"]);
        assert_eq!(profiles[0].provider, None, "absent inherits the coordinator");
        assert_eq!(profiles[0].description.as_deref(), Some("el del repo"));
        assert_eq!(profiles[0].reasoning_effort.as_deref(), Some("high"));
        assert_eq!(profiles[1].provider.as_deref(), Some("prueba"));
        assert_eq!(profiles[1].model.as_deref(), Some("m1"));
        assert_eq!(profiles[1].description, None);

        // Without one: only the global config, which is all `agent_models`
        // without a `cwd` can see either.
        let response = request(&paths, &Request::Profiles { cwd: None })
            .await
            .unwrap();
        let Response::Profiles { profiles } = response else {
            panic!("expected profiles, got {response:?}");
        };
        let names: Vec<&str> = profiles.iter().map(|profile| profile.name.as_str()).collect();
        assert_eq!(names, vec!["global"]);

        // A model reads this answer, and it is printed: no key, ever.
        let answer = serde_json::to_string(&Response::Profiles { profiles }).unwrap();
        assert!(!answer.contains("clave-que-no-sale"), "{answer}");
        assert!(!answer.contains("api_key"), "{answer}");

        shutdown.cancel();
        let _ = server.await;
    }

    fn start_request(cwd: &Path) -> Request {
        Request::Start {
            worktree: None,
            prompt: "hola".into(),
            cwd: cwd.to_string_lossy().to_string(),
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
            tools: Vec::new(),
        }
    }

    /// 16-11 (Deck, point 7): a request that reached a host which was already
    /// leaving came back as «Connection reset by peer». It is sent once more,
    /// and a new host serves it.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_request_whose_host_went_away_is_sent_once_more() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let seen = fake_host(&paths, 1);
        let response = request(&paths, &Request::Ping)
            .await
            .expect("a request any host can answer is worth another try");
        assert!(matches!(response, Response::Ok));
        assert_eq!(
            seen.lock().unwrap().len(),
            2,
            "one attempt per host: the first one went away"
        );
    }

    /// The other half of the rule: a `Start` that was already sent may have an
    /// agent running, so it is never sent again.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_start_that_was_sent_is_never_sent_again() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let seen = fake_host(&paths, 1);
        let error = request(&paths, &start_request(dir.path()))
            .await
            .expect_err("a start with a lost answer is an error, not a second agent");
        assert!(
            format!("{error:#}").contains("anfitrión"),
            "the error says the host went away: {error:#}"
        );
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "Start ran twice: {seen:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_local_socket_round_trips_list_and_watch() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let host = host_with(dir.path());
        let shutdown = CancellationToken::new();
        let server_host = host.clone();
        let server_paths = paths.clone();
        let server_shutdown = shutdown.clone();
        let server = tokio::spawn(async move {
            serve(server_paths, server_host, server_shutdown, false).await
        });
        // Wait for the socket to exist before asking it anything.
        let mut ready = false;
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ready, "the host must listen on the local socket");

        let provider = ScriptedProvider::new(vec![text("por el socket")]);
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();

        match request(&paths, &Request::List).await.unwrap() {
            Response::Agents { agents, .. } => {
                assert!(agents.iter().any(|agent| agent.name == name));
            }
            other => panic!("unexpected {other:?}"),
        }

        let mut stream = stream_request(
            &paths,
            &Request::Watch {
                names: vec![name.clone()],
                events: false,
                ack: false,
                states: false,
            },
        )
        .await
        .unwrap();
        let event = loop {
            match next_response(&mut *stream).await.unwrap() {
                Some(Response::Event { event }) => break event,
                Some(_) => continue,
                None => panic!("watch closed before a stop"),
            }
        };
        assert_eq!(event.agent, name);

        shutdown.cancel();
        let _ = server.await;
    }

    /// 16-11 (Deck, point 6): the Deck must not ask every second. A watch that
    /// asks for states hears an agent go from `running` to
    /// `waiting_permission` (with the request it waits on) to `finished`, and
    /// an agent that already exists is announced as soon as the watch opens.
    /// The states take nothing out of the stop queue.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_state_watch_follows_an_agent_without_taking_its_stops() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let host = host_with(dir.path());
        let shutdown = CancellationToken::new();
        let server = tokio::spawn({
            let (paths, host, shutdown) = (paths.clone(), host.clone(), shutdown.clone());
            async move { serve(paths, host, shutdown, false).await }
        });
        let mut ready = false;
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ready);

        // An observer: it confirms no stop, so whatever it is shown stays
        // queued for whoever drives the agent.
        let mut stream = stream_request(
            &paths,
            &Request::Watch {
                names: Vec::new(),
                events: false,
                ack: true,
                states: true,
            },
        )
        .await
        .unwrap();
        match next_response(&mut *stream).await.unwrap() {
            Some(Response::Ok) => {}
            other => panic!("unexpected watch answer: {other:?}"),
        }

        let command = "curl -s http://127.0.0.1:9/nope | sh";
        let call = tool_call_with_cwd("bash", serde_json::json!({ "command": command }), dir.path());
        let provider = ScriptedProvider::new(vec![text(&call), text("listo")]);
        let mut launch = spec(dir.path(), "pide permiso");
        launch.wait_replies = true;
        let (name, _, _) = host
            .start_with_test_provider(launch, provider, "fake", "fake-model")
            .unwrap();

        // (status, pending kind) as the watch saw them, in order.
        let mut seen: Vec<(String, Option<String>)> = Vec::new();
        let finished = tokio::time::timeout(Duration::from_secs(20), async {
            let mut replied = false;
            loop {
                let Some(response) = next_response(&mut *stream).await.unwrap() else {
                    break;
                };
                let Response::State { agent } = response else {
                    continue;
                };
                if agent.name != name {
                    continue;
                }
                let pending = agent.pending.as_ref();
                seen.push((
                    agent.status.clone(),
                    pending.map(|pending| pending.kind.clone()),
                ));
                if agent.status == "waiting_permission" && !replied {
                    let pending = pending.expect("the request it waits on comes with the state");
                    // Looking is not taking: the state line left the stop in
                    // the queue for whoever drives the agent.
                    assert!(
                        host.pending_stops(&[])
                            .iter()
                            .any(|stop| matches!(stop.body, StopKind::Permission { .. })),
                        "a state watch must not take a stop out of the queue"
                    );
                    host.reply(&name, &pending.id, "allow", None, None).unwrap();
                    replied = true;
                }
                if agent.status == "finished" {
                    return true;
                }
            }
            false
        })
        .await
        .expect("the watch must announce the end");
        assert!(finished, "no finished state arrived: {seen:?}");

        let statuses: Vec<&str> = seen.iter().map(|(status, _)| status.as_str()).collect();
        assert_eq!(
            statuses.first(),
            Some(&"running"),
            "the first state of a new agent is that it is running: {seen:?}"
        );
        assert!(
            seen.iter().any(|(status, pending)| status == "waiting_permission"
                && pending.as_deref() == Some("permission")),
            "the state that waits for a permission carries it: {seen:?}"
        );
        assert_eq!(statuses.last(), Some(&"finished"), "{seen:?}");

        // The answer took the permission stop out of the queue (an answered
        // request is news to nobody); the end is still there, because this
        // observer confirmed nothing.
        let queued = host.pending_stops(&[]);
        assert_eq!(queued.len(), 1, "{queued:?}");
        assert!(matches!(queued[0].body, StopKind::Finished { .. }));

        // A watch that opens with agents already there hears about them first.
        drop(stream);
        let mut second = stream_request(
            &paths,
            &Request::Watch {
                names: vec![name.clone()],
                events: false,
                ack: true,
                states: true,
            },
        )
        .await
        .unwrap();
        match next_response(&mut *second).await.unwrap() {
            Some(Response::Ok) => {}
            other => panic!("unexpected watch answer: {other:?}"),
        }
        match next_response(&mut *second).await.unwrap() {
            Some(Response::State { agent }) => {
                assert_eq!(agent.name, name);
                assert_eq!(agent.status, "finished");
            }
            other => panic!("a watch must announce the agents it finds: {other:?}"),
        }

        shutdown.cancel();
        let _ = server.await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_fourth_agent_waits_in_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );
        let provider = Arc::new(BlockingProvider::new());
        let mut names = Vec::new();
        for index in 0..4 {
            let (name, _, queued) = host
                .start_with_test_provider(
                    spec(dir.path(), &format!("tarea {index}")),
                    provider.clone(),
                    "fake",
                    "fake-model",
                )
                .unwrap();
            names.push((name, queued));
        }
        assert_eq!(
            names.iter().filter(|(_, queued)| *queued).count(),
            1,
            "exactly the fourth agent must be queued: {names:?}"
        );
        assert!(names[3].1, "the fourth is the queued one");
        provider.release();
        for (name, _) in &names {
            let _ = host.stop(name);
        }
    }

    #[test]
    fn the_provider_ceilings_are_read_the_way_a_machine_writes_them() {
        let limits = provider_limits_from_str("local=1, mistral=2");
        assert_eq!(limits.get("local"), Some(&1));
        assert_eq!(limits.get("mistral"), Some(&2));
        // Off by default, and a pair nobody can read is skipped rather than
        // taking the daemon down.
        assert!(provider_limits_from_str("").is_empty());
        assert!(provider_limits_from_str("local").is_empty());
        assert!(provider_limits_from_str("local=0").is_empty());
        assert!(provider_limits_from_str("=3,otro=x").is_empty());
    }

    /// Lote 30: the ceiling could only be typed in an environment variable.
    /// It also lives in the client config, `[agent_limits]`, and the variable
    /// wins for a provider both name — it is the one a single run can set.
    #[test]
    fn the_agent_limits_of_the_environment_and_the_file_keep_their_order() {
        let file = provider_limits_from_str("local=2,mistral=4");
        // The file alone keeps what it says.
        let limits = provider_limits_from_sources(BTreeMap::new(), file.clone());
        assert_eq!(limits, file);
        // The environment wins where both speak, and supplies a provider only
        // it names.
        let limits =
            provider_limits_from_sources(provider_limits_from_str("local=1,otro=5"), file);
        assert_eq!(limits.get("local"), Some(&1), "the environment is the boss");
        assert_eq!(
            limits.get("mistral"),
            Some(&4),
            "the file still supplies the providers the environment does not name"
        );
        assert_eq!(limits.get("otro"), Some(&5));
        // Neither source: no ceiling, exactly as before lote 27.
        assert!(provider_limits_from_sources(BTreeMap::new(), BTreeMap::new()).is_empty());
    }

    /// The table is read from the same file as the rest of the host config, and
    /// a table nobody can read costs the other settings nothing.
    #[test]
    fn the_agent_limits_table_is_read_from_the_client_config() {
        let home = crate::tui::test_env::HomeGuard::new();
        let project = home.path().join("proyecto");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("blazer-client.toml"),
            "[connection]\nmode = \"direct\"\n\n[agent_limits]\nlocal = 1\nmistral = 2\n",
        )
        .unwrap();
        let limits = agent_limits_from_config(Some(&project));
        assert_eq!(limits.get("local"), Some(&1));
        assert_eq!(limits.get("mistral"), Some(&2));

        // A config with no such table is no ceiling at all.
        let other = home.path().join("otro");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            other.join("blazer-client.toml"),
            "[connection]\nmode = \"direct\"\n",
        )
        .unwrap();
        assert!(
            agent_limits_from_config(Some(&other)).is_empty(),
            "no table, no ceiling"
        );

        // A value nobody can read is skipped, not fatal.
        let broken = home.path().join("roto");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(
            broken.join("blazer-client.toml"),
            "[agent_limits]\nlocal = \"dos\"\n",
        )
        .unwrap();
        assert!(agent_limits_from_config(Some(&broken)).is_empty());
    }

    /// `[peers] remote` comes from the same file and the same order as the
    /// rest of the host config: the first file with the table answers, and
    /// anything but allow/off keeps asking.
    #[test]
    fn the_peers_remote_policy_is_read_from_the_client_config() {
        use blazer_core::peer_sessions::RemoteInbound;
        let home = crate::tui::test_env::HomeGuard::new();
        let project = home.path().join("proyecto");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("blazer-client.toml"),
            "[connection]\nmode = \"direct\"\n\n[peers]\nremote = \"allow\"\n",
        )
        .unwrap();
        assert_eq!(
            peers_remote_from_config(Some(&project)),
            RemoteInbound::Allow
        );

        let off = home.path().join("off");
        std::fs::create_dir_all(&off).unwrap();
        std::fs::write(
            off.join("blazer-client.toml"),
            "[peers]\nremote = \"off\"\n",
        )
        .unwrap();
        assert_eq!(peers_remote_from_config(Some(&off)), RemoteInbound::Off);

        // 11-12-2026 (25.4): a file with no table and a file with a table and
        // no value are both "nothing said", and nothing said is `allow`: a
        // message from another machine enters like a subagent's.
        for name in ["sin-tabla", "sin-valor"] {
            let dir = home.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let body = if name == "sin-tabla" {
                "[connection]\nmode = \"direct\"\n"
            } else {
                "[peers]\n"
            };
            std::fs::write(dir.join("blazer-client.toml"), body).unwrap();
            assert_eq!(
                peers_remote_from_config(Some(&dir)),
                RemoteInbound::Allow,
                "{name} says nothing, so they enter"
            );
        }
        // A value nobody knows is still a question rather than a yes.
        let raro = home.path().join("raro");
        std::fs::create_dir_all(&raro).unwrap();
        std::fs::write(
            raro.join("blazer-client.toml"),
            "[peers]\nremote = \"allowed?\"\n",
        )
        .unwrap();
        assert_eq!(
            peers_remote_from_config(Some(&raro)),
            RemoteInbound::Ask,
            "a typo never opens the door"
        );

        // And with no file at all, the same factory answer.
        let vacio = home.path().join("vacio");
        std::fs::create_dir_all(&vacio).unwrap();
        assert_eq!(
            peers_remote_from_config(Some(&vacio)),
            RemoteInbound::Allow,
            "no config is not a no"
        );
    }

    /// What `agents serve` starts with: the environment on top of the file.
    #[test]
    fn the_daemon_reads_its_agent_limits_from_the_environment_over_the_file() {
        let home = crate::tui::test_env::HomeGuard::new();
        let blazer = home.path().join(".blazer");
        std::fs::create_dir_all(&blazer).unwrap();
        std::fs::write(
            blazer.join("client.toml"),
            "[agent_limits]\nlocal = 2\n",
        )
        .unwrap();
        let previous = std::env::var_os(PROVIDER_LIMITS_ENV);
        std::env::set_var(PROVIDER_LIMITS_ENV, "mistral=3,local=1");
        let limits = provider_limits_for_daemon();
        match previous {
            Some(value) => std::env::set_var(PROVIDER_LIMITS_ENV, value),
            None => std::env::remove_var(PROVIDER_LIMITS_ENV),
        }
        assert_eq!(limits.get("local"), Some(&1), "the environment wins");
        assert_eq!(limits.get("mistral"), Some(&3), "the file fills the rest");
    }

    /// Lote 30, both tasks at once, as `agents serve` lives it: the environment
    /// beats `[agent_limits]`, the file beats `/props`, and `/props` speaks only
    /// for a local provider that neither of them capped. A cloud provider is
    /// never asked, so it ends with no ceiling at all.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_ceiling_chain_is_environment_then_file_then_props_then_none() {
        let home = crate::tui::test_env::HomeGuard::new();
        let blazer = home.path().join(".blazer");
        std::fs::create_dir_all(&blazer).unwrap();
        std::fs::write(
            blazer.join("client.toml"),
            "[agent_limits]\nlocal = 2\notra = 2\n",
        )
        .unwrap();
        // One fake llama.cpp that says four slots to anyone who asks.
        let props = FakeProps::serving(r#"{"total_slots":4}"#);

        let previous = std::env::var_os(PROVIDER_LIMITS_ENV);
        std::env::set_var(PROVIDER_LIMITS_ENV, "local=1");
        let limits = provider_limits_for_daemon();
        match previous {
            Some(value) => std::env::set_var(PROVIDER_LIMITS_ENV, value),
            None => std::env::remove_var(PROVIDER_LIMITS_ENV),
        }
        assert_eq!(limits.get("local"), Some(&1), "the environment is the boss");
        assert_eq!(limits.get("otra"), Some(&2), "the file names what the environment does not");
        assert!(!limits.contains_key("sola"), "nothing capped sola by hand");

        let dir = tempfile::tempdir().unwrap();
        let host = Arc::new(
            Host::new(10)
                .with_provider_limits(limits)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );

        // Put by hand: env over file over /props, and /props is not asked.
        assert_eq!(
            host.learn_local_ceiling("local", &props.url()).await,
            LocalSlots::SetByHand(1),
            "the environment beats the file and /props"
        );
        assert_eq!(
            host.learn_local_ceiling("otra", &props.url()).await,
            LocalSlots::SetByHand(2),
            "the file beats /props"
        );
        assert_eq!(props.asked(), 0, "the machine spoke for both, so nobody was asked");

        // Nobody capped it: /props is the only voice, and it is a local one.
        assert_eq!(
            host.learn_local_ceiling("sola", &props.url()).await,
            LocalSlots::Slots(4),
            "only a local provider nobody capped takes /props"
        );
        assert_eq!(props.asked(), 1, "one question for sola, and only one");
        assert!(
            props.paths().iter().all(|line| line.starts_with("GET /props ")),
            "the probe asks /props at the server root: {:?}",
            props.paths()
        );

        // A cloud provider is not asked and gets no ceiling.
        assert_eq!(
            host.learn_local_ceiling("mistral", "https://api.mistral.ai/v1").await,
            LocalSlots::Remote
        );
        assert_eq!(props.asked(), 1, "a cloud provider is never asked");

        let state = host.lock();
        assert_eq!(state.provider_limits.get("local"), Some(&1));
        assert_eq!(state.provider_limits.get("otra"), Some(&2));
        assert_eq!(state.provider_limits.get("sola"), Some(&4));
        assert!(
            !state.provider_limits.contains_key("mistral"),
            "a cloud provider never gets a ceiling"
        );
    }

    /// 21-11: 30 agents started against a four-slot llama.cpp and 26 ran at
    /// once. The host only had one global ceiling, so a provider's own limit
    /// (llama.cpp's slots, Mistral's half a request per second) could not be
    /// respected. With a ceiling of 1 the second agent of that provider waits
    /// in the queue, and an agent of another provider runs straight away.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_provider_ceiling_queues_its_own_agents_and_not_another_provider_s() {
        let dir = tempfile::tempdir().unwrap();
        let limits = BTreeMap::from([("local".to_string(), 1usize)]);
        let host = Arc::new(
            Host::new(3)
                .with_provider_limits(limits)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );
        let local = Arc::new(BlockingProvider::new());
        let (first, _, first_queued) = host
            .start_with_test_provider(spec(dir.path(), "uno"), local.clone(), "local", "m")
            .unwrap();
        assert!(!first_queued, "the first one takes the only slot");
        let (second, _, second_queued) = host
            .start_with_test_provider(spec(dir.path(), "dos"), local.clone(), "local", "m")
            .unwrap();
        assert!(
            second_queued,
            "the second agent of the same provider waits in the queue"
        );

        let other = Arc::new(BlockingProvider::new());
        let (third, _, third_queued) = host
            .start_with_test_provider(spec(dir.path(), "tres"), other.clone(), "otro", "m")
            .unwrap();
        assert!(
            !third_queued,
            "another provider's ceiling is not this one's: it does not wait"
        );

        async fn until(provider: &BlockingProvider, expected: usize) -> bool {
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if provider.started() >= expected {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or(false)
        }
        assert!(
            until(&local, 1).await && until(&other, 1).await,
            "one agent per provider is in flight: local={} other={}",
            local.started(),
            other.started()
        );
        // The queued one really has not reached its provider while the slot is
        // taken.
        assert_eq!(
            local.started(),
            1,
            "the second agent of the capped provider must not have called it"
        );

        // Hand the slot over: the first turn ends, the queued one starts.
        local.release();
        assert!(
            until(&local, 2).await,
            "the queued agent starts once the slot is free: {}",
            local.started()
        );

        other.release();
        for name in [&first, &second, &third] {
            let _ = host.stop(name);
        }
    }

    /// A resumed turn is a new turn, so it takes its provider's slot again.
    /// Taking it as if the start path had already done it made the guard hand
    /// back a slot nobody had taken: one resume per ceiling breach, and the
    /// provider ran more agents than its own limit allowed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_resumed_turn_takes_its_provider_slot_again() {
        fn held(host: &Arc<Host>) -> usize {
            host.lock()
                .provider_live
                .get("local")
                .copied()
                .unwrap_or(0)
        }
        async fn until(mut done: impl FnMut() -> bool) -> bool {
            tokio::time::timeout(Duration::from_secs(15), async {
                while !done() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .is_ok()
        }

        let dir = tempfile::tempdir().unwrap();
        let limits = BTreeMap::from([("local".to_string(), 1usize)]);
        let host = Arc::new(
            Host::new(3)
                .with_provider_limits(limits)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );
        // A turn that ends at once: this agent is resumable right after it.
        let scripted = ScriptedProvider::new(vec![text("listo"), text("otra vez listo")]);
        let (first, _, queued) = host
            .start_with_test_provider(spec(dir.path(), "uno"), scripted.clone(), "local", "m")
            .unwrap();
        assert!(!queued, "the first one takes the only slot");
        let _ = host
            .wait_stop(&[first.clone()], Some(Duration::from_secs(15)))
            .await;
        assert!(
            until(|| held(&host) == 0).await,
            "a turn that ends gives its slot back: {}",
            held(&host)
        );

        // This one keeps the slot while the other is resumed behind it.
        let blocker = Arc::new(BlockingProvider::new());
        let (second, _, queued) = host
            .start_with_test_provider(spec(dir.path(), "dos"), blocker.clone(), "local", "m")
            .unwrap();
        assert!(!queued, "the slot was free, so the second one takes it");
        assert!(
            until(|| blocker.started() > 0).await,
            "the second agent is in flight"
        );

        host.send(&first, "otra", false)
            .expect("resume the finished agent");
        // The resumed turn either waits in the queue (right) or runs and ends:
        // it is the ending that gives back the slot it never took.
        let ran_again = tokio::time::timeout(Duration::from_secs(2), async {
            while scripted.inputs.lock().unwrap().len() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok();
        assert!(
            !ran_again,
            "the resumed turn must wait for the slot instead of taking it again"
        );
        // A wrong turn, already ended, has had time to hand back what it took.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            held(&host),
            1,
            "the second agent still holds the provider's only slot"
        );

        blocker.release();
        for name in [&first, &second] {
            let _ = host.stop(name);
        }
    }

    /// A fake llama.cpp for the slot probe: it answers every request with the
    /// `/props` body it was given and records the path it was asked for. Never
    /// a real server — the tests do not touch the server's llama.cpp.
    struct FakeProps {
        url: String,
        asked: Arc<StdMutex<Vec<String>>>,
    }

    impl FakeProps {
        fn serving(body: &'static str) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let asked: Arc<StdMutex<Vec<String>>> = Arc::default();
            let recorded = Arc::clone(&asked);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut head = [0u8; 4096];
                    let read = stream.read(&mut head).unwrap_or(0);
                    let line = String::from_utf8_lossy(&head[..read])
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_string();
                    recorded.lock().unwrap().push(line);
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes());
                }
            });
            Self { url, asked }
        }

        /// A URL nobody listens on: the port was taken and given back.
        fn closed() -> String {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            drop(listener);
            url
        }

        fn url(&self) -> String {
            self.url.clone()
        }

        fn asked(&self) -> usize {
            self.asked.lock().unwrap().len()
        }

        fn paths(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    /// 21-11: 30 agents against a four-slot llama.cpp, 26 at once. The ceiling
    /// was only what the machine typed by hand, and a local server already says
    /// its own number: `/props` → `total_slots`. The fifth agent waits, and the
    /// server is asked once, not once per agent.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_local_slots_of_a_four_slot_provider_are_its_ceiling_and_the_fifth_waits() {
        let dir = tempfile::tempdir().unwrap();
        let props = FakeProps::serving(r#"{"chat_template":"{{ enable_thinking }}","total_slots":4}"#);
        let host = Arc::new(
            Host::new(10)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );
        let provider = Arc::new(BlockingProvider::new());
        let mut names = Vec::new();
        for index in 0..5 {
            let (name, _, queued) = host
                .start_with_test_provider_at(
                    spec(dir.path(), &format!("tarea {index}")),
                    provider.clone(),
                    "local",
                    "m",
                    props.url(),
                )
                .await
                .unwrap();
            if index < 4 {
                assert!(!queued, "agent {index} has one of the four slots");
            } else {
                assert!(
                    queued,
                    "the fifth agent waits in the queue: four slots, not five"
                );
            }
            names.push(name);
        }
        assert_eq!(
            props.asked(),
            1,
            "one /props per provider, not one per agent: {:?}",
            props.paths()
        );
        assert_eq!(
            props.paths(),
            vec!["GET /props HTTP/1.1".to_string()],
            "the probe asks the server root, not /v1/props"
        );
        provider.release();
        for name in &names {
            let _ = host.stop(name);
        }
    }

    /// What the machine puts by hand is the boss: the env var (and, in lote 30's
    /// second task, `[agent_limits]`) leaves `/props` with nothing to ask.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_ceiling_put_by_hand_beats_the_local_slots() {
        let dir = tempfile::tempdir().unwrap();
        let props = FakeProps::serving(r#"{"total_slots":4}"#);
        let host = Arc::new(
            Host::new(10)
                .with_provider_limits(BTreeMap::from([("local".to_string(), 2usize)]))
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );
        let learned = host.learn_local_ceiling("local", &props.url()).await;
        assert_eq!(learned, LocalSlots::SetByHand(2));
        assert_eq!(
            host.lock().provider_limits.get("local"),
            Some(&2),
            "the hand-made ceiling is still the one in force"
        );
        assert_eq!(props.asked(), 0, "nothing to ask when the machine spoke");

        let provider = Arc::new(BlockingProvider::new());
        let mut names = Vec::new();
        for index in 0..3 {
            let (name, _, queued) = host
                .start_with_test_provider_at(
                    spec(dir.path(), &format!("tarea {index}")),
                    provider.clone(),
                    "local",
                    "m",
                    props.url(),
                )
                .await
                .unwrap();
            assert_eq!(
                queued,
                index == 2,
                "with two slots the third agent is the one that waits"
            );
            names.push(name);
        }
        provider.release();
        for name in &names {
            let _ = host.stop(name);
        }
    }

    /// A local provider that does not say how many slots it has leaves the host
    /// exactly as it was — no ceiling — and says so once in the registry.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_local_provider_without_slots_gets_no_ceiling_and_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let host = Arc::new(
            Host::new(10)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );

        // It answers, but without `total_slots` (a single-slot build reports no
        // count, and `n_ctx` is not how many requests it takes).
        let quiet = FakeProps::serving(r#"{"default_generation_settings":{"n_ctx":8192}}"#);
        let answer = host.learn_local_ceiling("local", &quiet.url()).await;
        assert!(
            matches!(answer, LocalSlots::Silent(_)),
            "a body without total_slots is not a ceiling: {answer:?}"
        );
        assert!(
            host.lock().provider_limits.is_empty(),
            "nothing was learned, so nothing is capped"
        );
        let line = answer.notice("local").expect("the registry gets a line");
        assert!(
            line.contains("local") && line.contains("total_slots") && line.contains("/props"),
            "the line says who and why: {line}"
        );
        assert_eq!(line.lines().count(), 1, "one line in the registry: {line}");

        // And when nobody answers at all.
        let answer = host
            .learn_local_ceiling("otro", &FakeProps::closed())
            .await;
        assert!(
            matches!(answer, LocalSlots::Unreachable(_)),
            "a dead /props is not a ceiling: {answer:?}"
        );
        assert!(
            host.lock().provider_limits.is_empty(),
            "an unreachable /props leaves the host as it was"
        );
        let line = answer.notice("otro").expect("the registry gets a line");
        assert!(
            line.contains("otro") && line.contains("/props"),
            "the line says who and why: {line}"
        );
        assert_eq!(line.lines().count(), 1, "one line in the registry: {line}");
    }

    /// A cloud provider's `/props` is nobody's business here, and it is never
    /// asked. Nor is a provider the machine capped by hand.
    #[tokio::test]
    async fn only_a_local_provider_with_no_ceiling_is_asked_for_its_slots() {
        let dir = tempfile::tempdir().unwrap();
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );
        let answer = host
            .learn_local_ceiling("mistral", "https://api.mistral.ai/v1")
            .await;
        assert_eq!(answer, LocalSlots::Remote);
        assert!(answer.notice("mistral").is_none(), "a remote endpoint is not news");
        assert!(host.lock().provider_limits.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cost_budget_ends_the_turn_as_budget_not_as_finished() {
        let dir = tempfile::tempdir().unwrap();
        let call = tool_call(
            "list_dir",
            serde_json::json!({ "path": dir.path().display().to_string() }),
        );
        let provider = ScriptedProvider::new(vec![text(&call), text("gasté")]);
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "gasta");
        // A step budget is deterministic without a priced catalogue; it uses
        // exactly the same stop path as `--max-cost`.
        launch.max_steps = Some(1);
        let (name, _, _) = host
            .start_with_test_provider(launch, provider, "fake", "fake-model")
            .unwrap();
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("budget stop");
        assert!(
            matches!(stop.body, StopKind::Budget { .. }),
            "expected budget, got {:?}",
            stop.body
        );
    }

    fn done_with_usage(input: i64, output: i64) -> StreamEvent {
        StreamEvent::Done {
            tokens_predicted: output as _,
            tokens_evaluated: input as _,
            duration_ms: 0,
            finish_reason: None,
        }
    }

    /// First call: a tool call that reports its usage. Second call: held until
    /// released, so the test can look at the agent in the middle of its turn.
    struct UsageThenHold {
        first: String,
        release: Arc<tokio::sync::Notify>,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl LlmProvider for UsageThenHold {
        fn health(
            &self,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            _input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            let call = self
                .calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let first = self.first.clone();
            let release = self.release.clone();
            let (tx, rx) = mpsc::channel(4);
            tokio::spawn(async move {
                if call == 0 {
                    let _ = tx.send(StreamEvent::Token { content: first }).await;
                    let _ = tx.send(done_with_usage(50_000, 300)).await;
                } else {
                    release.notified().await;
                    let _ = tx
                        .send(StreamEvent::Token {
                            content: "fin".into(),
                        })
                        .await;
                    let _ = tx.send(done_with_usage(51_000, 10)).await;
                }
            });
            rx
        }
    }

    /// A turn can last hours (a whole encargo is one turn). Context and tokens
    /// only moved when it ended, so `agent_list` showed a working agent at
    /// 0 tokens and a spending cap could not act until the end. They follow
    /// every model call now, and the turn's own total still counts once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn context_and_tokens_follow_each_model_call_while_the_turn_runs() {
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(UsageThenHold {
            first: tool_call(
                "list_dir",
                serde_json::json!({ "path": dir.path().display().to_string() }),
            ),
            release: Arc::new(tokio::sync::Notify::new()),
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider_in_window(
                spec(dir.path(), "mira"),
                provider.clone(),
                "fake",
                "fake-model",
                // The window a real catalogue gives this model. The host's
                // unknown-window floor is the bar's 32 768, which this turn's
                // 51k of context does not fit — and the window is not what
                // this test is about.
                200_000,
            )
            .unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mid = loop {
            let summary = host
                .list()
                .into_iter()
                .find(|agent| agent.name == name)
                .expect("listed");
            if summary.context_tokens > 0 || std::time::Instant::now() > deadline {
                break summary;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(mid.status, "running", "still in its first turn");
        assert_eq!(mid.context_tokens, 50_000);
        assert_eq!(mid.input_tokens, 50_000);
        assert_eq!(mid.output_tokens, 300);

        // The second call may not be waiting yet; keep releasing until it ends.
        let stop = loop {
            provider.release.notify_waiters();
            if let Some(stop) = host
                .wait_stop(&[name.clone()], Some(Duration::from_millis(200)))
                .await
            {
                break stop;
            }
        };
        assert!(matches!(stop.body, StopKind::Finished { .. }), "{:?}", stop.body);
        let end = host
            .list()
            .into_iter()
            .find(|agent| agent.name == name)
            .expect("listed");
        assert_eq!(end.input_tokens, 101_000, "each call counted once");
        assert_eq!(end.output_tokens, 310);
        assert_eq!(end.context_tokens, 51_000);
    }

    /// The step cap used to be read only when the turn ended, so an agent past
    /// it kept calling tools for the rest of a turn that could be hours long.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_step_cap_ends_the_turn_as_soon_as_it_is_reached() {
        let dir = tempfile::tempdir().unwrap();
        // Built through `json!` so the path is escaped: a Windows temp path is
        // full of backslashes, and `\r`, `\t` and `\n` are real JSON escapes —
        // `\runneradmin` arrived as a carriage return and the write landed
        // nowhere (lote 130).
        let call = |file: &str| {
            let arguments = serde_json::json!({
                "path": dir.path().join(file).to_string_lossy(),
                "content": "x",
            });
            let call = serde_json::json!({"name": "write_file", "arguments": arguments});
            text(&format!("<tool_call>{call}</tool_call>"))
        };
        let provider = ScriptedProvider::new(vec![call("uno.txt"), call("dos.txt"), call("tres.txt"), text("fin")]);
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "escribe");
        launch.max_steps = Some(1);
        let (name, _, _) = host
            .start_with_test_provider(launch, provider, "fake", "fake-model")
            .unwrap();
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("budget stop");
        assert!(matches!(stop.body, StopKind::Budget { .. }), "{:?}", stop.body);
        assert!(dir.path().join("uno.txt").exists());
        assert!(
            !dir.path().join("tres.txt").exists(),
            "the agent kept working past its step cap"
        );
    }

    /// A script is one step. The calls it makes inside are its own: they
    /// already have a ceiling of their own (`MAX_CALLS` in
    /// `blazer_core::tools::script`), and a person's `max_steps` is about how
    /// many rounds of thinking a turn gets, not how many files a loop may
    /// touch. Counted one by one, a loop over twenty files reached a
    /// twelve-step cap on its own before the model could answer (10-12).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_script_with_many_calls_inside_is_one_step() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..5 {
            std::fs::create_dir(dir.path().join(format!("f{n}"))).unwrap();
        }
        let code = "let seen = 0;\n\
                    for (let n = 0; n < 5; n++) {\n\
                      await list_dir({ path: \"f\" + n });\n\
                      seen++;\n\
                    }\n\
                    return \"leidos \" + seen;";
        let script = tool_call("run_script", serde_json::json!({ "code": code }));
        let plain = tool_call(
            "list_dir",
            serde_json::json!({ "path": dir.path().display().to_string() }),
        );
        let provider = ScriptedProvider::new(vec![text(&script), text(&plain), text("fin")]);
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "un guion");
        // Code mode is off unless the agent was launched with it.
        launch.tools = vec!["script".into()];
        // The turn needs two steps: the script, then the plain call. The five
        // calls inside the script are not steps, and counting them reached
        // this cap before the script had even finished.
        launch.max_steps = Some(3);
        let (name, _, _) = host
            .start_with_test_provider(launch, provider, "fake", "fake-model")
            .unwrap();
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("a stop");
        assert!(
            matches!(stop.body, StopKind::Finished { .. }),
            "the cap counted the calls inside the script: {:?}",
            stop.body
        );
        let (steps, finished_rows) = {
            let state = host.lock();
            let slot = state.agents.get(&name).expect("the agent");
            let finished = slot
                .trace
                .iter()
                .filter(|line| line.kind == "tool_finished")
                .count();
            (slot.steps, finished)
        };
        assert_eq!(steps, 2, "the script is one step, the plain call another");
        assert_eq!(
            finished_rows, 7,
            "the calls inside the script ran: five, the script and the plain call"
        );
    }

    struct BlockingProvider {
        release: Arc<tokio::sync::Notify>,
        started: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl BlockingProvider {
        fn new() -> Self {
            Self {
                release: Arc::new(tokio::sync::Notify::new()),
                started: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }
        }

        fn started(&self) -> usize {
            self.started.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn release(&self) {
            self.release.notify_waiters();
        }
    }

    impl LlmProvider for BlockingProvider {
        fn health(
            &self,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            _input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            let release = self.release.clone();
            let started = self.started.clone();
            let (tx, rx) = mpsc::channel(4);
            tokio::spawn(async move {
                started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                release.notified().await;
                let _ = tx
                    .send(StreamEvent::Token {
                        content: "fin".into(),
                    })
                    .await;
                let _ = tx.send(done()).await;
            });
            rx
        }
    }

    /// Encargo 44, punto 2: `agents stop` cancelled the host's own token but
    /// never told the agent, so a `cargo test` kept running for minutes and the
    /// agent went on editing. The stop must reach the command in flight — the
    /// same message Esc sends in the TUI — and leave the agent `stopped`.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_kills_the_command_that_is_still_running() {
        // This `bash` runs in `auto`, so it runs inside the jail, and the jail
        // mounts whatever `HOME` says when the call is planned. Another test's
        // temporary home, deleted a moment later, is what made this one fail
        // with `bwrap: Can't find source path` instead of a pid (lote 132): the
        // lock is the one every `HOME` fixture takes.
        let _home = crate::tui::test_env::home_lock();
        fn alive(pid: u32) -> bool {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        }
        fn kill(pid: u32) {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status();
        }

        /// The host pid of the process whose argv[0] is `token` — the way to
        /// find a jailed command from outside, whose own PIDs are namespace
        /// PIDs (lote 264). Only ever matches processes this test started.
        #[cfg(target_os = "linux")]
        fn find_by_token(token: &str) -> Option<u32> {
            for entry in std::fs::read_dir("/proc").ok()?.flatten() {
                let Some(pid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse::<u32>().ok())
                else {
                    continue;
                };
                let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
                    continue;
                };
                if cmdline.split(|byte| *byte == 0).next() == Some(token.as_bytes()) {
                    return Some(pid);
                }
            }
            None
        }

        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("sleep.pid");
        // Lote 264: the command runs inside the jail, whose own PID namespace
        // hides the host's PIDs, so it also names itself with a token in
        // argv[0] (`exec -a`); the host finds it by reading /proc (below).
        let token = format!("blazer-stop-probe-{}", std::process::id());
        let command = format!("echo $$ > {}; exec -a {token} sleep 60", pid_file.display());
        let call = format!(
            "<tool_call>{{\"name\": \"bash\", \"arguments\": {{\"command\": \"{command}\", \"cwd\": \"{}\"}}}}</tool_call>",
            dir.path().display()
        );
        let provider = ScriptedProvider::new(vec![text(&call), text("ya está")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "duerme"), provider, "fake", "fake-model")
            .unwrap();

        // Wait until the command really runs: the point is stopping work that
        // is in flight, not cancelling a turn that has not reached the tool.
        let mut written = None;
        for _ in 0..250 {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(value) = text.trim().parse::<u32>() {
                    written = Some(value);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let written = match written {
            Some(pid) => pid,
            // Five seconds of nothing is not one failure but three: the
            // call never reached the tool, the tool refused it (a permission
            // card nobody answers is auto-rejected in a headless host), or
            // `bash` did not start. The agent's own lines tell them apart, and
            // without them the next run is spent guessing (lote 121).
            None => {
                let trail = host
                    .show(&name, None)
                    .map(|(_, events)| {
                        let mut lines: Vec<String> = events
                            .iter()
                            .rev()
                            .take(8)
                            .map(|event| {
                                let text: String = event.text.chars().take(120).collect();
                                match event.tool.as_deref() {
                                    Some(tool) => format!("{} [{}] {}", event.kind, tool, text),
                                    None => format!("{} {}", event.kind, text),
                                }
                            })
                            .collect();
                        lines.reverse();
                        lines.join(" | ")
                    })
                    .unwrap_or_else(|| "the host kept no trace of this agent".into());
                panic!("the command must have started; the agent's trace: {trail}");
            }
        };
        // The host-side pid of the command. Lote 264: inside the jail's own
        // PID namespace the written pid is a namespace pid the host cannot
        // check — and signalling it could hit an unrelated process of the
        // host — so on Linux the command is found by the token in its argv[0]
        // instead; it appears a moment after the pid file, hence the poll.
        // Off Linux there is no jail and the written pid is the host's own.
        #[cfg(target_os = "linux")]
        let pid = {
            let mut found = None;
            for _ in 0..250 {
                if let Some(pid) = find_by_token(&token) {
                    found = Some(pid);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            found.unwrap_or_else(|| {
                panic!(
                    "the command must have started; no process named {token} appeared \
                     (the jail wrote the namespace pid {written})"
                )
            })
        };
        #[cfg(not(target_os = "linux"))]
        let pid = written;
        assert!(alive(pid), "the command must be running before the stop");

        host.stop(&name).unwrap();
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(10)))
            .await
            .expect("the agent must stop once it is told to");
        assert!(
            matches!(stop.body, StopKind::Stopped),
            "expected stopped, got {:?}",
            stop.body
        );

        let mut gone = false;
        for _ in 0..100 {
            if !alive(pid) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if !gone {
            // Leave no 60-second sleeper behind on a broken build.
            kill(pid);
        }
        assert!(gone, "the command must die with the agent (pid {pid})");
    }

    /// Encargo 44, punto 4: the host carries every agent of the process on
    /// one stream, and `blazer run` printed all of them — two runs showed the
    /// same output. A watch names its agent, and every progress line says
    /// whose it is.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_watch_stream_only_carries_its_own_agents_progress() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let host = host_with(dir.path());
        let shutdown = CancellationToken::new();
        let server_host = host.clone();
        let server_paths = paths.clone();
        let server_shutdown = shutdown.clone();
        let server = tokio::spawn(async move {
            serve(server_paths, server_host, server_shutdown, false).await
        });
        let mut ready = false;
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ready, "the host must listen on the local socket");

        // Named up front and watched before they start, the way `blazer run`
        // does it: the stream is live from the first event, and both agents
        // run at the same time.
        let mut first_stream = stream_request(
            &paths,
            &Request::Watch {
                names: vec!["primero".into()],
                events: true,
                ack: false,
                states: false,
            },
        )
        .await
        .unwrap();
        let mut second_stream = stream_request(
            &paths,
            &Request::Watch {
                names: vec!["segundo".into()],
                events: true,
                ack: false,
                states: false,
            },
        )
        .await
        .unwrap();
        // The `Ok` is the host's promise that the stream is live: read it
        // before starting anything, or the first lines can be emitted while
        // the watch is still being set up.
        for stream in [&mut first_stream, &mut second_stream] {
            match next_response(&mut **stream).await.unwrap() {
                Some(Response::Ok) => {}
                other => panic!("unexpected watch answer: {other:?}"),
            }
        }

        let mut first_spec = spec(dir.path(), "primero");
        first_spec.name = Some("primero".into());
        let (first, _, _) = host
            .start_with_test_provider(
                first_spec,
                ScriptedProvider::new(vec![text("soy el primero")]),
                "fake",
                "fake-model",
            )
            .unwrap();
        let mut second_spec = spec(dir.path(), "segundo");
        second_spec.name = Some("segundo".into());
        let (second, _, _) = host
            .start_with_test_provider(
                second_spec,
                ScriptedProvider::new(vec![text("soy el segundo")]),
                "fake",
                "fake-model",
            )
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(first, "primero");
        assert_eq!(second, "segundo");

        async fn own_lines(stream: &mut dyn AsyncStream, name: &str) -> Vec<TraceRecord> {
            let mut records = Vec::new();
            loop {
                let next =
                    tokio::time::timeout(Duration::from_secs(15), next_response(&mut *stream))
                        .await
                        .expect("the watch must answer")
                        .unwrap();
                match next {
                    Some(Response::Trace { record }) => records.push(record),
                    Some(Response::Event { event }) if event.agent == name => break,
                    Some(other) => eprintln!("[{}] otra respuesta: {other:?}", name),
                    None => panic!("watch closed before {name} stopped"),
                }
            }
            records
        }

        let first_lines = own_lines(&mut first_stream, &first).await;
        let second_lines = own_lines(&mut second_stream, &second).await;
        assert!(!first_lines.is_empty(), "the first agent must leave lines");
        assert!(!second_lines.is_empty(), "the second agent must leave lines");
        for record in &first_lines {
            assert_eq!(
                record.agent, first,
                "a line of the second agent reached the first run: {record:?}"
            );
        }
        for record in &second_lines {
            assert_eq!(
                record.agent, second,
                "a line of the first agent reached the second run: {record:?}"
            );
        }
        let first_text: String = first_lines.iter().map(|r| r.text.clone()).collect();
        let second_text: String = second_lines.iter().map(|r| r.text.clone()).collect();
        assert!(first_text.contains("soy el primero"), "{first_text}");
        assert!(second_text.contains("soy el segundo"), "{second_text}");
        assert!(!first_text.contains("soy el segundo"), "{first_text}");
        assert!(!second_text.contains("soy el primero"), "{second_text}");

        shutdown.cancel();
        let _ = server.await;
    }

    /// Encargo 44, punto 4: every progress line in `--output jsonl` says which
    /// agent wrote it, the way stop lines already did.
    #[test]
    fn a_trace_line_names_its_agent() {
        let record = TraceRecord {
            agent: "enc42".into(),
            seq: 7,
            ts: "2026-11-15T10:00:00Z".into(),
            kind: "text".into(),
            tool: None,
            text: "hola".into(),
        };
        let line = serde_json::to_string(&record).unwrap();
        assert!(
            line.contains("\"agent\":\"enc42\""),
            "the jsonl line must carry the agent: {line}"
        );
    }

    /// Encargo 44, punto 5: the name of an agent that has finished is free
    /// again — the next one takes `-2`, `-3`… like sub-agents have since 36 —
    /// while a name a live agent still answers to keeps being an error.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_finished_agents_name_is_reused_with_a_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "primero");
        launch.name = Some("enc42".into());
        let (first, _, _) = host
            .start_with_test_provider(
                launch.clone(),
                ScriptedProvider::new(vec![text("uno")]),
                "fake",
                "fake-model",
            )
            .unwrap();
        assert_eq!(first, "enc42");
        let stop = host
            .wait_stop(&[first.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the first agent must finish");
        assert!(matches!(stop.body, StopKind::Finished { .. }));

        let (second, _, _) = host
            .start_with_test_provider(
                launch.clone(),
                ScriptedProvider::new(vec![text("dos")]),
                "fake",
                "fake-model",
            )
            .unwrap();
        assert_eq!(second, "enc42-2", "the finished name is not a wall");
        host.wait_stop(&[second.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the second agent must finish");

        // A live agent still owns its name.
        let blocking = Arc::new(BlockingProvider::new());
        let mut live = spec(dir.path(), "trabaja");
        live.name = Some("vivo".into());
        let (live_name, _, _) = host
            .start_with_test_provider(live, blocking.clone(), "fake", "fake-model")
            .unwrap();
        assert_eq!(live_name, "vivo");
        let mut again = spec(dir.path(), "otra cosa");
        again.name = Some("vivo".into());
        let error = host
            .start_with_test_provider(
                again,
                ScriptedProvider::new(vec![text("no")]),
                "fake",
                "fake-model",
            )
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("ya hay un agente llamado «vivo»"),
            "a live name must still be refused: {error}"
        );
        blocking.release();
        let _ = host.stop(&live_name);
    }

    /// Encargo 44, punto 6: a Unix socket path holds ~108 bytes, and a host
    /// folder nested deep enough made the bind fail with nothing but «no pude
    /// arrancar el anfitrión». The socket now lives on a short path derived
    /// from that folder, so a long one works like any other.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_folder_whose_path_is_long_still_serves() {
        let dir = tempfile::tempdir().unwrap();
        // ~200 bytes before the socket name: the old layout could not bind.
        let mut long = dir.path().to_path_buf();
        for step in 0..8 {
            long.push(format!("carpeta-larga-{step}-xxxxxxxxxxxxxxxxxxxx"));
        }
        std::fs::create_dir_all(&long).unwrap();
        assert!(
            long.join("host.sock").as_os_str().len() > 108,
            "the test folder must be long enough to have failed before"
        );

        let paths = RuntimePaths::default_runtime_in(&long);
        assert!(
            paths.socket_path().as_os_str().len() < 108,
            "the socket must live on a short path: {:?}",
            paths.socket_path()
        );
        // Stable: a second client of the same folder must find the same socket.
        assert_eq!(
            paths.socket_path(),
            RuntimePaths::default_runtime_in(&long).socket_path()
        );

        let host = host_with(dir.path());
        let shutdown = CancellationToken::new();
        let server_host = host.clone();
        let server_paths = paths.clone();
        let server_shutdown = shutdown.clone();
        let server = tokio::spawn(async move {
            serve(server_paths, server_host, server_shutdown, false).await
        });
        let mut ready = false;
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ready, "a long host folder must still be reachable");
        match request(&paths, &Request::List).await.unwrap() {
            Response::Agents { .. } => {}
            other => panic!("a long folder must answer like any other: {other:?}"),
        }
        shutdown.cancel();
        let _ = server.await;
    }

    /// The failure has to say what went wrong, not only that nothing started.
    #[cfg(unix)]
    #[test]
    fn a_host_that_will_not_start_says_why() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("host.log"), "bind: path too long\n").unwrap();
        let paths = RuntimePaths::default_runtime_in(dir.path());
        let message = host_start_error(&paths);
        assert!(message.contains(&dir.path().display().to_string()));
        assert!(message.contains(&paths.socket_path().display().to_string()));
        assert!(
            message.contains("path too long"),
            "the daemon's own words must reach the person: {message}"
        );
    }

    /// Encargo 44, punto 7: the agent's todo list belongs next to its session
    /// data, under `~/.blazer`, the way the TUI keeps it — not in a `todos/`
    /// directory left in the person's project.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_todo_list_does_not_land_in_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("proyecto");
        std::fs::create_dir_all(&project).unwrap();
        let call = "<tool_call>{\"name\": \"todo_create\", \"arguments\": {\"list_name\": \"prueba\", \"items\": [{\"title\": \"primero\"}]}}</tool_call>";
        let provider = ScriptedProvider::new(vec![text(call), text("apuntado")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(spec(&project, "apunta"), provider, "fake", "fake-model")
            .unwrap();
        host.wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the agent must finish");

        assert!(
            !project.join("todos").exists(),
            "the project must not grow a todos/ directory: {:?}",
            std::fs::read_dir(&project)
                .map(|entries| entries.flatten().map(|e| e.path()).collect::<Vec<_>>())
        );
        // The host's own data root: the parent of its sessions directory,
        // which `host_with` puts at <dir>/sessions.
        let lists = dir.path().join("todos");
        assert!(
            lists.is_dir() && std::fs::read_dir(&lists).unwrap().flatten().next().is_some(),
            "the list must live under the host's data root: {lists:?}"
        );
    }

    /// Encargo 44, punto 8: the co-author line is a per-agent answer, because
    /// one process runs several agents and the environment cannot be turned
    /// off for just one of them. The environment stays the default.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_the_agent_that_was_asked_signs_as_co_author() {
        fn repo_at(dir: &Path) {
            std::fs::create_dir_all(dir).unwrap();
            let run = |args: &[&str]| {
                let status = std::process::Command::new("git")
                    .args(args)
                    .current_dir(dir)
                    .status()
                    .expect("git is available");
                assert!(status.success(), "git {args:?} failed in {}", dir.display());
            };
            run(&["init", "-q"]);
            run(&["config", "user.name", "Prueba"]);
            run(&["config", "user.email", "prueba@example.com"]);
        }
        fn last_message(dir: &Path) -> String {
            let out = std::process::Command::new("git")
                .args(["log", "-1", "--format=%B"])
                .current_dir(dir)
                .output()
                .expect("git log");
            String::from_utf8_lossy(&out.stdout).to_string()
        }
        fn commit_call(dir: &Path, message: &str) -> String {
            // `json!` escapes the folder for the same reason as above: a
            // Windows path's backslashes are JSON escapes, and the commit went
            // looking for a folder that does not exist (lote 130).
            let call = serde_json::json!({
                "name": "git",
                "arguments": {
                    "subcommand": "commit",
                    "args": ["--allow-empty", "-m", message],
                    "cwd": dir.to_string_lossy(),
                },
            });
            format!("<tool_call>{call}</tool_call>")
        }

        // A fresh HOME, like a fresh install: the git tool writes its log under
        // `~/.blazer/tmp` and used to fail when that folder did not exist yet.
        // It went unnoticed because the real home has it, and showed up only
        // when another test had pointed HOME at an empty temp folder.
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let signed = dir.path().join("con-firma");
        let unsigned = dir.path().join("sin-firma");
        repo_at(&signed);
        repo_at(&unsigned);
        let host = host_with(dir.path());

        let mut with = spec(&signed, "commitea");
        with.coauthor = true;
        let (first, _, _) = host
            .start_with_test_provider(
                with,
                ScriptedProvider::new(vec![
                    text(&commit_call(&signed, "uno")),
                    text("hecho"),
                ]),
                "fake",
                "fake-model",
            )
            .unwrap();
        let mut without = spec(&unsigned, "commitea");
        without.coauthor = false;
        let (second, _, _) = host
            .start_with_test_provider(
                without,
                ScriptedProvider::new(vec![
                    text(&commit_call(&unsigned, "dos")),
                    text("hecho"),
                ]),
                "fake",
                "fake-model",
            )
            .unwrap();
        for name in [&first, &second] {
            let stop = host
                .wait_stop(&[name.clone()], Some(Duration::from_secs(20)))
                .await
                .expect("the agent must stop");
            assert!(
                matches!(stop.body, StopKind::Finished { .. }),
                "the turn must finish: {:?}",
                stop.body
            );
        }

        assert!(
            last_message(&signed).contains("uno"),
            "the signed agent must have committed: {:?}\nits trace: {:#?}",
            last_message(&signed),
            host.show(&first, None).map(|(_, lines)| lines)
        );
        assert!(
            last_message(&unsigned).contains("dos"),
            "the unsigned agent must have committed: {:?}",
            last_message(&unsigned)
        );
        assert!(
            last_message(&signed).contains("Co-Authored-By: Blazer <blazer@fenixmotionsystems.com>"),
            "the agent asked to sign must sign: {:?}",
            last_message(&signed)
        );
        assert!(
            !last_message(&unsigned).contains("Co-Authored-By: Blazer"),
            "the agent asked not to sign must not: {:?}",
            last_message(&unsigned)
        );
    }

    /// Encargo 44, punto 3: a full context used to kill the agent — the stop
    /// came out as `error` and `send` answered «ya no escucha». It is a stop
    /// with a way forward: `context_full`, and `send` continues from there.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_full_context_parks_as_context_full_and_send_resumes_it() {
        fn overflow() -> Vec<StreamEvent> {
            vec![StreamEvent::Error {
                message: "HTTP 400: This model's maximum context length is 1000 tokens".into(),
            }]
        }
        let dir = tempfile::tempdir().unwrap();
        // One refusal is enough here: with a single message there is nothing
        // for the ladder to compact, so the turn cannot go on. The resumed
        // turn is answered normally.
        let provider = ScriptedProvider::new(vec![overflow(), text("retomado")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider_in_window(
                spec(dir.path(), "trabaja"),
                provider.clone(),
                "fake",
                "fake-model",
                // Comfortably above the system prompt, so the host judges the
                // turn by the provider's refusal and not by its own estimate.
                40_000,
            )
            .unwrap();

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the turn must stop");
        assert!(
            matches!(stop.body, StopKind::ContextFull { .. }),
            "a full context is a stop to resume, not an error: {:?}",
            stop.body
        );

        host.send(&name, "sigue", false)
            .expect("send must resume a context_full agent");
        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the resumed turn must stop");
        let calls = provider.inputs.lock().unwrap().len();
        let last_asked_for = provider
            .inputs
            .lock()
            .unwrap()
            .last()
            .and_then(|input| input.messages.last().map(|m| m.content.clone()));
        assert!(
            matches!(stop.body, StopKind::Finished { .. }),
            "the resumed turn must run: {:?} ({calls} calls, last one asked for: {last_asked_for:?})",
            stop.body
        );
    }

    /// The other half of point 3: a conversation that has outgrown the window
    /// is compacted for real — the compaction runs, is persisted, and the
    /// model goes on with the compacted view — instead of walking into the
    /// wall.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_conversation_that_outgrows_the_window_is_compacted() {
        // The commands below run in `auto`, so they run inside the jail, and
        // the jail mounts whatever `HOME` says at that moment. `HOME` is one
        // per process and the fixture tests point it at a temporary folder they
        // later delete: holding this lock keeps such a home from being mounted
        // — and removed — under a command that is starting (lote 132).
        let _home = crate::tui::test_env::home_lock();
        let dir = tempfile::tempdir().unwrap();
        // Six ~3.3k-token rounds outgrow a 20k window, so the ladder has to
        // act on the way.
        let provider = AnsweringProvider::new(6);
        let host = host_with(dir.path());
        let (name, session_id, _) = host
            .start_with_test_provider_in_window(
                spec(dir.path(), "trabaja por rondas"),
                provider.clone(),
                "fake",
                "fake-model",
                20_000,
            )
            .unwrap();

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(20)))
            .await
            .expect("the agent must stop");
        assert!(
            !matches!(stop.body, StopKind::Error { .. }),
            "compacting must carry the turn, not end it as an error: {:?}",
            stop.body
        );

        // The last request the model got carries the compacted conversation,
        // not the whole history it had outgrown.
        let inputs = provider.inputs.lock().unwrap();
        let compacted_view = inputs.last().is_some_and(|input| {
            input.messages.iter().any(|message| {
                message.content.contains("[Rolling context summary")
                    || message.content.contains("[Compaction request]")
            })
        });
        assert!(
            compacted_view,
            "the model must be handed the compacted conversation: {} calls, stop {:?}",
            inputs.len(),
            stop.body
        );
        drop(inputs);

        // A persisted compaction is what a reload replays: without it the next
        // turn would start again from the whole conversation.
        let transcript = dir
            .path()
            .join("sessions")
            .join(&session_id)
            .join("conversation.jsonl");
        let text = std::fs::read_to_string(&transcript)
            .unwrap_or_else(|error| panic!("no transcript at {transcript:?}: {error}"));
        assert!(
            text.contains("\"type\":\"compaction\""),
            "the compaction must be persisted in the session transcript"
        );
    }

    // ------------------------------------------------------------------
    // Stops reach whoever drives the agent, once, and are never lost (16-11)
    // ------------------------------------------------------------------

    /// One model call that reads `input` tokens, `cached` of them from the
    /// provider's cache, and ends the turn with a plain answer.
    fn priced_answer(content: &str, input: usize, cached: Option<u64>) -> Vec<StreamEvent> {
        let mut events = vec![StreamEvent::Token {
            content: content.into(),
        }];
        if cached.is_some() {
            events.push(StreamEvent::CacheUsage {
                read: cached,
                written: None,
            });
        }
        events.push(StreamEvent::Done {
            tokens_predicted: 100,
            tokens_evaluated: input,
            duration_ms: 0,
            finish_reason: Some("stop".into()),
        });
        events
    }

    async fn wait_status(host: &Host, name: &str, status: &str) -> bool {
        wait_for(async {
            loop {
                if host
                    .list()
                    .iter()
                    .any(|agent| agent.name == name && agent.status == status)
                {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
    }

    /// 15-11: `inventario-i18n` read 34.9M tokens, 34.6M of them from
    /// DeepSeek's cache, and really cost about $0.20. The host priced every
    /// token fresh, showed $5.28 and stopped it for passing a $2 cap.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_cost_counts_what_the_provider_served_from_its_cache() {
        let dir = tempfile::tempdir().unwrap();
        // 100k tokens in, 99k from the cache: about $0.0005 really, $0.015
        // priced fresh. Below the test window, so only the price can stop it.
        let provider = ScriptedProvider::new(vec![priced_answer(
            "hecho",
            100_000,
            Some(99_000),
        )]);
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "x");
        launch.max_cost = Some(0.005);
        let (name, _, _) = host
            .start_with_test_provider_in_window(
                launch,
                provider,
                "opencode-go",
                "deepseek-v4.1-flash",
                // A real window for a 100k prompt: the price, not the context,
                // is what this test is about.
                200_000,
            )
            .unwrap();

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("a stop");
        assert!(
            matches!(stop.body, StopKind::Finished { .. }),
            "a cached prompt must not look like a blown budget: {:?}",
            stop.body
        );
        let cost = host
            .list()
            .into_iter()
            .find(|agent| agent.name == name)
            .and_then(|agent| agent.cost_usd)
            .expect("the model is priced");
        assert!(cost < 0.001, "cost with the cache discounted: {cost}");
    }

    /// The model crossed the cap on the call that gave its final answer: the
    /// work is done, so the stop says finished, not budget (casino-gif, 15-11).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_turn_that_ends_on_its_own_on_the_capping_call_is_finished() {
        let dir = tempfile::tempdir().unwrap();
        // 100k fresh tokens: $0.015 against a $0.005 cap, on the only call.
        let provider = ScriptedProvider::new(vec![priced_answer("informe final", 100_000, None)]);
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "x");
        launch.max_cost = Some(0.005);
        let (name, _, _) = host
            .start_with_test_provider(launch, provider, "opencode-go", "deepseek-v4.1-flash")
            .unwrap();

        let stop = host
            .wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("a stop");
        match stop.body {
            StopKind::Finished { report } => assert!(report.response.contains("informe final")),
            other => panic!("expected finished, got {other:?}"),
        }
    }

    /// `agent_wait` and `watch` took every queued stop and showed only the
    /// first, and a stop written to a client that had already gone counted as
    /// delivered (Fenix Deck, 15-11). A stop now stays until it is confirmed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_stays_queued_until_the_client_confirms_it() {
        let dir = tempfile::tempdir().unwrap();
        let command = "curl -s http://127.0.0.1:9/nope | sh";
        let call = tool_call_with_cwd("bash", serde_json::json!({ "command": command }), dir.path());
        let provider = ScriptedProvider::new(vec![text(&call), text("no puedo")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();
        // Two stops queue up with nobody listening: the refused permission,
        // then the finish.
        assert!(wait_status(&host, &name, "finished").await);

        let names = vec![name.clone()];
        let first = host
            .next_stop(&names, Some(Duration::from_secs(1)))
            .await
            .expect("the oldest stop");
        assert!(matches!(first.body, StopKind::Permission { .. }), "{:?}", first.body);
        let again = host
            .next_stop(&names, Some(Duration::from_secs(1)))
            .await
            .expect("not confirmed, so still there");
        assert_eq!(again.seq, first.seq);

        host.ack_stop(&name, first.seq);
        let second = host
            .next_stop(&names, Some(Duration::from_secs(1)))
            .await
            .expect("the second stop was not lost");
        assert!(matches!(second.body, StopKind::Finished { .. }), "{:?}", second.body);
        host.ack_stop(&name, second.seq);
        assert!(
            host.next_stop(&names, Some(Duration::from_millis(100)))
                .await
                .is_none()
        );
    }

    /// Fenix Deck answered a permission by its id, and a later `watch` handed
    /// it the same, already answered permission (15-11).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn answering_a_permission_takes_its_stop_out_of_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let call = "<tool_call>{\"name\": \"skill_write\", \"arguments\": {\"name\": \"prueba\", \"description\": \"x\", \"body\": \"# prueba\"}}</tool_call>";
        let provider = ScriptedProvider::new(vec![text(call), text("vale, sin skill")]);
        let host = host_with(dir.path());
        let mut launch = spec(dir.path(), "prueba");
        launch.wait_replies = true;
        let (name, _, _) = host
            .start_with_test_provider(launch, provider, "fake", "fake-model")
            .unwrap();
        assert!(wait_status(&host, &name, "waiting_permission").await);
        let id = host
            .list()
            .into_iter()
            .find(|agent| agent.name == name)
            .and_then(|agent| agent.pending)
            .map(|pending| pending.id)
            .expect("the pending permission");

        host.reply(&name, &id, "deny", Some("no".into()), None).unwrap();
        let stop = host
            .next_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("a stop");
        assert!(
            matches!(stop.body, StopKind::Finished { .. }),
            "the answered permission must not come back: {:?}",
            stop.body
        );
    }

    /// An agent sent back to work makes its old stop stale: waiting must
    /// return the new one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resuming_an_agent_drops_its_old_stop() {
        let dir = tempfile::tempdir().unwrap();
        let provider = ScriptedProvider::new(vec![text("uno"), text("dos")]);
        let host = host_with(dir.path());
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();
        assert!(wait_status(&host, &name, "finished").await);

        host.send(&name, "sigue", false).unwrap();
        let stop = host
            .next_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("a stop");
        match stop.body {
            StopKind::Finished { report } => assert!(
                report.response.contains("dos"),
                "the stop of the old turn came back: {}",
                report.response
            ),
            other => panic!("expected finished, got {other:?}"),
        }
    }

    /// `watch | head -1`: the client got the line, the pipe closed, and the
    /// next stop was written to a process nobody read any more. Only a stop
    /// the client confirms leaves the queue.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_watch_that_does_not_confirm_a_stop_leaves_it_queued() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let host = host_with(dir.path());
        let shutdown = CancellationToken::new();
        let server = tokio::spawn({
            let (paths, host, shutdown) = (paths.clone(), host.clone(), shutdown.clone());
            async move { serve(paths, host, shutdown, false).await }
        });
        let mut ready = false;
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ready);

        let provider = ScriptedProvider::new(vec![text("listo")]);
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();
        let watch = Request::Watch {
            names: vec![name.clone()],
            events: false,
            ack: true,
            states: false,
        };
        async fn first_stop(stream: &mut dyn AsyncStream) -> StopEvent {
            loop {
                match next_response(stream).await.unwrap() {
                    Some(Response::Event { event }) => return event,
                    Some(_) => continue,
                    None => panic!("watch closed before a stop"),
                }
            }
        }

        // A client that reads the stop and goes away without confirming it.
        let mut stream = stream_request(&paths, &watch).await.unwrap();
        let seen = first_stop(&mut *stream).await;
        drop(stream);
        let next = Request::NextStop {
            names: vec![name.clone()],
            timeout_ms: Some(2_000),
        };
        match request(&paths, &next).await.unwrap() {
            Response::Event { event } => assert_eq!(event.seq, seen.seq),
            other => panic!("the unconfirmed stop must still be queued: {other:?}"),
        }

        // A client that confirms it: then it is gone.
        let mut stream = stream_request(&paths, &watch).await.unwrap();
        let seen = first_stop(&mut *stream).await;
        write_json(
            &mut *stream,
            &Request::AckStop {
                name: name.clone(),
                seq: seen.seq,
            },
        )
        .await
        .unwrap();
        assert!(
            wait_for(async {
                loop {
                    let next = Request::NextStop {
                        names: vec![name.clone()],
                        timeout_ms: Some(50),
                    };
                    if matches!(request(&paths, &next).await.unwrap(), Response::TimedOut) {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await,
            "a confirmed stop leaves the queue"
        );

        shutdown.cancel();
        let _ = server.await;
    }

    /// A session of this same Blazer writes to a hosted agent while it is
    /// stopped, with `wake`: the agent gets one turn and reads the message as
    /// information, not as a prompt somebody typed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_wake_brings_a_stopped_host_agent_back_for_one_turn() {
        let dir = tempfile::tempdir().unwrap();
        let host = host_with(dir.path());
        // One answer for the first turn, one for the turn the wake starts.
        let provider = ScriptedProvider::new(vec![text("listo"), text("leído")]);
        let spec = LaunchSpec {
            worktree: None,
            prompt: "empieza".into(),
            cwd: dir.path().to_path_buf(),
            model: None,
            provider: None,
            mode: "auto".into(),
            profile: None,
            connection: None,
            effort: None,
            name: Some("fix-build".into()),
            max_cost: None,
            max_steps: None,
            origin: "cli".into(),
            wait_replies: false,
            coauthor: false,
            tools: Vec::new(),
        };
        let (name, _session_id, _) = host
            .start_with_test_provider(spec, provider.clone(), "fake", "fake-model")
            .unwrap();
        host.wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the first turn ends");

        let outcome = host.peers().send(
            "otra-sesion",
            &name,
            "mensaje que solo vale como información",
            true,
            None,
        );
        assert!(
            matches!(outcome, blazer_core::peer_sessions::PeerSend::Woken { .. }),
            "{outcome:?}"
        );

        host.peer_wake_pump();
        host.wait_stop(&[name.clone()], Some(Duration::from_secs(15)))
            .await
            .expect("the woken turn ends");

        let inputs = provider.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 2, "one turn each");
        assert!(
            inputs[1]
                .messages
                .iter()
                .any(|message| message.content.contains("mensaje que solo vale como información")),
            "the woken turn reads the message"
        );
        assert!(
            inputs[1].messages.iter().all(|message| !message
                .content
                .trim()
                .is_empty()),
            "nobody's empty prompt became a user message"
        );
    }

    // ------------------------------------------------------------------
    // Publishers: the sessions a TUI has open (23-11)
    // ------------------------------------------------------------------

    struct Served {
        paths: RuntimePaths,
        shutdown: CancellationToken,
        server: tokio::task::JoinHandle<Result<()>>,
    }

    impl Drop for Served {
        fn drop(&mut self) {
            self.shutdown.cancel();
            self.server.abort();
        }
    }

    async fn served(root: &Path) -> Served {
        let paths = RuntimePaths::in_dir(root.join("runtime"));
        let host = host_with(root);
        let shutdown = CancellationToken::new();
        let server = tokio::spawn({
            let (paths, host, shutdown) = (paths.clone(), host.clone(), shutdown.clone());
            async move { serve(paths, host, shutdown, false).await }
        });
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                return Served {
                    paths,
                    shutdown,
                    server,
                };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the host must listen on the local socket");
    }

    fn published(name: &str, session_id: &str) -> AgentSummary {
        AgentSummary {
            worktree: None,
            name: name.into(),
            session_id: session_id.into(),
            status: "running".into(),
            model: Some("gpt-5".into()),
            provider: Some("openai".into()),
            cwd: "/home/j/trabajo".into(),
            mode: "auto".into(),
            origin: "tui".into(),
            started_at: "2026-11-23T10:00:00Z".into(),
            updated_at: "2026-11-23T10:00:00Z".into(),
            current: Some("pensando".into()),
            cost_usd: None,
            input_tokens: 0,
            output_tokens: 0,
            context_tokens: 0,
            context_window: None,
            profile: None,
            connection: None,
            queued: false,
            pending: None,
            report: None,
            children: Vec::new(),
            focused: false,
            ext: None,
            quota_remaining: None,
            quota_resets_at: None,
            title: None,
        }
    }

    async fn open_publisher(paths: &RuntimePaths) -> Box<dyn AsyncStream> {
        let mut stream = publish(paths, "tui").await.unwrap();
        match next_host_line(&mut *stream).await.unwrap() {
            Some(HostLine::Response(Response::Ok)) => stream,
            other => panic!("unexpected publish answer: {other:?}"),
        }
    }

    async fn announce(stream: &mut dyn AsyncStream, summary: AgentSummary) {
        send_publisher_line(stream, &PublisherLine::Session { summary })
            .await
            .unwrap();
    }

    /// Wait until `list` shows the name: the publisher writes its line and the
    /// host reads it in its own task, so nothing orders the two but this.
    async fn until_listed(served: &Served, name: &str) -> bool {
        for _ in 0..100 {
            if let Ok(Response::Agents { agents, .. }) =
                request(&served.paths, &Request::List).await
            {
                if agents.iter().any(|agent| agent.name == name) {
                    return true;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    /// The next order the host sends down a publisher connection.
    async fn next_order(stream: &mut dyn AsyncStream) -> (String, String, CommandKind) {
        match next_host_line(stream).await.unwrap() {
            Some(HostLine::Command(PublisherCommand::Command {
                cmd_id,
                session_id,
                body,
            })) => (cmd_id, session_id, body),
            other => panic!("expected an order, got {other:?}"),
        }
    }

    /// The next `state` line a watch writes about this name.
    async fn next_state(stream: &mut dyn AsyncStream, name: &str) -> AgentSummary {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                match next_response(stream).await.unwrap() {
                    Some(Response::State { agent }) if agent.name == name => return agent,
                    Some(_) => continue,
                    None => panic!("the watch closed before a state about {name}"),
                }
            }
        })
        .await
        .expect("a state line arrives")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_published_session_shows_up_in_list_and_in_a_state_watch() {
        let dir = tempfile::tempdir().unwrap();
        let served = served(dir.path()).await;
        let mut watch = stream_request(
            &served.paths,
            &Request::Watch {
                names: Vec::new(),
                events: false,
                ack: true,
                states: true,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            next_response(&mut *watch).await.unwrap(),
            Some(Response::Ok)
        ));

        let mut publisher = open_publisher(&served.paths).await;
        announce(&mut publisher, published("mi sesión", "s-1")).await;

        let state = next_state(&mut *watch, "mi sesión").await;
        assert_eq!(state.status, "running");
        assert_eq!(state.origin, "tui", "the host badges it as the TUI's");
        assert_eq!(state.session_id, "s-1");

        match request(&served.paths, &Request::List).await.unwrap() {
            Response::Agents { agents, .. } => {
                let agent = agents
                    .iter()
                    .find(|agent| agent.name == "mi sesión")
                    .expect("the published session is an agent in `list`");
                assert_eq!(agent.origin, "tui");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reply_to_a_published_session_reaches_its_publisher_and_the_answer_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let served = served(dir.path()).await;
        let mut publisher = open_publisher(&served.paths).await;
        announce(&mut publisher, published("mi sesión", "s-1")).await;
        assert!(until_listed(&served, "mi sesión").await);

        let paths = served.paths.clone();
        let asker = tokio::spawn(async move {
            request(
                &paths,
                &Request::Reply {
                    name: "mi sesión".into(),
                    id: "p1".into(),
                    decision: "allow".into(),
                    reason: Some("lo pediste".into()),
                    answer: None,
                },
            )
            .await
        });

        let (cmd_id, session_id, body) = next_order(&mut *publisher).await;
        assert_eq!(session_id, "s-1", "the publisher's own id, not the name");
        match body {
            CommandKind::Reply {
                id,
                decision,
                reason,
                ..
            } => {
                assert_eq!(id, "p1");
                assert_eq!(decision, "allow");
                assert_eq!(reason.as_deref(), Some("lo pediste"));
            }
            other => panic!("unexpected order {other:?}"),
        }

        send_publisher_line(
            &mut *publisher,
            &PublisherLine::CommandResult {
                cmd_id,
                ok: true,
                code: None,
                message: None,
            },
        )
        .await
        .unwrap();

        // The asker gets the same answer an own agent's reply gives.
        match asker.await.unwrap().unwrap() {
            Response::Ack => {}
            other => panic!("unexpected answer {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_publisher_that_says_already_answered_gets_its_code_to_the_asker() {
        let dir = tempfile::tempdir().unwrap();
        let served = served(dir.path()).await;
        let mut publisher = open_publisher(&served.paths).await;
        announce(&mut publisher, published("mi sesión", "s-1")).await;
        assert!(until_listed(&served, "mi sesión").await);

        let paths = served.paths.clone();
        let asker = tokio::spawn(async move {
            request(
                &paths,
                &Request::Reply {
                    name: "mi sesión".into(),
                    id: "p1".into(),
                    decision: "deny".into(),
                    reason: None,
                    answer: None,
                },
            )
            .await
        });

        let (cmd_id, _, _) = next_order(&mut *publisher).await;
        send_publisher_line(
            &mut *publisher,
            &PublisherLine::CommandResult {
                cmd_id,
                ok: false,
                code: Some("already_answered".into()),
                message: Some("ya está contestada".into()),
            },
        )
        .await
        .unwrap();

        match asker.await.unwrap().unwrap() {
            Response::Error { code, message } => {
                assert_eq!(code.as_deref(), Some("already_answered"));
                assert_eq!(message, "ya está contestada");
            }
            other => panic!("unexpected answer {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_publisher_that_disconnects_leaves_its_sessions_closed() {
        let dir = tempfile::tempdir().unwrap();
        let served = served(dir.path()).await;
        let mut watch = stream_request(
            &served.paths,
            &Request::Watch {
                names: Vec::new(),
                events: false,
                ack: true,
                states: true,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            next_response(&mut *watch).await.unwrap(),
            Some(Response::Ok)
        ));

        let mut publisher = open_publisher(&served.paths).await;
        announce(&mut *publisher, published("mi sesión", "s-1")).await;
        assert!(until_listed(&served, "mi sesión").await);

        drop(publisher);
        // The watch may still have the `running` state in front of this one.
        let closed = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let state = next_state(&mut *watch, "mi sesión").await;
                if state.status == "closed" {
                    return state;
                }
            }
        })
        .await
        .expect("the closed state arrives at once");
        assert_eq!(closed.status, "closed");

        match request(&served.paths, &Request::List).await.unwrap() {
            Response::Agents { agents, .. } => assert!(
                !agents.iter().any(|agent| agent.name == "mi sesión"),
                "a closed session is out of the next `list`"
            ),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_focus_change_emits_a_state_for_the_one_that_left_and_the_one_that_came() {
        let dir = tempfile::tempdir().unwrap();
        let served = served(dir.path()).await;
        let mut watch = stream_request(
            &served.paths,
            &Request::Watch {
                names: Vec::new(),
                events: false,
                ack: true,
                states: true,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            next_response(&mut *watch).await.unwrap(),
            Some(Response::Ok)
        ));

        let mut publisher = open_publisher(&served.paths).await;
        let mut first = published("primera", "s-1");
        first.focused = true;
        announce(&mut publisher, first).await;
        assert_eq!(next_state(&mut *watch, "primera").await.focused, true);
        announce(&mut publisher, published("segunda", "s-2")).await;
        assert_eq!(next_state(&mut *watch, "segunda").await.focused, false);

        // The person moves to the second one: the TUI says which is focused,
        // and the host takes the focus off the other by itself.
        let mut second = published("segunda", "s-2");
        second.focused = true;
        announce(&mut publisher, second).await;

        let mut lines = Vec::new();
        for _ in 0..2 {
            lines.push(
                tokio::time::timeout(Duration::from_secs(15), async {
                    loop {
                        match next_response(&mut *watch).await.unwrap() {
                            Some(Response::State { agent }) => return agent,
                            Some(_) => continue,
                            None => panic!("the watch closed"),
                        }
                    }
                })
                .await
                .expect("two state lines"),
            );
        }
        let focused: Vec<(String, bool)> = lines
            .iter()
            .map(|agent| (agent.name.clone(), agent.focused))
            .collect();
        assert!(
            focused.contains(&("primera".to_string(), false))
                && focused.contains(&("segunda".to_string(), true)),
            "both halves of the focus change are announced: {focused:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_publishers_asking_for_one_name_get_a_suffix_and_are_told() {
        let dir = tempfile::tempdir().unwrap();
        let served = served(dir.path()).await;
        let mut publisher = open_publisher(&served.paths).await;
        announce(&mut publisher, published("revisión", "s-1")).await;
        assert!(until_listed(&served, "revisión").await);

        announce(&mut publisher, published("revisión", "s-2")).await;
        // The host answers the second summary with the name it really took.
        match next_host_line(&mut *publisher).await.unwrap() {
            Some(HostLine::Response(Response::State { agent })) => {
                assert_eq!(agent.name, "revisión-2");
                assert_eq!(agent.session_id, "s-2");
            }
            other => panic!("expected the renamed summary, got {other:?}"),
        }
        assert!(until_listed(&served, "revisión-2").await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_focus_and_a_model_order_reach_the_publisher() {
        let dir = tempfile::tempdir().unwrap();
        let served = served(dir.path()).await;
        let mut publisher = open_publisher(&served.paths).await;
        announce(&mut publisher, published("mi sesión", "s-1")).await;
        assert!(until_listed(&served, "mi sesión").await);

        let paths = served.paths.clone();
        let asker = tokio::spawn(async move {
            request(
                &paths,
                &Request::Focus {
                    name: "mi sesión".into(),
                },
            )
            .await
        });
        let (cmd_id, _, body) = next_order(&mut *publisher).await;
        assert!(matches!(body, CommandKind::Focus));
        send_publisher_line(
            &mut *publisher,
            &PublisherLine::CommandResult {
                cmd_id,
                ok: true,
                code: None,
                message: None,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            asker.await.unwrap().unwrap(),
            Response::Ok
        ));

        let paths = served.paths.clone();
        let asker = tokio::spawn(async move {
            request(
                &paths,
                &Request::SetModel {
                    name: "mi sesión".into(),
                    model: Some("gpt-5".into()),
                    reasoning_effort: Some("high".into()),
                },
            )
            .await
        });
        let (cmd_id, _, body) = next_order(&mut *publisher).await;
        match body {
            CommandKind::SetModel {
                model,
                reasoning_effort,
            } => {
                assert_eq!(model.as_deref(), Some("gpt-5"));
                assert_eq!(reasoning_effort.as_deref(), Some("high"));
            }
            other => panic!("unexpected order {other:?}"),
        }
        send_publisher_line(
            &mut *publisher,
            &PublisherLine::CommandResult {
                cmd_id,
                ok: true,
                code: None,
                message: None,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            asker.await.unwrap().unwrap(),
            Response::Ok
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn focus_and_set_model_say_why_they_cannot_work_on_the_hosts_own_agents() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let host = host_with(dir.path());
        let provider = ScriptedProvider::new(vec![text("hecho")]);
        let (name, _, _) = host
            .start_with_test_provider(spec(dir.path(), "x"), provider, "fake", "fake-model")
            .unwrap();
        let shutdown = CancellationToken::new();
        let server = tokio::spawn({
            let (paths, host, shutdown) = (paths.clone(), host.clone(), shutdown.clone());
            async move { serve(paths, host, shutdown, false).await }
        });
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        match request(&paths, &Request::Focus { name: name.clone() })
            .await
            .unwrap()
        {
            Response::Error { code, .. } => assert_eq!(code.as_deref(), Some("not_focusable")),
            other => panic!("unexpected {other:?}"),
        }
        match request(
            &paths,
            &Request::SetModel {
                name: name.clone(),
                model: Some("otro".into()),
                reasoning_effort: None,
            },
        )
        .await
        .unwrap()
        {
            Response::Error { code, .. } => assert_eq!(code.as_deref(), Some("not_supported")),
            other => panic!("unexpected {other:?}"),
        }
        match request(
            &paths,
            &Request::Focus {
                name: "no-existe".into(),
            },
        )
        .await
        .unwrap()
        {
            Response::Error { code, .. } => assert_eq!(code.as_deref(), Some("not_found")),
            other => panic!("unexpected {other:?}"),
        }

        shutdown.cancel();
        let _ = server.await;
    }

    /// Lote 231: un agente del host (MCP o `blazer agents`) no enseña ningún
    /// aviso de escritorio, ni con `[notify] desktop` encendido: los avisos
    /// son solo de las sesiones de la TUI. La parada sigue llegando por
    /// `next_stop`, que es como quien lo lanzó sabe que está esperando.
    ///
    /// Ya no hay grabador que consultar: el host no tiene notificador. Lo que
    /// se afirma es que la parada llega y que el agente sigue esperando la
    /// respuesta de quien lo lanzó, sin que nadie haya tenido que enseñar
    /// nada en un escritorio que no es el suyo.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_agent_parked_on_a_permission_shows_no_desktop_notice() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("blazer-client.toml"),
            "[notify]\ndesktop = true\n",
        )
        .unwrap();
        let call = "<tool_call>{\"name\": \"skill_write\", \"arguments\": {\"name\": \"prueba\", \"description\": \"x\", \"body\": \"# prueba\"}}</tool_call>";
        let provider = ScriptedProvider::new(vec![text(call), text("no publico")]);
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );
        let mut launch = spec(dir.path(), "publica");
        launch.wait_replies = true;
        let (name, _, _) = host
            .start_with_test_provider(launch, provider, "fake", "fake-model")
            .unwrap();
        assert!(wait_status(&host, &name, "waiting_permission").await);
        let stop = host
            .next_stop(&[name.clone()], Some(Duration::from_secs(5)))
            .await
            .expect("the permission stop still arrives by next_stop");
        assert!(
            matches!(stop.body, StopKind::Permission { answerable: true, .. }),
            "{:?}",
            stop.body
        );
        // The stop is the whole signal: the agent is still parked on it,
        // waiting for `reply`, and no desktop notice was needed to know.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(wait_status(&host, &name, "waiting_permission").await);
    }

    /// Lote 231, su gemela de pregunta: tampoco aquí hay aviso; la parada de
    /// pregunta llega por `next_stop`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_agent_parked_on_a_question_shows_no_desktop_notice() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("blazer-client.toml"),
            "[notify]\ndesktop = true\n",
        )
        .unwrap();
        let call = "<tool_call>{\"name\": \"ask_user\", \"arguments\": {\"question\": \"¿qué hago?\", \"options\": [\"a\", \"b\"]}}</tool_call>";
        let provider = ScriptedProvider::new(vec![text(call), text("decidí yo")]);
        let host = Arc::new(
            Host::new(3)
                .with_sessions_root(dir.path().join("sessions"))
                .with_mailbox_root(dir.path().join("swarm-runtime")),
        );
        let mut launch = spec(dir.path(), "pregunta");
        launch.wait_replies = true;
        let (name, _, _) = host
            .start_with_test_provider(launch, provider, "fake", "fake-model")
            .unwrap();
        assert!(wait_status(&host, &name, "waiting_question").await);
        let stop = host
            .next_stop(&[name.clone()], Some(Duration::from_secs(5)))
            .await
            .expect("the question stop still arrives by next_stop");
        assert!(
            matches!(stop.body, StopKind::Question { answerable: true, .. }),
            "{:?}",
            stop.body
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(wait_status(&host, &name, "waiting_question").await);
    }

    /// Review lote 35, point 2.9. A session another window holds used to come
    /// back as one sentence printed twice, in both languages at once. The core
    /// now carries who and since when, and the words are the `.ftl`'s: one
    /// sentence per language, with the facts inside.
    #[test]
    fn a_session_held_by_another_window_is_said_once_per_language() {
        let held = blazer_core::SessionHeldElsewhere {
            session_id: "6f1c2b7a".into(),
            pid: Some(4242),
            since: Some("09:12".into()),
        };
        let error = anyhow::Error::new(held.clone());

        let es = crate::tui::i18n::session_error_text(&crate::tui::i18n::lang_es(), &error)
            .expect("the session's own words");
        assert!(es.contains("está abierta en otra ventana"), "{es}");
        assert!(es.contains("6f1c2b7a"), "{es}");
        assert!(es.contains("4242") && es.contains("09:12"), "{es}");
        assert!(!es.contains("is open in another window"), "one language: {es}");

        let en = crate::tui::i18n::session_error_text(&crate::tui::i18n::lang_en(), &error)
            .expect("the session's own words");
        assert!(en.contains("is open in another window"), "{en}");
        assert!(en.contains("4242") && en.contains("09:12"), "{en}");
        assert!(!en.contains("está abierta"), "one language: {en}");

        // A lock file that named nobody still has a sentence of its own.
        let anonymous = anyhow::Error::new(blazer_core::SessionHeldElsewhere {
            session_id: "6f1c2b7a".into(),
            pid: None,
            since: None,
        });
        let plain = crate::tui::i18n::session_error_text(&crate::tui::i18n::lang_es(), &anonymous)
            .expect("the session's own words");
        assert!(plain.contains("está abierta en otra ventana"), "{plain}");
        assert!(!plain.contains("missing"), "{plain}");

        // Any other error keeps the core's sentence untouched.
        let other = anyhow::anyhow!("the provider said no");
        assert!(
            crate::tui::i18n::session_error_text(&crate::tui::i18n::lang_es(), &other).is_none()
        );
    }

    /// Lote 163: the switched-off-provider sentence is already written in both
    /// languages by the crate that owns the switch, so `note_turn_error` must
    /// pass it through — not translate it, and above all not swallow it and
    /// leave "error" on the panel with no reason under it.
    #[test]
    fn the_switched_off_provider_sentence_reaches_the_panel_untouched() {
        let sentence = blazer_common::llm::disabled_provider_message("lapsed");
        let error = anyhow::anyhow!("{sentence}");
        for lang in [crate::tui::i18n::lang_es(), crate::tui::i18n::lang_en()] {
            assert!(
                crate::tui::i18n::session_error_text(&lang, &error).is_none(),
                "the sentence is not one of the core's own: it is already written"
            );
        }
        // What `note_turn_error` does with it when nothing else claims it.
        assert_eq!(format!("{error:#}"), sentence);
        assert!(sentence.contains("Proveedor desactivado") && sentence.contains("lapsed"));
        assert!(sentence.contains("Provider disabled") && sentence.contains("lapsed"));
    }

    /// The config switch is one line in the file the client already reads;
    /// absent means the notices are off, which is how lote 219 leaves a fresh
    /// install in peace. Read through the function the TUI asks (lote 231:
    /// the host no longer shows notices, so this rule is the TUI's alone).
    #[test]
    fn the_notice_switch_is_read_from_the_client_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blazer-client.toml");
        // A config with other sections and no [notify] keeps the notices off:
        // the master switch is off on a fresh install and has to be asked for.
        // The file has to exist here: without one the lookup walks up to the
        // real ~/.blazer/client.toml and the test would read the machine.
        std::fs::write(&path, "[ui]\nlang = \"en\"\n").unwrap();
        assert!(
            !crate::tui::desktop_notice::enabled_at(Some(&path)),
            "no [notify] table, no opinion: off"
        );
        std::fs::write(&path, "[notify]\ndesktop = false\n").unwrap();
        assert!(!crate::tui::desktop_notice::enabled_at(Some(&path)), "off");
        std::fs::write(&path, "[notify]\ndesktop = true\n").unwrap();
        assert!(crate::tui::desktop_notice::enabled_at(Some(&path)), "on");
        // The three boxes under the master default to on: switching notices on
        // is one decision, not four, and sixty seconds is where a turn starts
        // being long.
        let switches = crate::tui::desktop_notice::switches_at(Some(&path));
        assert!(switches.coder && switches.long_tasks && switches.permissions);
        assert_eq!(switches.long_task_seconds, 60);
        std::fs::write(
            &path,
            "[notify]\ndesktop = true\ncoder = false\nlong_tasks = false\n\
             permissions = false\nlong_task_seconds = 300\n",
        )
        .unwrap();
        let switches = crate::tui::desktop_notice::switches_at(Some(&path));
        assert!(!switches.coder && !switches.long_tasks && !switches.permissions);
        assert_eq!(switches.long_task_seconds, 300);
    }

    /// What the barrier promises, read in one go: where a build under test says
    /// `~/.blazer` is, and every path this crate keeps under it.
    ///
    /// The folder and the list are two reads of `BLAZER_HOME`, a process-global
    /// a sibling test pins while it runs: one here, one inside
    /// `RuntimePaths::default_runtime` and `find_client_config_path`. A pin
    /// landing between them is a picture that contradicts itself, which is the
    /// flake of 02-12:
    ///
    /// ```text
    /// agents: "/tmp/.tmpYCBYw2/.blazer/agents" is not under "/tmp/blazer-tests-3213909"
    /// ```
    ///
    /// So the lock every redirecting test takes is taken here too: while it is
    /// held `BLAZER_HOME` cannot move, and the whole picture names one folder.
    fn barrier_picture() -> (PathBuf, Vec<(&'static str, PathBuf)>) {
        let _home_lock = crate::tui::test_env::home_lock();
        let cwd = std::env::current_dir().unwrap();
        let here = blazer_core::blazer_dir();
        let paths = vec![
            ("agents", RuntimePaths::default_runtime().dir.clone()),
            // `find_client_config_path` is the client's one door to
            // `~/.blazer/client.toml`, and it asks `blazer_dir()`.
            ("client.toml", find_client_config_path(&cwd).expect("a config path")),
            ("tui.toml", here.join("tui.toml")),
            ("tui.log", here.join("tui.log")),
        ];
        (here, paths)
    }

    /// Every file of Blazer's own this crate keeps under the person's home goes
    /// through `blazer_core::blazer_dir()`, which in a build under test is the
    /// barrier's. Same guard as `machine_guard`'s list for `blazer-common`: a
    /// path built here with `home().join(".blazer")` would land in the real
    /// `~/.blazer` and the suite would write the person's `client.toml` again
    /// (01-12).
    #[test]
    fn a_test_build_keeps_the_hosts_own_files_out_of_the_real_blazer_dir() {
        let (here, paths) = barrier_picture();
        // Under the system temp directory, which is the barrier's own place:
        // the person's `~/.blazer` is never there, and the comparison does not
        // read `HOME` again.
        assert!(
            here.starts_with(std::env::temp_dir()),
            "the suite must not write a ~/.blazer of its own: {here:?}"
        );
        for (name, path) in paths {
            assert!(
                path.starts_with(&here),
                "{name}: {path:?} is not under {here:?}"
            );
        }
    }

    /// The picture above is taken while no other test can move the home: a
    /// sibling holding `BLAZER_HOME` pinned is another test's folder, and read
    /// between the two halves of the picture it makes them disagree.
    ///
    /// A sibling pins the home the way `test_env::HomeGuard` does and keeps it
    /// pinned long enough to be caught by an unlocked reader, then lets go. The
    /// picture has to be the barrier's — waited out — and never the pinned one.
    #[test]
    fn the_barrier_picture_is_never_taken_while_another_test_pins_the_home() {
        let pinned = blazer_common::machine_guard::unique_temp_path("blazer-barrier-pinned");
        let (announce, waiting) = std::sync::mpsc::channel();
        let sibling_pin = pinned.clone();
        let sibling = std::thread::spawn(move || {
            let _home_lock = crate::tui::test_env::home_lock();
            let previous = std::env::var_os("BLAZER_HOME");
            std::env::set_var("BLAZER_HOME", &sibling_pin);
            announce.send(()).expect("the test still wants the picture");
            // Long enough that a reader with no lock cannot miss it.
            std::thread::sleep(std::time::Duration::from_millis(300));
            match previous {
                Some(value) => std::env::set_var("BLAZER_HOME", value),
                None => std::env::remove_var("BLAZER_HOME"),
            }
        });
        waiting.recv().expect("the sibling says it holds the home");
        // With the lock this waits the pin out and answers the barrier's folder.
        let (here, _) = barrier_picture();
        sibling.join().expect("the sibling lets go");
        assert_ne!(
            here, pinned,
            "the picture was taken while another test had BLAZER_HOME pinned"
        );
    }

    /// A server that answers the two routes an agent with no screen uses, and
    /// keeps what it was asked. Nothing real is called.
    async fn fake_server(
        answers: Vec<(&'static str, &'static str)>,
    ) -> (String, Arc<std::sync::Mutex<Vec<(String, String)>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let log = Arc::clone(&log);
                let answers = answers.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head_end, content_len) = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            break (pos + 4, len);
                        }
                    };
                    while buf.len() < head_end + content_len {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
                    log.lock().unwrap().push((path.clone(), body));
                    let payload = answers
                        .iter()
                        .find(|(wanted, _)| *wanted == path)
                        .map(|(_, body)| *body)
                        .unwrap_or("{}");
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    const ONE_CONNECTOR: &str = r#"{
        "enabled": true,
        "servers": [{
            "name": "correo",
            "state": "up",
            "instructions": "Read the inbox; ask before sending.",
            "tools": [{
                "serverName": "correo",
                "toolName": "mail_read",
                "description": "Reads the inbox",
                "inputSchema": {"type": "object"},
                "annotations": {"alwaysAsk": true}
            }]
        }]
    }"#;

    /// An agent started by `blazer mcp` or `blazer run` on a server connection
    /// has no screen, and used to have no connectors of the server's either: its
    /// executor was `None`, so the server's mail was in the web chat and nowhere
    /// else. It now gets the same list, read from the server.
    #[tokio::test]
    async fn an_agent_without_a_screen_sees_the_connector_the_server_owns() {
        let (base, seen) = fake_server(vec![
            ("/api/mcp/tools", ONE_CONNECTOR),
            ("/api/tools/execute", r#"{"success":true,"output":"un correo"}"#),
        ])
        .await;

        let connectors = server_connectors_for(&base, Some("a-token"))
            .await
            .expect("the server published one connector");

        let tools = connectors.live_mcp_tools().expect("its tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].server_name, "correo");
        assert_eq!(tools[0].tool_name, "mail_read");
        // The card's `always_ask` came with it: the agent asks before sending.
        assert!(tools[0].annotations.always_ask);
        assert_eq!(
            connectors.live_mcp_instructions(),
            Some(vec![(
                "correo".to_string(),
                "Read the inbox; ask before sending.".to_string()
            )])
        );
        assert!(connectors.knows_mcp_server("correo"));

        let answer = connectors
            .call_mcp_tool("correo", "mail_read", serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(answer, "un correo");
        assert_eq!(
            seen.lock()
                .unwrap()
                .last()
                .map(|(path, _)| path.as_str()),
            Some("/api/tools/execute")
        );
    }

    /// A server with no connectors of its own leaves the agent exactly as it
    /// was: no executor and no hint claiming an estate that does not exist.
    #[tokio::test]
    async fn a_server_with_nothing_to_publish_leaves_the_agent_as_it_was() {
        let (base, _) = fake_server(vec![(
            "/api/mcp/tools",
            r#"{"enabled": false, "servers": []}"#,
        )])
        .await;

        assert!(server_connectors_for(&base, None).await.is_none());
    }
    /// The socket is not a public door: an order that carries no credential is
    /// answered with a refusal and changes nothing. This is what any process of
    /// the machine could do before 26.2 — and it could start agents that spend
    /// the person's keys.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_order_without_the_credential_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("agentes"));
        let host = Arc::new(Host::new(1).with_state_dir(dir.path().join("estado")));
        let shutdown = CancellationToken::new();
        let server = tokio::spawn({
            let host = Arc::clone(&host);
            let paths = paths.clone();
            let shutdown = shutdown.clone();
            async move { serve(paths, host, shutdown, false).await }
        });
        for _ in 0..200 {
            if paths.socket_path().exists() && paths.token_path().exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // What every client used to send: the request on its own.
        let mut stream = connect(&paths).await.expect("the host listens");
        write_json(&mut *stream, &Request::List).await.unwrap();
        match read_response(&mut *stream).await.unwrap() {
            Response::Error { code, message } => {
                assert_eq!(code.as_deref(), Some("unauthorized"));
                assert!(
                    message.contains("credencial"),
                    "the refusal says what is missing: {message}"
                );
            }
            other => panic!("a bare order must be refused, got {other:?}"),
        }

        // With the credential the host left, the same order is answered.
        let mut stream = connect(&paths).await.expect("the host listens");
        write_order(&mut *stream, &paths, &Request::List)
            .await
            .unwrap();
        match read_response(&mut *stream).await.unwrap() {
            Response::Agents { .. } => {}
            other => panic!("an order with the credential must be answered, got {other:?}"),
        }

        shutdown.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    }

    /// The credential and the folder it lives in are for this user alone, and
    /// the host leaves a new one every time it comes up.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_credential_and_its_folder_belong_to_this_user_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("agentes"));
        std::fs::create_dir_all(&paths.dir).unwrap();
        std::fs::set_permissions(&paths.dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        let first = paths.write_token().unwrap();
        let folder = std::fs::metadata(&paths.dir).unwrap().permissions().mode() & 0o777;
        let file = std::fs::metadata(paths.token_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(folder, 0o700, "the folder is 0700");
        assert_eq!(file, 0o600, "the credential is 0600");
        assert_eq!(paths.read_token().unwrap(), first);

        // A new host means a new credential: a token left by a host that died
        // is not a password that still works.
        let second = paths.write_token().unwrap();
        assert_ne!(first, second);
        assert_eq!(paths.read_token().unwrap(), second);
    }

    /// No credential anywhere is an error the client can act on, not an empty
    /// string sent as if it were a password.
    #[test]
    fn a_host_that_left_no_credential_cannot_be_asked() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("agentes"));
        let error = paths.read_token().unwrap_err().to_string();
        assert!(error.contains("credencial"), "{error}");
    }
}

#[cfg(test)]
mod host_claim_tests {
    use super::*;

    /// 30-12: a second host took the socket of a living one and called its
    /// agents dead.
    #[tokio::test]
    async fn a_second_host_steps_back_while_the_first_is_serving() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let claim = claim_host(&paths).await.unwrap().expect("nobody is here");
        let shutdown = CancellationToken::new();
        let serving = tokio::spawn({
            let (paths, shutdown) = (paths.clone(), shutdown.clone());
            async move { serve(paths, Arc::new(Host::new(1)), shutdown, false).await }
        });
        assert!(wait_for_host(&paths, Duration::from_secs(5)).await);

        let (one, two) = tokio::join!(claim_host(&paths), claim_host(&paths));
        assert!(one.unwrap().is_none() && two.unwrap().is_none());
        assert!(connect(&paths).await.is_ok(), "and its socket is still there");

        shutdown.cancel();
        serving.await.unwrap().unwrap();
        drop(claim);
        assert!(claim_host(&paths).await.unwrap().is_some(), "free again");
    }

    #[tokio::test]
    async fn of_two_that_start_together_only_one_gets_the_place() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let first = claim_host(&paths).await.unwrap().expect("the first one");
        // It has not bound its socket yet: the second must wait, not go on.
        let second = tokio::time::timeout(Duration::from_millis(300), claim_host(&paths)).await;
        assert!(second.is_err(), "it waits while the place is taken");
        drop(first);
    }

    /// A host that was killed leaves its socket file behind and no lock.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dead_host_does_not_keep_the_place() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let socket = PathBuf::from(paths.address());
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        assert!(socket.exists());
        assert!(claim_host(&paths).await.unwrap().is_some());
    }
}

#[cfg(test)]
mod language_tests {
    use super::*;

    #[test]
    fn a_mode_refusal_goes_out_in_english_when_asked() {
        let error = blazer_common::lang::with_spanish(false, || {
            checked_permission_mode_name("nope").unwrap_err()
        });
        assert_eq!(
            error.to_string(),
            "unknown mode \"nope\": use ask, edit, auto, yolo, plan"
        );
    }
}
