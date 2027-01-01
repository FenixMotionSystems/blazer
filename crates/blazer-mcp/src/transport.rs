//! Transports: a stdio subprocess and Streamable HTTP.

use crate::protocol::{JsonRpcRequest, JsonRpcResponse};
use crate::types::{mask_url, McpServerConfig};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};
use tracing::debug;

/// A transport can send requests and receive responses.
#[async_trait]
pub trait McpTransport: Send + Sync {
    async fn send(&self, message: &JsonRpcRequest) -> anyhow::Result<()>;
    /// Send a request and wait for the answer that carries its id.
    async fn request(&self, message: &JsonRpcRequest) -> anyhow::Result<JsonRpcResponse>;
    async fn close(&self) -> anyhow::Result<()>;
    /// The version the handshake settled on, told to the transports that
    /// have to keep saying it. The Streamable HTTP transport sends it as
    /// `MCP-Protocol-Version` on every request after `initialize`, and a
    /// server may refuse the ones that do not carry it; a pipe has no
    /// headers and ignores this.
    async fn note_protocol_version(&self, _version: &str) {}
    /// Turns true when the server can no longer answer. `None` means this
    /// transport cannot tell, and only a failed call will show it.
    fn closed_signal(&self) -> Option<tokio::sync::watch::Receiver<bool>> {
        None
    }
    /// The last lines the server wrote to its error output. What it says
    /// there is usually the only explanation of why it died.
    fn stderr_tail(&self) -> Option<String> {
        None
    }
}

/// Hard cap on a single MCP stdout line. A buggy/compromised server that
/// emits a huge line (or never a newline) must not make us buffer unbounded
/// into memory → OOM. MCP framing is one JSON object per line.
pub(crate) const MAX_MCP_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Read newline-delimited lines from `reader`, capping each line at
/// `max_line_bytes`. Lines within the cap are passed to `emit` as owned
/// `String`s; an over-cap line is dropped (drained to the next newline)
/// instead of buffered. Uses fill_buf/consume so no bytes after a newline
/// are ever lost (a server can emit several JSON-RPC objects in one read).
/// Stops on EOF, read error, or when `emit` returns false (receiver gone).
pub(crate) async fn read_capped_lines<R, F>(mut reader: R, max_line_bytes: usize, mut emit: F)
where
    R: tokio::io::AsyncBufRead + Unpin,
    F: FnMut(String) -> bool,
{
    let mut line: Vec<u8> = Vec::new();
    let mut over = false;
    loop {
        let available = match reader.fill_buf().await {
            Ok(buf) if buf.is_empty() => break, // EOF
            Ok(buf) => buf,
            Err(_) => break,
        };
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !over && line.len() + pos <= max_line_bytes {
                line.extend_from_slice(&available[..pos]);
            } else {
                over = true;
            }
            reader.consume(pos + 1); // include the newline
            if !over {
                match String::from_utf8(std::mem::take(&mut line)) {
                    Ok(s) => {
                        if !emit(s) {
                            break;
                        }
                    }
                    Err(_) => {} // skip non-UTF8 line
                }
            }
            line.clear();
            over = false;
        } else {
            let len = available.len();
            if !over && line.len() + len <= max_line_bytes {
                line.extend_from_slice(available);
            } else {
                over = true; // stop accumulating; keep draining to next \n
            }
            reader.consume(len);
        }
    }
}

/// Calls waiting for their answer, by request id.
type PendingCalls = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<JsonRpcResponse>>>>;

/// How much of a server's error output is kept to explain a failure.
const STDERR_LINES_KEPT: usize = 20;
const STDERR_LINE_CHARS: usize = 300;

/// A failure that retrying cannot fix, so the manager does not retry.
#[derive(Debug)]
pub struct PermanentConnectError(pub String);

impl std::fmt::Display for PermanentConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PermanentConnectError {}

/// Stdio transport: spawns a subprocess and communicates via stdin/stdout.
///
/// Several calls can be in flight on one server at once — a swarm on the
/// server does exactly that, since one manager serves every session. The
/// reader task hands each answer to the call that asked for it, whatever
/// order the server answers in.
pub struct StdioTransport {
    child: Arc<Mutex<Child>>,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: PendingCalls,
    /// Set once the server's output has ended; no answer can come after.
    closed: Arc<std::sync::atomic::AtomicBool>,
    closed_signal: tokio::sync::watch::Receiver<bool>,
    stderr_tail: Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    pid: Option<u32>,
}

