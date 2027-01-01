// Keeps each MCP server apart from the agent that uses it: a server that hangs,
// dies or never starts costs the caller an error, never a stuck turn. The
// manager notices on its own, recovers in the background within a limit, and
// past that leaves the server down and says so.

use crate::asks::{Acceptance, ConnectorDemands, Demand, ToolClaims};
use crate::client::McpClient;
use crate::expand_server_config;
use crate::transport::PermanentConnectError;
use crate::types::{McpOrigin, McpServerConfig};
use crate::{mcp_result_to_string, wrap_untrusted_mcp_output};
use async_trait::async_trait;
use blazer_core::agent::{McpServerSnapshot, McpServerState, McpToolExecutor};
use blazer_core::tools::search::{McpToolAnnotations, McpToolEntry};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

// ---------------------------------------------------------------------------
// Status and events
// ---------------------------------------------------------------------------

/// What the manager currently knows about one server's connection.
#[derive(Debug, Clone)]
pub enum McpServerStatus {
    Connected {
        tool_count: usize,
    },
    Connecting,
    Disconnected {
        last_error: Option<String>,
    },
    /// Dropped; retrying on its own is scheduled for `retry_at`.
    Failed {
        error: String,
        retry_at: Instant,
    },
    /// Down for good; nothing retries until somebody restarts it.
    Dead {
        error: String,
    },
}

impl McpServerStatus {
    /// Short line shown by `/mcp status` and the server's API.
    pub fn display(&self) -> String {
        match self {
            Self::Connected { tool_count } => {
                let plural = if *tool_count == 1 { "" } else { "s" };
                format!("connected ({} tool{})", tool_count, plural)
            }
            Self::Connecting => "connecting…".to_owned(),
            Self::Disconnected { last_error: None } => "disconnected".to_owned(),
            Self::Disconnected {
                last_error: Some(error),
            } => format!("disconnected ({})", first_line(error)),
            Self::Failed { error, retry_at } => {
                let wait = retry_at
                    .saturating_duration_since(Instant::now())
                    .as_secs();
                format!("failed – {} (retry in {}s)", first_line(error), wait)
            }
            Self::Dead { error } => format!("down – {}", first_line(error)),
        }
    }
}

/// A status line shows only the first line of a server's output.
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or(text)
}

/// What the user should hear about. Sent once per change.
#[derive(Debug, Clone, PartialEq)]
pub enum McpEvent {
    /// Stopped working or would not start; recovery is under way.
    Lost { server: String, error: String },
    /// Working again after a `Lost`.
    Recovered { server: String, tool_count: usize },
    /// Recovery ran out or cannot work. Nothing more happens on its own.
    Dead { server: String, error: String },
    /// A remote server answered 401: it wants a token and nobody has one that
    /// works. This is not a server that is down, it is the person's turn, so
    /// nothing retries until a login comes back.
    AuthRequired { server: String },
    /// The login worked and the server is connected again.
    Authenticated { server: String },
}

/// The times the manager works to.
#[derive(Debug, Clone)]
pub struct McpLimits {
    /// For the handshake. `npx` may be downloading the server on its first run.
    pub connect: Duration,
    /// For a health check after a failed call.
    pub ping: Duration,
    /// For one call, unless the server's config says otherwise.
    pub tool_call: Duration,
    /// How long an agent waits for a call before moving on without it.
    pub foreground: Duration,
    /// The wait before each recovery attempt. Its length is the attempt limit.
    pub recovery_delays: Vec<Duration>,
}

impl Default for McpLimits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(120),
            ping: Duration::from_secs(10),
            tool_call: Duration::from_secs(600),
            foreground: Duration::from_secs(30),
            recovery_delays: [1, 2, 4, 8, 16].map(Duration::from_secs).to_vec(),
        }
    }
}

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

struct ServerState {
    config: McpServerConfig,
    status: McpServerStatus,
    client: Option<Arc<McpClient>>,
    /// The last call this connector failed, as `tool: reason`. Kept next to the
    /// status because it is the same question a person asks the screen —
    /// "why does this one not work?" — and because a call can fail while the
    /// connection is perfectly well (decided 03-12).
    last_error: Option<String>,
    /// The connector's card, as the last handshake carried it. Kept here, and
    /// not only inside the client, because that is where the rest of the
    /// server's state is read from: a screen asking "what does this connector
    /// ask of me" asks the manager.
    card: Option<crate::card::ConnectorCard>,
    /// This connector answered 401 and nobody has signed in since. Kept apart
    /// from the credential store on purpose: a token can be on disk and be
    /// refused (revoked, or issued to another account), and then the screen
    /// has to offer the login anyway. A token that exists is not a token that
    /// works.
    login_required: bool,
}

struct Inner {
    /// Held only for quick reads and writes, never across an await, so a query
    /// always gets the truth instead of guessing because the lock was busy.
    servers: Mutex<HashMap<String, ServerState>>,
    /// Whether a connector that lives on the network may be called at all.
    ///
    /// A server with its outbound switch off is closed: nothing of it goes out
    /// (decided 03-12, question 11). The connectors never went through that
    /// switch. A TUI's own manager never turns this off — it is not a server,
    /// and the connectors of the person's machine are theirs.
    outbound_allowed: std::sync::atomic::AtomicBool,
    recoveries: Mutex<HashMap<String, JoinHandle<()>>>,
    events: broadcast::Sender<McpEvent>,
    limits: McpLimits,
    /// What each connector's person has said yes to, as this process knows it.
    /// Loaded from the file when the manager is built, written back only when
    /// a person says yes or takes it back — a sighting is not a consent.
    accepted: Mutex<Acceptance>,
    /// Where those yeses are kept. `None` is the person's own file; a test
    /// points it somewhere of its own.
    acceptance_path: Mutex<Option<std::path::PathBuf>>,
    /// Where the on/off switches are kept, same rule: `None` is the person's
    /// `connectors.json`, a test points it at a file of its own. Read on every
    /// look, so a yes given in the web lands on the next turn.
    connectors_path: Mutex<Option<std::path::PathBuf>>,
    /// Where each server's configuration came from: this machine's file, a
    /// project's, or the server's. The single Connectors list says it.
    origins: Mutex<HashMap<String, McpOrigin>>,
}