/// Kills the server and whatever it started: `npx` and `uvx` launch the
/// real server as a child, and killing only the launcher leaves that one
/// running, with our pipes open.
#[cfg(unix)]
fn kill_process_group(pid: Option<u32>) {
    if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) {
        // SAFETY: `kill` takes no pointers. The negative pid names the
        // group the server was started in, which holds only its own tree.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: Option<u32>) {}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        kill_process_group(self.pid);
    }
}

/// If `line` answers a call still waiting, takes that call off the list
/// and returns it with its answer.
fn take_answer(
    pending: &PendingCalls,
    line: &str,
) -> Option<(oneshot::Sender<JsonRpcResponse>, JsonRpcResponse)> {
    let response: JsonRpcResponse = serde_json::from_str(line).ok()?;
    // With neither, it is a request or a notification from the server,
    // whose id (if any) is the server's own numbering, not ours.
    if response.result.is_none() && response.error.is_none() {
        return None;
    }
    let id = response.id.as_ref()?.as_u64()?;
    let waiter = pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&id)?;
    Some((waiter, response))
}

/// Takes a call off the waiting list when it stops waiting — answered,
/// failed, or abandoned by a caller that gave up — so nothing is left
/// behind for an answer that may never come.
struct Unregister<'a> {
    pending: &'a PendingCalls,
    id: u64,
}

impl Drop for Unregister<'_> {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

impl StdioTransport {
    pub async fn spawn(config: &McpServerConfig) -> anyhow::Result<Self> {
        let command = config.command.as_deref().ok_or_else(|| {
            anyhow::anyhow!("MCP server '{}' has no command configured", config.name)
        })?;

        let mut cmd = Command::new(command);
        cmd.args(&config.args);
        cmd.envs(&config.env);
        cmd.stdin(std::process::Stdio::piped());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        cmd.kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd.spawn().map_err(|e| {
            let message = format!(
                "MCP server '{}': failed to spawn '{}': {}",
                config.name, command, e
            );
            // A command that is not there will not be there in a second.
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            ) {
                anyhow::Error::new(PermanentConnectError(message))
            } else {
                anyhow::anyhow!(message)
            }
        })?;
        let pid = child.id();

        let stdin = child.stdin.take().ok_or_else(|| {
            anyhow::anyhow!("MCP server '{}': could not capture stdin", config.name)
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            anyhow::anyhow!("MCP server '{}': could not capture stdout", config.name)
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            anyhow::anyhow!("MCP server '{}': could not capture stderr", config.name)
        })?;

        // Always read, even if nobody asks for the text: once the pipe is
        // full, a server writing to it stops, and every call hangs with it.
        let stderr_tail = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let tail_writer = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            read_capped_lines(BufReader::new(stderr), MAX_MCP_LINE_BYTES, |line| {
                let mut tail = tail_writer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if tail.len() == STDERR_LINES_KEPT {
                    tail.pop_front();
                }
                tail.push_back(line.chars().take(STDERR_LINE_CHARS).collect::<String>());
                true
            })
            .await;
        });

        let pending = PendingCalls::default();
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (closed_tx, closed_signal) = tokio::sync::watch::channel(false);

        // Background reader task — hands each answer to its call and
        // discards the rest, with a hard per-line byte cap (see
        // read_capped_lines). It holds only stdout, so dropping the
        // transport still closes stdin and lets the server exit.
        let reader_pending = Arc::clone(&pending);
        let reader_closed = Arc::clone(&closed);
        tokio::spawn(async move {
            read_capped_lines(BufReader::new(stdout), MAX_MCP_LINE_BYTES, |line| {
                match take_answer(&reader_pending, &line) {
                    Some((waiter, answer)) => {
                        // The caller may have given up already; fine.
                        let _ = waiter.send(answer);
                        true
                    }
                    None => {
                        let method = serde_json::from_str::<serde_json::Value>(&line)
                            .ok()
                            .and_then(|value| {
                                value.get("method").and_then(|m| m.as_str()).map(str::to_string)
                            })
                            .unwrap_or_else(|| "response".to_string());
                        debug!(method = %method, "MCP message answers no call; discarded");
                        true
                    }
                }
            })
            .await;
            // The server's output is over: every call still waiting fails
            // now instead of waiting forever. `closed` goes first, so a call
            // registering after the clear sees it and does not wait at all.
            reader_closed.store(true, std::sync::atomic::Ordering::SeqCst);
            reader_pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            let _ = closed_tx.send(true);
        });

        Ok(Self {
            child: Arc::new(Mutex::new(child)),
            stdin: Arc::new(Mutex::new(stdin)),
            pending,
            closed,
            closed_signal,
            stderr_tail,
            pid,
        })
    }
}

#[async_trait]
impl McpTransport for StdioTransport {
    async fn send(&self, message: &JsonRpcRequest) -> anyhow::Result<()> {
        let json = serde_json::to_string(message)? + "\n";
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(json.as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    async fn request(&self, message: &JsonRpcRequest) -> anyhow::Result<JsonRpcResponse> {
        let closed_error = || {
            anyhow::anyhow!(
                "MCP transport closed while waiting for response to '{}'",
                message.method
            )
        };
        let id = message.numeric_id().ok_or_else(|| {
            anyhow::anyhow!("MCP request '{}' has no numeric id", message.method)
        })?;
        let (waiter, answer) = oneshot::channel();
        // On the list before sending, so an answer that comes straight
        // back still finds its caller.
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, waiter);
        let _unregister = Unregister {
            pending: &self.pending,
            id,
        };
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(closed_error());
        }
        self.send(message).await?;
        answer.await.map_err(|_| closed_error())
    }

    async fn close(&self) -> anyhow::Result<()> {
        kill_process_group(self.pid);
        let mut child: tokio::sync::MutexGuard<'_, Child> = self.child.lock().await;
        let _ = child.kill().await;
        Ok(())
    }

    fn closed_signal(&self) -> Option<tokio::sync::watch::Receiver<bool>> {
        Some(self.closed_signal.clone())
    }

    fn stderr_tail(&self) -> Option<String> {
        let tail = self
            .stderr_tail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (!tail.is_empty()).then(|| Vec::from_iter(tail.iter().cloned()).join("\n"))
    }
}

/// A remote server, reached over HTTP with the Streamable HTTP transport:
/// one POST per message, and the answer comes back either as JSON or as a
/// stream of server-sent events. The session id the handshake hands out
/// travels back on every later request.
///
/// Each call owns its own response, so several can be in flight at once —
/// the same reason the stdio transport hands every answer to the call that
/// asked for it.
pub struct HttpTransport {
    client: reqwest::Client,
    url: String,
    /// What every message calls this server: the same URL with its key
    /// taken out. A URL can carry one in its query or as `user:key@`.
    masked_url: String,
    /// The headers the config asked for, the key among them.
    headers: reqwest::header::HeaderMap,
    /// What the server called this session. A server that asked for it and
    /// does not get it back refuses the request.
    session_id: Mutex<Option<String>>,
    /// The version the handshake settled on. The protocol says every
    /// request after `initialize` carries it as `MCP-Protocol-Version`, and
    /// a server may refuse the ones that do not (2025-06-18 §"Protocol
    /// Version Header"). None until the handshake says it.
    protocol_version: Mutex<Option<String>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
    closed_signal: tokio::sync::watch::Receiver<bool>,
    closed_tx: tokio::sync::watch::Sender<bool>,
}