/// Whether this server reaches out over the network: it has a URL, or it says
/// `http`/`sse`. A `stdio` server runs on this machine and reaches nothing by
/// itself, which is the distinction the backend's closed mode turns on
/// (decided 03-12).
pub fn config_reaches_outside(config: &McpServerConfig) -> bool {
    config.url.as_deref().is_some_and(|url| !url.trim().is_empty())
        || matches!(config.server_type.as_str(), "http" | "sse")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn is_permanent(error: &anyhow::Error) -> bool {
    error.downcast_ref::<PermanentConnectError>().is_some()
}

impl Inner {
    fn set_status(&self, name: &str, status: McpServerStatus) {
        if let Some(server) = lock(&self.servers).get_mut(name) {
            server.status = status;
        }
    }

    /// The last call this connector failed, kept for the screens that show it
    /// next to the connector's state.
    fn remember_error(&self, name: &str, tool: &str, reason: &str) {
        if let Some(server) = lock(&self.servers).get_mut(name) {
            server.last_error = Some(format!("{tool}: {reason}"));
        }
    }

    fn emit(&self, event: McpEvent) {
        // Nobody listening is fine: the status holds the same truth.
        let _ = self.events.send(event);
    }

    fn config_of(&self, name: &str) -> Option<McpServerConfig> {
        lock(&self.servers)
            .get(name)
            .map(|server| expand_server_config(&server.config))
    }

    async fn open_connection(&self, config: &McpServerConfig) -> anyhow::Result<McpClient> {
        // A server that asked for OAuth is reached with the token stored for it.
        // It is put on the headers of this attempt only: `mcp.json` never holds
        // a token, and neither does the config the manager keeps.
        let mut config = config.clone();
        crate::oauth::attach_token(&mut config).await;
        let config = &config;
        let attempt = async {
            match config.server_type.as_str() {
                "stdio" => McpClient::connect_stdio(config).await,
                // `sse` is what an older Blazer wrote for a remote server. Its
                // url speaks the streamable transport too, so it is the same
                // connection under the name that config already carries.
                "http" | "sse" => McpClient::connect_http(config).await,
                other => Err(anyhow::Error::new(PermanentConnectError(format!(
                    "MCP transport '{other}' is not supported; a server is either stdio or http"
                )))),
            }
        };
        tokio::time::timeout(self.limits.connect, attempt)
            .await
            .unwrap_or_else(|_| {
                Err(anyhow::anyhow!(
                    "no answer to the handshake in {} s",
                    self.limits.connect.as_secs()
                ))
            })
    }

    /// Puts a fresh connection in place and starts watching it.
    /// What this server asks of the person, from its card and from what each
    /// tool claims about itself.
    fn demands_of(server: &ServerState) -> Option<ConnectorDemands> {
        let card = server.card.as_ref()?;
        let tools: Vec<ToolClaims<'_>> = server
            .client
            .as_ref()
            .map(|client| {
                client
                    .tools
                    .iter()
                    .map(|tool| {
                        let hints = tool.annotations.unwrap_or_default();
                        ToolClaims {
                            name: tool.name.as_str(),
                            read_only: hints.read_only_hint,
                            destructive: hints.destructive_hint,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(ConnectorDemands::of(Some(card), &tools))
    }

    fn acceptance_path(&self) -> Option<std::path::PathBuf> {
        lock(&self.acceptance_path)
            .clone()
            .or_else(Acceptance::home_path)
    }

    fn acceptance(&self) -> Acceptance {
        lock(&self.accepted).clone()
    }

    /// Writes the answer back where it was read from, creating the file the
    /// first time. A file that cannot be written is the caller's to report.
    fn write_acceptance(&self, acceptance: &Acceptance) -> Result<(), String> {
        let Some(path) = self.acceptance_path() else {
            return Err("there is no folder to keep the accepted connector cards in".to_string());
        };
        acceptance
            .save_to(&path)
            .map_err(|error| format!("could not save {}: {error}", path.display()))
    }

    /// The file the switches are in: the one a test pointed at, or the
    /// person's.
    fn connectors_path(&self) -> Option<std::path::PathBuf> {
        lock(&self.connectors_path)
            .clone()
            .or_else(blazer_common::connectors::ConnectorsConfig::home_path)
    }

    /// The switches as they are on disk right now. Read per call, not kept:
    /// the person switches a connector on in another window and the next turn
    /// has to see it without a restart.
    ///
    /// The read migrates a `connectors.json` from before the MCP switch existed
    /// (lote 49b): the servers configured at that moment were working until the
    /// upgrade, so they stay on instead of going silent, and the file says so
    /// once. A server added later is born off.
    fn switches(&self) -> blazer_common::connectors::ConnectorsConfig {
        let Some(path) = self.connectors_path() else {
            return Default::default();
        };
        blazer_common::connectors::ConnectorsConfig::load_migrating_mcp_switches(
            &path,
            &lock(&self.servers).keys().cloned().collect::<Vec<String>>(),
        )
    }

    /// Whether the person has this connector switched on. Never ask it while
    /// holding `servers`: it reads the names through that same lock.
    fn switch_is_on(&self, name: &str) -> bool {
        self.switches().is_mcp_enabled(name)
    }

    fn install(self: &Arc<Self>, name: &str, client: McpClient) -> usize {
        let tool_count = client.tools.len();
        let card = client.card.clone();
        let client = Arc::new(client);
        // Whether the person has this connector on, read before the servers
        // lock below: the switches are a file read through the list of names,
        // and that list takes the same lock.
        let switched_on = self.switch_is_on(name);
        let mut answered = false;
        {
            let mut servers = lock(&self.servers);
            let Some(server) = servers.get_mut(name) else {
                return 0;
            };
            server.client = Some(Arc::clone(&client));
            server.status = McpServerStatus::Connected { tool_count };
            server.card = card;
            // A connection that carries a token the server accepted is the end
            // of a login, whoever started it: the connector is not waiting for
            // a person any more.
            server.login_required = false;
            let demands = Self::demands_of(server);
            let mut accepted = lock(&self.accepted);
            if let Some(demands) = demands {
                if accepted.accepted(name).is_none() {
                    // A connector seen for the first time is not an update:
                    // there is nothing to compare it with, so what it asks now
                    // is its starting point. Nothing is written for a connector
                    // nobody switched on: a sighting is not a consent. One that
                    // is on was said yes to, and that yes is written down —
                    // without it, a version that asks for more would be its own
                    // starting point on every start and would never be parked
                    // (decision of 11-12, question 24.3).
                    accepted.accept(name, demands);
                    answered = switched_on;
                }
            }
        };
        if answered {
            let acceptance = self.acceptance();
            if let Err(error) = self.write_acceptance(&acceptance) {
                warn!(server = %name, %error, "could not write the connector's yes");
            }
        }
        self.watch_for_death(name, &client);
        tool_count
    }

    /// Notices a dead process on its own, not at the next call: the user hears
    /// about it while nobody happens to be using that server.
    fn watch_for_death(self: &Arc<Self>, name: &str, client: &Arc<McpClient>) {
        let Some(mut closed) = client.transport().closed_signal() else {
            return;
        };
        let inner: Weak<Self> = Arc::downgrade(self);
        let watched = Arc::downgrade(client);
        let name = name.to_string();
        tokio::spawn(async move {
            let _ = closed.wait_for(|is_closed| *is_closed).await;
            if let (Some(inner), Some(client)) = (inner.upgrade(), watched.upgrade()) {
                inner.connection_lost(&name, &client, "the server process ended".to_string());
            }
        });
    }

    /// `client` has stopped working. Does nothing if it was already replaced
    /// or disconnected, so one death is announced once.
    fn connection_lost(self: &Arc<Self>, name: &str, client: &Arc<McpClient>, why: String) {
        let transport = client.transport();
        let error = match transport.stderr_tail() {
            Some(tail) => format!("{why}\nServer output:\n{tail}"),
            None => why,
        };
        {
            let mut servers = lock(&self.servers);
            let Some(server) = servers.get_mut(name) else {
                return;
            };
            let current = server
                .client
                .as_ref()
                .is_some_and(|live| Arc::ptr_eq(live, client));
            if !current {
                return;
            }
            server.client = None;
            server.card = None;
            server.status = McpServerStatus::Disconnected {
                last_error: Some(error.clone()),
            };
        }
        warn!(server = %name, error = %error, "MCP server lost");
        // Fails whatever is still waiting on it, now rather than at its limit.
        tokio::spawn(async move {
            let _ = transport.close().await;
        });
        self.emit(McpEvent::Lost {
            server: name.to_string(),
            error: error.clone(),
        });
        self.start_recovery(name, error);
    }

    fn start_recovery(self: &Arc<Self>, name: &str, error: String) {
        let mut recoveries = lock(&self.recoveries);
        if recoveries
            .get(name)
            .is_some_and(|recovery| !recovery.is_finished())
        {
            return;
        }
        let inner = Arc::clone(self);
        let task_name = name.to_string();
        let recovery = tokio::spawn(async move { inner.recover(task_name, error).await });
        recoveries.insert(name.to_string(), recovery);
    }

    fn cancel_recovery(&self, name: &str) {
        if let Some(recovery) = lock(&self.recoveries).remove(name) {
            recovery.abort();
        }
    }

    async fn recover(self: Arc<Self>, name: String, mut error: String) {
        for delay in self.limits.recovery_delays.clone() {
            self.set_status(
                &name,
                McpServerStatus::Failed {
                    error: error.clone(),
                    retry_at: Instant::now() + delay,
                },
            );
            tokio::time::sleep(delay).await;

            let Some(config) = self.config_of(&name) else {
                return;
            };
            self.set_status(&name, McpServerStatus::Connecting);
            match self.open_connection(&config).await {
                Ok(client) => {
                    let tool_count = self.install(&name, client);
                    info!(server = %name, tools = tool_count, "MCP server recovered");
                    self.emit(McpEvent::Recovered {
                        server: name,
                        tool_count,
                    });
                    return;
                }
                Err(attempt_error) => {
                    error = attempt_error.to_string();
                    warn!(server = %name, error = %error, "MCP recovery attempt failed");
                    if is_permanent(&attempt_error) {
                        break;
                    }
                    // The token was good enough once and is not now: retrying
                    // it gets the same 401 five times and then a "down" that
                    // hides the real answer. The person signs in instead.
                    if crate::oauth::is_token_challenge(&error) {
                        self.needs_a_login(&name, error);
                        return;
                    }
                }
            }
        }
        self.give_up(&name, error);
    }

    fn give_up(&self, name: &str, error: String) {
        error!(server = %name, error = %error, "MCP server is down");
        self.set_status(
            name,
            McpServerStatus::Dead {
                error: error.clone(),
            },
        );
        self.emit(McpEvent::Dead {
            server: name.to_string(),
            error,
        });
    }

    /// A 401 is not a server that is down: it is a server waiting for the
    /// person to sign in. Nothing retries it — asking again gets the same
    /// answer — and the surface is told once, by the event that carries the
    /// name the login will need.
    fn needs_a_login(&self, name: &str, error: String) {
        info!(server = %name, "MCP server wants a sign-in");
        if let Some(server) = lock(&self.servers).get_mut(name) {
            server.login_required = true;
        }
        self.set_status(name, McpServerStatus::Dead { error });
        self.emit(McpEvent::AuthRequired {
            server: name.to_string(),
        });
    }

    /// A first connection under supervision: on failure it recovers or gives
    /// up by itself, and whoever started it is not kept waiting for that.
    async fn connect_supervised(self: Arc<Self>, name: String) {
        let Some(config) = self.config_of(&name) else {
            return;
        };
        self.set_status(&name, McpServerStatus::Connecting);
        match self.open_connection(&config).await {
            Ok(client) => {
                let tools = self.install(&name, client);
                info!(server = %name, tools, "MCP server connected");
            }
            Err(failure) => {
                let error = failure.to_string();
                if is_permanent(&failure) {
                    self.give_up(&name, error);
                } else if crate::oauth::is_token_challenge(&error) {
                    self.needs_a_login(&name, error);
                } else {
                    self.emit(McpEvent::Lost {
                        server: name.clone(),
                        error: error.clone(),
                    });
                    self.start_recovery(&name, error);
                }
            }
        }
    }

    /// A call failed without the process visibly dying. The usual reason is
    /// that one call: only a server that no longer answers at all is replaced.
    fn check_health(self: &Arc<Self>, name: &str, client: Arc<McpClient>, why: String) {
        let inner = Arc::clone(self);
        let name = name.to_string();
        tokio::spawn(async move {
            if !client.answers_ping(inner.limits.ping).await {
                inner.connection_lost(&name, &client, why);
            }
        });
    }
}

// ---------------------------------------------------------------------------
// McpConnectionManager
// ---------------------------------------------------------------------------

/// Manages lifecycle (connect / disconnect / recover) for a set of MCP servers.
pub struct McpConnectionManager {
    inner: Arc<Inner>,
}

impl Drop for McpConnectionManager {
    fn drop(&mut self) {
        for (_, recovery) in lock(&self.inner.recoveries).drain() {
            recovery.abort();
        }
    }
}

impl McpConnectionManager {
    /// Create a manager from a map of configs.  Does not connect yet.
    pub fn new(configs: HashMap<String, McpServerConfig>) -> Self {
        Self::with_limits(configs, McpLimits::default())
    }

    pub fn with_limits(configs: HashMap<String, McpServerConfig>, limits: McpLimits) -> Self {
        Self::with_limits_and_origins(configs, HashMap::new(), limits)
    }

    /// The same, saying where each server's configuration was read from. A
    /// name with no origin is this machine's: the plain `mcp.json` case.
    pub fn with_limits_and_origins(
        configs: HashMap<String, McpServerConfig>,
        origins: HashMap<String, McpOrigin>,
        limits: McpLimits,
    ) -> Self {
        let servers = configs
            .into_iter()
            .map(|(name, config)| (name, Self::fresh_state(config)))
            .collect();
        let (events, _) = broadcast::channel(64);
        Self {
            inner: Arc::new(Inner {
                servers: Mutex::new(servers),
                recoveries: Mutex::new(HashMap::new()),
                events,
                limits,
                accepted: Mutex::new(
                    Acceptance::home_path()
                        .map(|path| Acceptance::load_from(&path))
                        .unwrap_or_default(),
                ),
                acceptance_path: Mutex::new(None),
                connectors_path: Mutex::new(None),
                origins: Mutex::new(origins),
                outbound_allowed: std::sync::atomic::AtomicBool::new(true),
            }),
        }
    }

    fn fresh_state(config: McpServerConfig) -> ServerState {
        ServerState {
            config,
            status: McpServerStatus::Disconnected { last_error: None },
            client: None,
            last_error: None,
            card: None,
            login_required: false,
        }
    }

    /// Changes of state worth telling the user. Subscribe before connecting to
    /// hear about the first connection too.
    pub fn subscribe(&self) -> broadcast::Receiver<McpEvent> {
        self.inner.events.subscribe()
    }

    /// Connect every configured server, all at once, under supervision.
    /// Returns when each has had its first attempt: failures are not an error
    /// here, they recover or give up on their own and announce it.
    pub async fn connect_all(&self) -> anyhow::Result<()> {
        let attempts = self
            .server_names()
            .into_iter()
            .map(|name| Arc::clone(&self.inner).connect_supervised(name));
        futures::future::join_all(attempts).await;
        Ok(())
    }

    /// Adopts a new set of configs without touching the servers that did not
    /// change. The manager stays the same one, so agents already holding it
    /// see the result. Waits briefly for the first attempts: a caller showing
    /// the outcome gets it when it is quick, and the rest arrive as events.
    pub async fn reconfigure(&self, configs: HashMap<String, McpServerConfig>) {
        let current = self.server_names();
        for name in current.iter().filter(|name| !configs.contains_key(*name)) {
            self.close(name).await;
            lock(&self.inner.servers).remove(name);
        }

        let mut attempts = Vec::new();
        for (name, config) in configs {
            let unchanged = lock(&self.inner.servers)
                .get(&name)
                .is_some_and(|server| server.config == config);
            if unchanged {
                continue;
            }
            self.close(&name).await;
            lock(&self.inner.servers).insert(name.clone(), Self::fresh_state(config));
            attempts.push(tokio::spawn(
                Arc::clone(&self.inner).connect_supervised(name),
            ));
        }
        let _ =
            tokio::time::timeout(Duration::from_secs(5), futures::future::join_all(attempts)).await;
    }

    /// Connect to a single server by name, once. For someone waiting on the
    /// result: a failure is reported to them and nothing retries.
    pub async fn connect(&self, name: &str) -> anyhow::Result<()> {
        let config = self
            .inner
            .config_of(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown MCP server: {}", name))?;
        self.inner.cancel_recovery(name);
        self.inner.set_status(name, McpServerStatus::Connecting);

        debug!(
            server = %name,
            transport = %config.server_type,
            command = ?config.command,
            // The URL names the server; the key inside it is not for the log.
            url = ?config.url.as_deref().map(crate::types::mask_url),
            "Connecting to MCP server"
        );

        match self.inner.open_connection(&config).await {
            Ok(client) => {
                let tools = self.inner.install(name, client);
                info!(server = %name, tools, "MCP server connected");
                Ok(())
            }
            Err(e) => {
                let msg = e.to_string();
                // A 401 here is the person's turn too, not a broken server:
                // the same event the supervised path raises, so the screen
                // offers the browser however the connection was tried.
                if crate::oauth::is_token_challenge(&msg) {
                    self.inner.needs_a_login(name, msg.clone());
                } else {
                    self.inner.set_status(
                        name,
                        McpServerStatus::Disconnected {
                            last_error: Some(msg.clone()),
                        },
                    );
                }
                Err(anyhow::anyhow!(
                    "MCP server '{}' connection failed: {}",
                    name,
                    msg
                ))
            }
        }
    }

    /// The switch, written where the Connectors screen writes it: the same
    /// `connectors.json` the manager reads on every turn, so what this says is
    /// what the next start sees.
    fn write_switch(&self, name: &str, on: bool) -> Result<(), String> {
        let Some(path) = self.connectors_path() else {
            return Err("there is no folder to keep connectors.json in".to_string());
        };
        // The migration comes first, as in every other read and write of this
        // file: flipping one switch must not bury the connectors that were
        // working before the MCP switch existed.
        let mut config = blazer_common::connectors::ConnectorsConfig::load_migrating_mcp_switches(
            &path,
            &self.server_names(),
        );
        config.set_mcp_enabled(name, on);
        config
            .save_to(&path)
            .map_err(|error| format!("could not save {}: {error}", path.display()))
    }

    /// `/mcp disconnect`: the switch off, as the Connectors screen turns it
    /// off, and the connection closed. Not a pause that ends at the next
    /// start — `/mcp restart` is the way back (decision of 11-12, question
    /// 24.1).
    ///
    /// A file that cannot be written is reported to the caller, and the
    /// connection is closed anyway: the person asked for that now.
    pub async fn disconnect(&self, name: &str) -> Result<(), String> {
        let written = self.write_switch(name, false);
        self.close(name).await;
        written
    }

    /// Close the connection, ending its process and any recovery in progress.
    /// The switch is not touched: this is what a config change, a token renewal
    /// or a restart needs, and none of them is a person saying no.
    async fn close(&self, name: &str) {
        self.inner.cancel_recovery(name);
        let client = lock(&self.inner.servers).get_mut(name).and_then(|server| {
            server.status = McpServerStatus::Disconnected { last_error: None };
            server.client.take()
        });
        if let Some(client) = client {
            // Calls in flight still hold this client, which would keep the
            // process alive until each one timed out.
            let _ = client.transport().close().await;
        }
        debug!(server = %name, "MCP server disconnected");
    }

    /// Disconnect then reconnect a server. Also the way back from `Dead`, and
    /// the way back on from `/mcp disconnect`: the switch is written on, so the
    /// next start keeps it (decision of 11-12, question 24.1). A file that
    /// cannot be written is said in the log, not in the caller's face: the
    /// restart they asked for happens anyway.
    pub async fn restart(&self, name: &str) -> anyhow::Result<()> {
        info!(server = %name, "Restarting MCP server");
        if let Err(error) = self.write_switch(name, true) {
            warn!(server = %name, %error, "could not write the switch on restart");
        }
        self.close(name).await;
        self.connect(name).await
    }

    // -----------------------------------------------------------------------
    // OAuth
    // -----------------------------------------------------------------------
    //
    // The flow itself lives in `crate::oauth`; the manager is what knows which
    // servers exist, and the only thing a surface has to hold on to. It is also
    // the piece that puts the token on a connection (`open_connection`).

    /// What OAuth makes of this server: not needed, a token still good, or a
    /// login waiting to be started.
    ///
    /// A connector that answered 401 is waiting for a login even when a token
    /// is on disk: the store says what was kept, not what the server accepts.
    pub fn oauth_state(&self, name: &str) -> crate::oauth::McpAuthState {
        let waiting = lock(&self.inner.servers)
            .get(name)
            .is_some_and(|server| server.login_required);
        if waiting {
            return crate::oauth::McpAuthState::Required;
        }
        match self.inner.config_of(name) {
            Some(config) => crate::oauth::auth_state(&config),
            None => crate::oauth::McpAuthState::NotRequired,
        }
    }

    /// The connectors that answered 401 and are waiting for a person, with the
    /// reason they gave. For telling someone who connects after the event went
    /// by — and they are not "down": nothing retries them.
    pub fn sign_in_servers(&self) -> Vec<String> {
        let mut names: Vec<String> = lock(&self.inner.servers)
            .iter()
            .filter(|(_, server)| server.login_required)
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    /// Starts a login for a remote server. `redirect_uri` is where the person's
    /// browser comes back to: a loopback address for the TUI, a route of the web
    /// for the server.
    pub async fn start_login(
        &self,
        name: &str,
        redirect_uri: &str,
    ) -> anyhow::Result<crate::oauth::LoginStart> {
        let config = self
            .inner
            .config_of(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown MCP server: {}", name))?;
        if !matches!(config.server_type.as_str(), "http" | "sse") {
            return Err(anyhow::anyhow!(
                "MCP server '{}' is local: it starts on this machine and does not log in",
                name
            ));
        }
        let url = config.url.as_deref().ok_or_else(|| {
            anyhow::anyhow!("MCP server '{}' has no url to log in to", name)
        })?;
        crate::oauth::begin_login(name, url, redirect_uri, config.oauth.as_ref()).await
    }

    /// Answers a login that was started: exchanges the code, keeps the token and
    /// reconnects the server that needed it. Returns the server's name.
    pub async fn finish_login(&self, code: &str, state: &str) -> anyhow::Result<String> {
        let token = crate::oauth::finish_login(state, code).await?;
        let name = token.server_name.clone();
        info!(server = %name, "MCP server authenticated");
        // A server that was refused before is worth one more try now that the
        // token is on disk. A failure lands in its status, not in this answer:
        // the login itself did work.
        if self.server_status(&name).is_some() {
            match self.connect(&name).await {
                // The surface is waiting on this one: the notice above its
                // input goes away when the connector is back, and nothing has
                // to be pressed for that.
                Ok(()) => {
                    self.inner.emit(McpEvent::Authenticated {
                        server: name.clone(),
                    });
                }
                Err(error) => {
                    warn!(
                        server = %name,
                        error = %error,
                        "the login worked and the connection did not"
                    );
                }
            }
        }
        Ok(name)
    }

    /// Forgets the token of a server. The way back is a new login.
    pub fn forget_login(&self, name: &str) -> anyhow::Result<()> {
        crate::oauth::remove_mcp_token(name)
    }

    /// Renews a token a server has just refused and leaves a connection with
    /// the new one in place. `None` means there is nothing to renew with — no
    /// refresh token, no client on record, or a server that revoked the login —
    /// and the person has to sign in again.
    async fn renew_after_rejection(&self, name: &str) -> Option<Arc<McpClient>> {
        match crate::oauth::refresh_mcp_token(name).await {
            Ok(token) => debug!(
                server = %name,
                expires_at = ?token.expires_at,
                "MCP token renewed after a 401"
            ),
            Err(error) => {
                warn!(
                    server = %name,
                    error = %error,
                    "the MCP token could not be renewed after a 401"
                );
                return None;
            }
        }
        let config = self.inner.config_of(name)?;
        self.close(name).await;
        self.inner.set_status(name, McpServerStatus::Connecting);
        match self.inner.open_connection(&config).await {
            Ok(client) => {
                self.inner.install(name, client);
                // The new connection carries the new token: this is the one the
                // call is tried on.
                self.client(name)
            }
            Err(error) => {
                warn!(
                    server = %name,
                    error = %error,
                    "the renewed MCP token did not open the connection"
                );
                self.inner.set_status(
                    name,
                    McpServerStatus::Disconnected {
                        last_error: Some(error.to_string()),
                    },
                );
                None
            }
        }
    }

    // -----------------------------------------------------------------------
    // Queries
    // -----------------------------------------------------------------------

    /// Returns `true` when the named server has an active client.
    pub fn is_connected(&self, name: &str) -> bool {
        self.client(name).is_some()
    }

    /// Return status for every server.
    pub fn all_statuses(&self) -> HashMap<String, McpServerStatus> {
        lock(&self.inner.servers)
            .iter()
            .map(|(name, server)| (name.clone(), server.status.clone()))
            .collect()
    }

    /// Return status for a single server.
    pub fn server_status(&self, name: &str) -> Option<McpServerStatus> {
        lock(&self.inner.servers)
            .get(name)
            .map(|server| server.status.clone())
    }

    /// Servers that gave up, with why. For telling someone who connects after
    /// the event went by.
    ///
    /// A connector waiting for a sign-in is not one of these: it did not give
    /// up, it is the person's turn, and `sign_in_servers` is where it is said.
    pub fn down_servers(&self) -> Vec<(String, String)> {
        lock(&self.inner.servers)
            .iter()
            .filter(|(_, server)| !server.login_required)
            .filter_map(|(name, server)| match &server.status {
                McpServerStatus::Dead { error } => Some((name.clone(), error.clone())),
                _ => None,
            })
            .collect()
    }

    /// Return names of all configured servers (connected or not).
    pub fn server_names(&self) -> Vec<String> {
        lock(&self.inner.servers).keys().cloned().collect()
    }

    /// Return the `McpClient` for a connected server, or `None` if disconnected.
    /// Point the record of accepted connectors somewhere of its own. A test
    /// does; a person's Blazer leaves it and it lands in `~/.blazer`.
    pub fn set_acceptance_path(&self, path: Option<std::path::PathBuf>) {
        let loaded = path
            .as_deref()
            .map(Acceptance::load_from)
            .unwrap_or_default();
        *lock(&self.inner.accepted) = loaded;
        *lock(&self.inner.acceptance_path) = path;
    }

    /// Where this manager reads the MCP switches from. `None` is the person's
    /// `~/.blazer/connectors.json`; a test points it at a file of its own.
    pub fn set_connectors_path(&self, path: Option<std::path::PathBuf>) {
        *lock(&self.inner.connectors_path) = path;
    }

    /// The file the switches are in: the one a test pointed at, or the
    /// person's.
    fn connectors_path(&self) -> Option<std::path::PathBuf> {
        self.inner.connectors_path()
    }

    /// The switches as they are on disk right now. Read per call, not kept:
    /// the person switches a connector on in another window and the next turn
    /// has to see it without a restart.
    ///
    /// The read migrates a `connectors.json` from before the MCP switch existed
    /// (lote 49b): the servers configured at that moment were working until the
    /// upgrade, so they stay on instead of going silent, and the file says so
    /// once. A server added later is born off.
    fn switches(&self) -> blazer_common::connectors::ConnectorsConfig {
        self.inner.switches()
    }

    /// Whether the person has switched this connector on. A name the file does
    /// not carry is off.
    pub fn is_switched_on(&self, name: &str) -> bool {
        self.inner.switch_is_on(name)
    }

    /// Replaces where the servers are said to come from. A reload of the
    /// cascade can bring a project's server in, and the single list has to say
    /// so.
    pub fn set_origins(&self, origins: HashMap<String, McpOrigin>) {
        *lock(&self.inner.origins) = origins;
    }

    /// Where this server's configuration came from; this machine's when
    /// nobody said otherwise.
    pub fn origin_of(&self, name: &str) -> McpOrigin {
        lock(&self.inner.origins)
            .get(name)
            .copied()
            .unwrap_or_default()
    }

    /// The tool names a connected server offers, sorted. Empty while it is
    /// not connected: a screen that lists a down connector says so.
    pub fn tool_names_of(&self, name: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .client(name)
            .map(|client| client.tools.iter().map(|tool| tool.name.clone()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }

    /// What this connector asks of the person right now, from its card and
    /// from what each of its tools claims. `None` for a server with no card.
    pub fn demands_of(&self, name: &str) -> Option<ConnectorDemands> {
        let servers = lock(&self.inner.servers);
        Inner::demands_of(servers.get(name)?)
    }

    /// What the person has already said yes to for this connector.
    pub fn accepted_demands_of(&self, name: &str) -> Option<ConnectorDemands> {
        self.inner.acceptance().accepted(name).cloned()
    }

    /// What this connector asks now that its person did not say yes to. Empty
    /// means nothing to ask: the same card as before, or one that asks less.
    pub fn increases_of(&self, name: &str) -> Vec<Demand> {
        let Some(now) = self.demands_of(name) else {
            return Vec::new();
        };
        match self.accepted_demands_of(name) {
            Some(accepted) => now.increases_over(&accepted),
            // Nothing recorded and a card in hand: there is nothing to compare
            // it with, and the first sighting was written when it connected.
            None => Vec::new(),
        }
    }

    /// True when this connector asks for more than the person accepted: it is
    /// off, and it says why, until they say yes again. §3.4 of the design.
    pub fn is_parked(&self, name: &str) -> bool {
        !self.increases_of(name).is_empty()
    }

    /// Say yes to what this connector asks now, and record it. The next turn
    /// sees it on: nothing has to be reconnected.
    pub fn accept(&self, name: &str) -> Result<ConnectorDemands, String> {
        let demands = self.demands_of(name).ok_or_else(|| {
            format!("MCP server '{name}' carries no card, so there is nothing to say yes to")
        })?;
        self.inner.accepted.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
            .accept(name, demands.clone());
        self.inner.write_acceptance(&self.inner.acceptance())?;
        Ok(demands)
    }

    /// Take the yes back: the connector is off from the next turn on.
    pub fn withdraw(&self, name: &str) -> Result<(), String> {
        lock(&self.inner.accepted).withdraw(name);
        self.inner.write_acceptance(&self.inner.acceptance())
    }

    /// The card the last handshake of `name` carried, read and validated;
    /// `None` when that server never connected, carries no card, or carries one
    /// that could not be read at all.
    pub fn card_of(&self, name: &str) -> Option<crate::card::ConnectorCard> {
        lock(&self.inner.servers)
            .get(name)
            .and_then(|s| s.card.clone())
    }

    /// Every card the manager knows about, by server name, for a screen that
    /// lists what the connectors ask of the person.
    pub fn cards(&self) -> HashMap<String, crate::card::ConnectorCard> {
        lock(&self.inner.servers)
            .iter()
            .filter_map(|(name, state)| state.card.clone().map(|card| (name.clone(), card)))
            .collect()
    }

    pub fn client(&self, name: &str) -> Option<Arc<McpClient>> {
        lock(&self.inner.servers)
            .get(name)
            .and_then(|server| server.client.clone())
    }

    /// A failed call, as the model reads it and as the screens keep it.
    ///
    /// Two things happen here and nowhere else: the reason is wrapped in the
    /// error block — the twin of `<untrusted_mcp_content>`, so the model can
    /// tell "the connector failed" from "Blazer refused" and tell the person
    /// why — and the connector's last error is remembered, which is what
    /// `/extras` and the web's Connectors screen show beside its state.
    fn failed(&self, server: &str, tool: &str, reason: String) -> anyhow::Error {
        self.inner.remember_error(server, tool, &reason);
        anyhow::anyhow!(crate::wrap_untrusted_mcp_error(server, tool, &reason))
    }

    /// The last call this connector failed, as `tool: reason`, or `None` when
    /// it has not failed since this process started.
    pub fn last_error(&self, name: &str) -> Option<String> {
        lock(&self.inner.servers)
            .get(name)
            .and_then(|server| server.last_error.clone())
    }

    /// Whether this manager may call connectors that live on the network.
    ///
    /// A backend with `allow_outbound_api = false` is closed and sets this to
    /// `false` on its own managers; everything else leaves it alone. It is not
    /// a per-connector setting: it is the backend's, applied here because this
    /// is the one door every surface calls a connector through — the web chat,
    /// a coder job and a TUI in server mode (lote 46).
    pub fn set_outbound_allowed(&self, allowed: bool) {
        self.inner
            .outbound_allowed
            .store(allowed, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the named connector reaches out over the network, or `None`
    /// when this manager has no server by that name.
    pub fn reaches_outside(&self, name: &str) -> Option<bool> {
        lock(&self.inner.servers)
            .get(name)
            .map(|server| config_reaches_outside(&server.config))
    }

    fn not_available(&self, name: &str) -> anyhow::Error {
        match self.server_status(name) {
            None => {
                let mut known = self.server_names();
                known.sort();
                anyhow::anyhow!(
                    "Unknown MCP server '{name}'. Configured: {}",
                    known.join(", ")
                )
            }
            Some(McpServerStatus::Dead { error }) => anyhow::anyhow!(
                "MCP server '{name}' is down and no longer retrying ({error}). Tell the user they can restart it with /mcp."
            ),
            Some(McpServerStatus::Disconnected { last_error: None }) => {
                anyhow::anyhow!("MCP server '{name}' is disconnected.")
            }
            Some(_) => anyhow::anyhow!(
                "MCP server '{name}' is not ready yet (connecting or recovering). Try again shortly."
            ),
        }
    }
}

#[async_trait]
impl McpToolExecutor for McpConnectionManager {
    async fn call_mcp_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> anyhow::Result<String> {
        // A closed backend does not reach a connector that lives on the
        // network; one that runs on this machine is inside the fence already
        // (decided 03-12, question 11).
        if self.reaches_outside(server_name) == Some(true)
            && !self
                .inner
                .outbound_allowed
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            // Marked like every other failure of a call (lote 52, task 5):
            // one shape for what the model has to tell the person.
            return Err(self.failed(
                server_name,
                tool_name,
                "Connector is reached over the network and this backend is closed (backend.allow_outbound_api is false): nothing of it goes out. A connector that runs on this machine (stdio) still works.".to_string(),
            ));
        }
        let Some(client) = self.client(server_name) else {
            return Err(self.failed(server_name, tool_name, self.not_available(server_name).to_string()));
        };
        // Off is off: a connector nobody switched on is not called, and the
        // answer says where the switch is instead of pretending it is broken.
        if !self.is_switched_on(server_name) {
            return Err(anyhow::anyhow!(
                blazer_common::connectors::disabled_mcp_refusal(server_name)
            ));
        }
        // A version that asks for more than the person accepted is off until
        // they say yes again: its tools are not offered and its calls stop
        // here, with the reason spelled out instead of a mystery.
        let increases = self.increases_of(server_name);
        if !increases.is_empty() {
            let asking: Vec<String> = increases.iter().map(Demand::describe_en).collect();
            return Err(self.failed(
                server_name,
                tool_name,
                format!(
                    "MCP server '{server_name}' now asks for more than you accepted: {}. Say yes again with `/extras {server_name} on`, or in the web's Connectors screen, and this call works.",
                    asking.join("; ")
                ),
            ));
        }
        let limit = lock(&self.inner.servers)
            .get(server_name)
            .and_then(|server| server.config.tool_timeout_secs)
            .map(Duration::from_secs)
            .unwrap_or(self.inner.limits.tool_call);

        let mut client = client;
        let mut outcome =
            tokio::time::timeout(limit, client.call_tool(tool_name, Some(arguments.clone()))).await;
        // A token the server refuses in the middle of a session — revoked, or
        // dead before its written expiry — is renewed once and the call tried
        // again on a fresh connection. Only a 401 goes this way: anything else
        // is the call's own failure.
        let refused = match &outcome {
            Ok(Err(error)) => Some(error.to_string()),
            _ => None,
        };
        if let Some(why) = refused.filter(|why| crate::oauth::is_token_challenge(why)) {
            match self.renew_after_rejection(server_name).await {
                Some(fresh) => {
                    debug!(
                        server = %server_name,
                        "the MCP token was renewed after a 401; the call is tried once more"
                    );
                    client = fresh;
                    outcome =
                        tokio::time::timeout(limit, client.call_tool(tool_name, Some(arguments)))
                            .await;
                }
                None => {
                    // Nothing left to renew with: the person has to sign in,
                    // and saying it is the whole point of this branch.
                    self.inner.needs_a_login(server_name, why);
                }
            }
        }
        match outcome {
            Err(_) => {
                let why = format!("'{tool_name}' got no answer in {} s", limit.as_secs());
                self.inner.check_health(server_name, client, why.clone());
                Err(self.failed(
                    server_name,
                    tool_name,
                    format!(
                        "MCP server '{server_name}': {why}. A longer limit goes in toolTimeoutSecs in mcp.json."
                    ),
                ))
            }
            Ok(Err(e)) => {
                // The server may have refused this call and be perfectly fine.
                let why = e.to_string();
                // A 401 that got this far means there was nothing to renew
                // with, or the renewed token was refused too. Only a person
                // can change that, and the line above the input is where it
                // gets said.
                if crate::oauth::is_token_challenge(&why) {
                    self.inner.needs_a_login(server_name, why.clone());
                }
                self.inner.check_health(server_name, client, why.clone());
                Err(self.failed(server_name, tool_name, why))
            }
            Ok(Ok(res)) if res.is_error => {
                // Keep what the tool said: a CAD validate → repair loop
                // needs the error text, not just that it failed.
                let detail = mcp_result_to_string(&res);
                let why = if detail.trim().is_empty() {
                    "Tool returned an error.".to_string()
                } else {
                    format!("Tool returned an error: {detail}")
                };
                Err(self.failed(server_name, tool_name, why))
            }
            Ok(Ok(res)) => {
                let text = mcp_result_to_string(&res);
                // What a server returns is data from outside unless its card
                // says which tools are its own answer: a planted instruction
                // must never read as Blazer's own words.
                let untrusted = match &client.untrusted_output {
                    None => true,
                    Some(tools) => tools.iter().any(|tool| tool == tool_name),
                };
                Ok(if untrusted {
                    wrap_untrusted_mcp_output(server_name, tool_name, &text)
                } else {
                    text
                })
            }
        }
    }

    fn live_mcp_tools(&self) -> Option<Vec<McpToolEntry>> {
        let acceptance = self.inner.acceptance();
        let switches = self.switches();
        let servers = lock(&self.inner.servers);
        let mut entries = Vec::new();
        for (server_name, server) in servers.iter() {
            // What is off is not offered: `tool_search` reads this list, and a
            // tool the person has not switched on must not appear in it.
            if !switches.is_mcp_enabled(server_name) {
                continue;
            }
            let Some(client) = &server.client else {
                continue;
            };
            if let Some(now) = Inner::demands_of(server) {
                if let Some(accepted) = acceptance.accepted(server_name) {
                    if !now.increases_over(accepted).is_empty() {
                        continue;
                    }
                }
            }
            for tool in &client.tools {
                let what = tool.description.as_deref().unwrap_or(&tool.name);
                let hints = tool.annotations.unwrap_or_default();
                entries.push(McpToolEntry {
                    server_name: server_name.clone(),
                    tool_name: tool.name.clone(),
                    description: what.to_string(),
                    // Whole, as the server declared it: `tool_search` decides
                    // what to cut, and only in its one-line listing.
                    input_schema: tool.input_schema.clone(),
                    annotations: McpToolAnnotations {
                        read_only: hints.read_only_hint,
                        destructive: hints.destructive_hint,
                        always_ask: client.always_ask.iter().any(|name| *name == tool.name),
                        hints_accepted: server.config.trust_read_only_hints,
                    },
                });
            }
        }
        entries.sort_by(|a, b| (&a.server_name, &a.tool_name).cmp(&(&b.server_name, &b.tool_name)));
        Some(entries)
    }

    fn live_mcp_instructions(&self) -> Option<Vec<(String, String)>> {
        let acceptance = self.inner.acceptance();
        let switches = self.switches();
        let servers = lock(&self.inner.servers);
        let mut found: Vec<(String, String)> = servers
            .iter()
            // A switched-off connector's guide is not in the prompt either.
            .filter(|(name, _)| switches.is_mcp_enabled(name))
            .filter(|(name, server)| match Inner::demands_of(server) {
                // A connector waiting for a yes is not in the prompt either.
                Some(now) => acceptance
                    .accepted(name)
                    .is_none_or(|accepted| now.increases_over(accepted).is_empty()),
                None => true,
            })
            .filter_map(|(name, server)| {
                let text = server.client.as_ref()?.instructions.as_deref()?.trim();
                (!text.is_empty()).then(|| (name.clone(), text.to_string()))
            })
            .collect();
        found.sort();
        (!found.is_empty()).then_some(found)
    }

    fn foreground_limit(&self) -> Option<Duration> {
        Some(self.inner.limits.foreground)
    }

    fn knows_mcp_server(&self, name: &str) -> bool {
        // Configured, not connected: a server this manager owns stays its own
        // while it is down, so the answer is "it is down", not "never heard of
        // it" — which is what the other side of a composite would say.
        lock(&self.inner.servers).contains_key(name)
    }

    fn mcp_servers(&self) -> Option<Vec<McpServerSnapshot>> {
        let switches = self.switches();
        let servers = lock(&self.inner.servers);
        let mut found: Vec<McpServerSnapshot> = servers
            .iter()
            // The notice tells the model what it has; what is off, it has not.
            .filter(|(name, _)| switches.is_mcp_enabled(name))
            .map(|(name, server)| McpServerSnapshot {
                name: name.clone(),
                last_error: server.last_error.clone(),
                state: match &server.status {
                    McpServerStatus::Connected { tool_count } => McpServerState::Up {
                        tools: *tool_count,
                    },
                    McpServerStatus::Connecting | McpServerStatus::Failed { .. } => {
                        McpServerState::Waiting
                    }
                    McpServerStatus::Disconnected { .. } | McpServerStatus::Dead { .. } => {
                        McpServerState::Down
                    }
                },
                instructions: server
                    .client
                    .as_ref()
                    .and_then(|client| client.instructions.clone()),
            })
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_configs(names: &[&str]) -> HashMap<String, McpServerConfig> {
        names
            .iter()
            .map(|&n| {
                (
                    n.to_string(),
                    McpServerConfig {
                        name: n.to_string(),
                        command: Some("echo".to_string()),
                        args: vec![],
                        env: std::collections::HashMap::new(),
                        headers: std::collections::HashMap::new(),
                        bearer_token_env: None,
                        url: None,
                        server_type: "stdio".to_string(),
                        tool_timeout_secs: None,
                        trust_read_only_hints: false,
                        oauth: None,
                    },
                )
            })
            .collect()
    }

    // Decision of 03-12: the backend's closed mode (allow_outbound_api off)
    // has to reach the connectors too, so the server has to know which of them
    // leave this machine and which do not.
    #[test]
    fn a_server_says_whether_it_reaches_outside() {
        let mut configs = make_configs(&["local"]);
        let remote = McpServerConfig {
            name: "remoto".to_string(),
            command: None,
            url: Some("https://mcp.example/sse".to_string()),
            server_type: "http".to_string(),
            ..configs.get("local").cloned().unwrap()
        };
        configs.insert("remoto".to_string(), remote);
        // `sse` is the name older configs carry for the same remote server.
        let older = McpServerConfig {
            name: "viejo".to_string(),
            command: None,
            url: Some("https://mcp.example/sse".to_string()),
            server_type: "sse".to_string(),
            ..configs.get("local").cloned().unwrap()
        };
        configs.insert("viejo".to_string(), older);
        let mgr = McpConnectionManager::new(configs);

        assert_eq!(mgr.reaches_outside("local"), Some(false), "stdio stays here");
        assert_eq!(mgr.reaches_outside("remoto"), Some(true));
        assert_eq!(mgr.reaches_outside("viejo"), Some(true));
        assert_eq!(mgr.reaches_outside("nadie"), None, "an unknown name is not a connector");
    }

    // Decision of 03-12, question 11: the backend's closed mode is the
    // manager's too. It refuses before it even looks for a connection, because
    // the point is not to try.
    #[tokio::test]
    async fn a_closed_manager_does_not_call_a_remote_connector() {
        let mut configs = make_configs(&["local"]);
        configs.insert(
            "remoto".to_string(),
            McpServerConfig {
                name: "remoto".to_string(),
                command: None,
                url: Some("https://mcp.example/mcp".to_string()),
                server_type: "http".to_string(),
                ..configs.get("local").cloned().unwrap()
            },
        );
        let mgr = McpConnectionManager::new(configs);
        mgr.set_outbound_allowed(false);

        let refused = mgr
            .call_mcp_tool("remoto", "leer", serde_json::json!({}))
            .await
            .expect_err("a closed backend does not reach a remote connector")
            .to_string();
        assert!(refused.contains("allow_outbound_api"), "{refused}");
        assert!(refused.contains("stdio"), "it says what still works: {refused}");

        // The local one is not refused for being closed: it fails because it
        // was never connected, which is a different sentence.
        let local = mgr
            .call_mcp_tool("local", "leer", serde_json::json!({}))
            .await
            .expect_err("it was never connected")
            .to_string();
        assert!(!local.contains("allow_outbound_api"), "{local}");

        // And an open manager does try the remote one.
        mgr.set_outbound_allowed(true);
        let open = mgr
            .call_mcp_tool("remoto", "leer", serde_json::json!({}))
            .await
            .expect_err("it was never connected")
            .to_string();
        assert!(!open.contains("allow_outbound_api"), "{open}");
    }

    #[test]
    fn test_server_names() {
        let mgr = McpConnectionManager::new(make_configs(&["a", "b", "c"]));
        let mut names = mgr.server_names();
        names.sort();
        assert_eq!(names, vec!["a", "b", "c"]);
    }

    #[test]
    fn test_initial_status_disconnected() {
        let mgr = McpConnectionManager::new(make_configs(&["srv"]));
        let status = mgr.server_status("srv").unwrap();
        assert!(matches!(status, McpServerStatus::Disconnected { .. }));
    }

    #[test]
    fn test_is_connected_false_initially() {
        let mgr = McpConnectionManager::new(make_configs(&["srv"]));
        assert!(!mgr.is_connected("srv"));
    }

    #[test]
    fn test_unknown_server_status_is_none() {
        let mgr = McpConnectionManager::new(make_configs(&["srv"]));
        assert!(mgr.server_status("no-such-server").is_none());
    }

    #[test]
    fn test_all_statuses() {
        let mgr = McpConnectionManager::new(make_configs(&["x", "y"]));
        let statuses = mgr.all_statuses();
        assert_eq!(statuses.len(), 2);
        assert!(statuses.contains_key("x"));
        assert!(statuses.contains_key("y"));
    }
}