impl HttpTransport {
    pub fn new(config: &McpServerConfig) -> anyhow::Result<Self> {
        let url = config
            .url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("MCP server '{}' has no url configured", config.name)
            })?;

        let (closed_tx, closed_signal) = tokio::sync::watch::channel(false);
        let mut headers = reqwest::header::HeaderMap::new();
        for (name, value) in &config.headers {
            let header_name =
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                    anyhow::anyhow!(
                        "MCP server '{}': '{}' is not a header name",
                        config.name,
                        name
                    )
                })?;
            let header_value = reqwest::header::HeaderValue::from_str(value).map_err(|_| {
                anyhow::anyhow!(
                    "MCP server '{}': the '{}' header cannot be sent as it is",
                    config.name,
                    name
                )
            })?;
            headers.insert(header_name, header_value);
        }

        Ok(Self {
            client: reqwest::Client::new(),
            url: url.to_string(),
            masked_url: mask_url(url),
            headers,
            session_id: Mutex::new(None),
            protocol_version: Mutex::new(None),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            closed_signal,
            closed_tx,
        })
    }

    /// A message that names this server without giving its key away.
    ///
    /// reqwest writes the URL it was sending to inside its own errors, so
    /// scrubbing ours is not enough: every reqwest error that leaves this
    /// transport is passed through here. The URL is taken out of the error
    /// itself, not searched for in its text: reqwest writes the URL it
    /// parsed (`http://HOST:1?k=v` comes back as `http://host:1/?k=v`), and
    /// a search for the one we were given missed it and let the key out.
    fn named(&self, error: reqwest::Error) -> String {
        error
            .without_url()
            .to_string()
            .replace(&self.url, &self.masked_url)
    }

    /// Says, once, that this connection is over. There is no process to end
    /// and no socket of ours to close: a remote server keeps running
    /// whatever we do.
    fn note_closed(&self) {
        if !self.closed.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let _ = self.closed_tx.send(true);
        }
    }

    async fn post(&self, message: &JsonRpcRequest) -> anyhow::Result<reqwest::Response> {
        let mut request = self
            .client
            .post(&self.url)
            .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
            .headers(self.headers.clone())
            .json(message);
        if let Some(session) = self.session_id.lock().await.clone() {
            request = request.header("mcp-session-id", session);
        }
        // From the handshake on, the version comes with every request: the
        // one the two sides agreed on, not the one we announced.
        if let Some(version) = self.protocol_version.lock().await.clone() {
            request = request.header("mcp-protocol-version", version);
        }

        let response = request.send().await.map_err(|error| {
            // Nothing answered at all: the server is not there any more,
            // and no call of ours is going to get through either.
            if error.is_connect() {
                self.note_closed();
            }
            anyhow::anyhow!(
                "MCP server at {} did not answer: {}",
                self.masked_url,
                self.named(error)
            )
        })?;

        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
        {
            let mut current = self.session_id.lock().await;
            if current.as_deref() != Some(session) {
                *current = Some(session.to_string());
            }
        }
        Ok(response)
    }

    /// Finds the answer to `wanted` among messages the server sent, and
    /// discards the rest saying only which method they named.
    fn route(
        &self,
        message: serde_json::Value,
        wanted: &serde_json::Value,
    ) -> Option<serde_json::Value> {
        let answered = message.get("id") == Some(wanted)
            && (message.get("result").is_some() || message.get("error").is_some());
        if answered {
            return Some(message);
        }
        let method = message
            .get("method")
            .and_then(|method| method.as_str())
            .unwrap_or("response");
        debug!(method = %method, "MCP message answers no call; discarded");
        None
    }

    /// The answer to `message`, whether the server sent it as JSON or as
    /// events. Messages that answer no call are discarded.
    async fn answer_to(
        &self,
        message: &JsonRpcRequest,
        response: reqwest::Response,
    ) -> anyhow::Result<serde_json::Value> {
        let wanted = message.id.as_ref().ok_or_else(|| {
            anyhow::anyhow!("MCP request '{}' has no id", message.method)
        })?;
        let is_events = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("text/event-stream"));

        if !is_events {
            let body = response.text().await.map_err(|error| {
                anyhow::anyhow!(
                    "MCP server at {} could not be read: {}",
                    self.masked_url,
                    self.named(error)
                )
            })?;
            let value: serde_json::Value =
                serde_json::from_str(body.trim()).map_err(|error| {
                    anyhow::anyhow!(
                        "MCP server at {} answered '{}' with something that is not JSON: {error}",
                        self.masked_url,
                        message.method
                    )
                })?;
            return self
                .file_messages(value, wanted)?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "MCP server at {} did not answer '{}'",
                        self.masked_url,
                        message.method
                    )
                });
        }

        // Server-sent events: `data:` lines hold one message, and a blank
        // line ends the event. The answer is the event carrying our id.
        let mut body = response;
        let mut pending: Vec<u8> = Vec::new();
        let mut data = String::new();
        while let Some(chunk) = body.chunk().await.map_err(|error| {
            anyhow::anyhow!(
                "MCP server at {} closed mid-answer: {}",
                self.masked_url,
                self.named(error)
            )
        })? {
            pending.extend_from_slice(&chunk);
            while let Some(newline) = pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = pending.drain(..=newline).collect();
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end_matches(['\r', '\n']);
                if line.is_empty() {
                    if let Some(answer) = read_event(self, &mut data, wanted)? {
                        return Ok(answer);
                    }
                    continue;
                }
                // `event:`, `id:` and `retry:` say nothing about the answer.
                if let Some(rest) = line.strip_prefix("data:") {
                    data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
                    data.push('\n');
                }
            }
        }
        // A stream may end without the blank line that closes the event.
        if let Some(answer) = read_event(self, &mut data, wanted)? {
            return Ok(answer);
        }
        Err(anyhow::anyhow!(
            "MCP server at {} closed the event stream without answering '{}'",
            self.masked_url,
            message.method
        ))
    }

    /// Files every message in one payload and returns the answer, if the
    /// payload held it. A batch is allowed by the protocol.
    fn file_messages(
        &self,
        payload: serde_json::Value,
        wanted: &serde_json::Value,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        let messages = match payload {
            serde_json::Value::Array(items) => items,
            single => vec![single],
        };
        let mut answer = None;
        for message in messages {
            if let Some(found) = self.route(message, wanted) {
                answer = Some(found);
            }
        }
        Ok(answer)
    }
}

/// One whole event's payload, if it says anything.
fn read_event(
    transport: &HttpTransport,
    data: &mut String,
    wanted: &serde_json::Value,
) -> anyhow::Result<Option<serde_json::Value>> {
    if data.trim().is_empty() {
        data.clear();
        return Ok(None);
    }
    let payload: serde_json::Value = serde_json::from_str(data.trim())?;
    data.clear();
    transport.file_messages(payload, wanted)
}

#[async_trait]
impl McpTransport for HttpTransport {
    async fn note_protocol_version(&self, version: &str) {
        *self.protocol_version.lock().await = Some(version.to_string());
    }

    /// A notification has no answer to read. Whatever else the server says
    /// arrives with the next answer, or not at all.
    async fn send(&self, message: &JsonRpcRequest) -> anyhow::Result<()> {
        let response = self.post(message).await?;
        let status = response.status();
        if !status.is_success() {
            return Err(anyhow::anyhow!(
                "MCP server at {} refused '{}' with {}",
                self.masked_url,
                message.method,
                status
            ));
        }
        Ok(())
    }

    async fn request(&self, message: &JsonRpcRequest) -> anyhow::Result<JsonRpcResponse> {
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(anyhow::anyhow!(
                "MCP transport closed while waiting for response to '{}'",
                message.method
            ));
        }
        let response = self.post(message).await?;
        let status = response.status();
        if !status.is_success() {
            // 404 is how a server says it forgot this session. The
            // connection cannot be used any more, so the manager builds a
            // new one instead of calling a dead session forever.
            if status == reqwest::StatusCode::NOT_FOUND
                && self.session_id.lock().await.is_some()
            {
                self.note_closed();
            }
            let body = response.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!(
                "MCP server at {} answered '{}' with {}: {}",
                self.masked_url,
                message.method,
                status,
                body.trim().chars().take(300).collect::<String>()
            ));
        }
        let answer = self.answer_to(message, response).await?;
        serde_json::from_value(answer).map_err(|error| {
            anyhow::anyhow!(
                "MCP answer to '{}' could not be read: {}",
                message.method,
                error
            )
        })
    }

    async fn close(&self) -> anyhow::Result<()> {
        self.note_closed();
        Ok(())
    }

    fn closed_signal(&self) -> Option<tokio::sync::watch::Receiver<bool>> {
        Some(self.closed_signal.clone())
    }
}
