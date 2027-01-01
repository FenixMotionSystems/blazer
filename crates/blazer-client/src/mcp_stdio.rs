//! `blazer mcp`: the eight agent tools over MCP stdio.
//!
//! A thin wrapper: every call becomes one request to the local host, exactly
//! like `blazer run` and `blazer agents`. Nothing about agents lives here, so
//! the MCP and the CLI cannot drift apart.

use std::collections::HashMap;

use anyhow::Result;
use blazer_common::tx;
use serde_json::{json, Value};

use crate::agents_proto::{Request, Response, SendDelivery, TraceRecord};
use crate::host::{self, RuntimePaths};

/// What a calling agent (Claude Code, Codex, another Blazer) reads before it
/// uses these tools. Written for that reader: when to delegate, how to brief,
/// and what every stop means, so it never has to guess from a tool name.
const INSTRUCTIONS: &str = r#"Blazer runs coding agents headless on this machine. Each one works alone in one folder, with its own model, its own context window and its own budget, and stops with a report. Use one the way you would use a subagent of your own, when the work is bounded and long: implement a change with its tests, chase a bug through a module, refactor, write a document from the code. It costs you none of your own context or quota and can run for hours. Do not use one for a two-minute job, or for work that needs a decision only you or the person can make halfway through.

HOW IT GOES
1. agent_models first when you do not know what this machine has: it lists the providers, models and profiles you can pick, and whether the person's server is reachable. Then agent_start with `prompt` and an absolute `cwd`. Pick the model with `profile` (a named profile from the person's Blazer config) or with `provider` + `model`; with neither, the person's active connection is used. `connection` chooses `direct` (the provider's own API from this machine) or `server` (through the person's Blazer server, which also gives the agent the server's tools: web search, GitHub, mail); leave it out to follow the person's own setting. A `profile` that does not exist is an error, not a silent fallback. `effort` says how hard it should think (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`); `agent_models` lists the levels a model admits, leaving it out or saying `auto` sends nothing, and a level you pass beats the profile's. Set `max_cost` (USD). It answers with the agent's real `name`: use that one, because a name already taken by a finished agent gets a suffix (`fix-2`).
2. Be told when it stops: right after agent_start, call agent_wait with `names: [<name>]` and without `timeout_ms`. It returns when the agent stops, however long that takes. Claude Code moves a tool call that runs past two minutes to the background: you go on working, and its result reaches you as a task notification when the agent stops. Nothing to poll and nothing to remember. While it waits it reports, once a minute, what the agent is doing (shown in /tasks). After you act on a stop, call agent_wait again the same way for the next one. No wait lasts longer than 55 minutes (25 when your harness cannot take progress reports), so a session waiting on a long agent wakes before its one-hour prompt cache goes cold. That answer is {"timed_out": true, "agent_stopped": false, …}: nothing failed, the agent is still working, and you just call agent_wait again the same way. A harness that never backgrounds a tool call can instead run `blazer agents watch <name> --once --jsonl` as a background shell command, which prints the next stop and exits; never pipe a watch into `head`, the pipe only ends when the watch dies. Use one way per agent, not both: each stop reaches whichever asks first, once. Stops come one at a time, oldest first, and none is lost; a permission you already answered does not come back. A permission or question left unanswered keeps the agent parked, doing nothing, until you reply.
3. Act on the stop (below). 4. Review the result yourself: read the diff and run the tests. Its report says what it believes it did, not proof.

WRITING THE PROMPT
The agent knows nothing of your conversation. Brief it as a colleague who just walked in: the goal and why, the files and functions involved, what is out of bounds, which tests to write and run, how to commit, and what to put in the final answer (that answer is the `finished` report you get back). Long briefs are fine. Put them in a file and tell it to read the file first.

STOPS (every stop is kept until delivered; none is lost)
- finished: done; `report` is its final answer.
- permission: a tool needs a yes. Answer with agent_reply (`id` from the stop, decision allow or deny, an optional reason). It waits until you do.
- question: it asked something. agent_reply with decision answer and the text.
- context_full: its window filled even after compacting. The session is kept: agent_send continues it.
- budget: it reached max_cost or max_steps. The cap is for the agent's whole life, so to go on, start a new agent with a larger cap and point it at the work so far.
- error: the provider or a tool failed. agent_read shows what happened. agent_send retries.
- stopped: agent_stop stopped it. It cancels the running command too. agent_send resumes it.
- crashed: the host process died mid-run. The session is kept: agent_send resumes it.

WHILE IT WORKS
agent_read shows its messages and tool calls a page at a time: its latest lines, or with `since` the lines after the last one you saw. Every `ts` is UTC; `now` in agent_list and agent_read is the same clock, so compare against it, not against your local time. agent_send to a working agent waits for its next tool boundary and cuts nothing; with `interrupt: true` it cuts the call or the command in flight and the agent goes on with your message; to a stopped agent it is a new turn. Its answer says which of the three happened (`delivery`). agent_rename gives an agent another name (its session and history stay put; a name another agent has is refused, so you learn it instead of guessing a suffix). agent_list shows every agent as one short line — state, provider and model, spend, context used, what it is doing now, and the first line of where it ended — never its report: the report arrives whole with the stop from agent_wait, and agent_read has the agent with it. Up to a few run at once (`max_concurrent` in agent_list); the rest queue.

MODES (`mode`)
auto (default): approves everything except what is always denied. edit: file edits pass, commands ask. ask: every tool asks. plan: reads and plans, changes nothing. yolo: no questions at all. Always denied, in every mode and whatever you answer: `git push`, image and video generation, and what the safety guardrails refuse. Pushing is the person's call.

FOLDERS, GIT AND MACHINE
- Relative paths and commands without `cwd` resolve in the agent's own folder. Two agents editing the same repo at the same time will step on each other: give each its own git worktree — agent_start's `worktree` option creates one for the agent, outside the repo, on its own branch from the current HEAD, and the answer says the path and the branch. Nothing is deleted when the agent finishes; the path stays in agent_list so it is not forgotten.
- Commits it makes with its git tool carry `Co-Authored-By: Blazer <blazer@fenixmotionsystems.com>`. Pass `coauthor: false` for an agent whose commits must not carry it.
- Agents share this machine's CPU and memory with you. Parallel builds (cargo, webpack, test suites) can exhaust it: keep builds few, or serialize them.
- Every agent's session is saved; the person can open one in the interface with `blazer attach <name>`."#;

pub async fn run_cli() -> Result<i32> {
    let paths = RuntimePaths::default_runtime();
    serve(
        tokio::io::BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
        move |message, outbox, closing| {
            let paths = paths.clone();
            async move { handle_message_with(&paths, message, outbox, closing).await }
        },
    )
    .await?;
    Ok(0)
}

/// Where a call sends what it has to say before its answer: progress
/// notifications, written to stdout by the same writer as the answers.
pub type Outbox = tokio::sync::mpsc::UnboundedSender<Value>;

/// How long a call already running gets to finish once the input has closed.
/// A host that stopped answering is not worth keeping the process alive for.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

/// Read JSON-RPC lines and answer each request in a task of its own.
///
/// One at a time, an `agent_wait` that lasts hours held up every other call:
/// Claude Code moves a long call to the background and goes on calling the
/// server (16-11). A `notifications/cancelled` drops the call it names, which
/// then answers nothing, as MCP asks.
///
/// When the input closes, the answers still owed are still owed: a client that
/// sends and closes (`printf '<request>' | blazer mcp`) used to lose every
/// call in flight, because closing the pipe dropped them (18-11). The calls
/// are told the server is closing — a wait answers with its cut instead of
/// lasting an hour — and each one is given [`SHUTDOWN_GRACE`] to write its
/// answer before the process exits.
pub async fn serve<R, W, H, F>(input: R, output: W, handler: H) -> Result<()>
where
    R: tokio::io::AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    H: Fn(Value, Outbox, tokio_util::sync::CancellationToken) -> F + Send + Sync + 'static,
    F: std::future::Future<Output = Option<Value>> + Send + 'static,
{
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let (outbox, mut outgoing) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut output = output;
        while let Some(value) = outgoing.recv().await {
            let Ok(mut line) = serde_json::to_vec(&value) else {
                continue;
            };
            line.push(b'\n');
            if output.write_all(&line).await.is_err() || output.flush().await.is_err() {
                break;
            }
        }
    });
    // Aborting a call drops its future and with it the answer, so the handle a
    // `notifications/cancelled` uses and the one the shutdown waits on are
    // kept apart.
    type Running = std::sync::Arc<
        std::sync::Mutex<HashMap<String, (tokio::task::AbortHandle, tokio::task::JoinHandle<()>)>>,
    >;
    let running: Running = Default::default();
    // Told to every call the moment the input closes.
    let closing = tokio_util::sync::CancellationToken::new();
    let handler = std::sync::Arc::new(handler);
    let mut lines = input.lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                let _ = outbox.send(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32700, "message": tx!("invalid JSON: {error}", "JSON inválido: {error}")}
                }));
                continue;
            }
        };
        if message.get("method").and_then(Value::as_str) == Some("notifications/cancelled") {
            let id = message
                .pointer("/params/requestId")
                .map(Value::to_string)
                .unwrap_or_default();
            if let Some((abort, _)) = running.lock().unwrap().remove(&id) {
                abort.abort();
            }
            continue;
        }
        let key = message.get("id").map(Value::to_string);
        let call = handler(message, outbox.clone(), closing.clone());
        let replies = outbox.clone();
        let done = std::sync::Arc::clone(&running);
        let finished_key = key.clone();
        let task = tokio::spawn(async move {
            if let Some(response) = call.await {
                let _ = replies.send(response);
            }
            if let Some(key) = finished_key {
                done.lock().unwrap().remove(&key);
            }
        });
        if let Some(key) = key {
            running
                .lock()
                .unwrap()
                .insert(key, (task.abort_handle(), task));
        }
    }
    // The input closed: nobody will ask again, but what was already asked is
    // owed an answer.
    closing.cancel();
    let pending: Vec<(tokio::task::AbortHandle, tokio::task::JoinHandle<()>)> =
        running.lock().unwrap().drain().map(|(_, pair)| pair).collect();
    let grace = tokio::time::Instant::now() + SHUTDOWN_GRACE;
    for (abort, mut task) in pending {
        tokio::select! {
            _ = &mut task => {}
            _ = tokio::time::sleep_until(grace) => abort.abort(),
        }
    }
    drop(outbox);
    let _ = writer.await;
    Ok(())
}

/// Every how long a waiting call tells the caller it is still waiting.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// How long `agent_wait` without a timeout may wait when the caller gave no
/// progress token: Claude Code aborts a stdio call silent for 30 minutes, and
/// without a token there is no way to tell it the call is alive.
const UNHEARD_WAIT_MS: u64 = 25 * 60 * 1000;

/// The longest any `agent_wait` lasts. The caller's prompt cache lives one
/// hour: a session that waits longer wakes up to pay its whole context again.
/// Answering at 55 minutes wakes it in time, and it simply waits again
/// (decided 17-11).
const CACHE_SAFE_WAIT_MS: u64 = 55 * 60 * 1000;

/// The timeout `agent_wait` passes to the host: what the caller asked for,
/// never longer than [`CACHE_SAFE_WAIT_MS`].
fn wait_limit(timeout_ms: Option<u64>, can_send_progress: bool) -> Option<u64> {
    let limit = match timeout_ms {
        Some(timeout) => timeout,
        None if can_send_progress => CACHE_SAFE_WAIT_MS,
        None => UNHEARD_WAIT_MS,
    };
    Some(limit.min(CACHE_SAFE_WAIT_MS))
}

/// What a wait cut by its time limit answers. It says outright that the agent
/// has not stopped, so the caller does not read it as a failure.
fn timed_out_answer(still: String) -> Value {
    json!({
        "timed_out": true,
        "agent_stopped": false,
        "still": still,
        "next": "The agent has not stopped; the wait ran out first. Nothing failed. Call agent_wait again exactly as before.",
    })
}

/// What a wait answers when the server's input closed under it. Same shape as
/// a wait that ran out of time, with `closing` saying why nothing more will
/// come: the agent is fine, there is just nobody left to read its stop.
fn closing_answer() -> Value {
    json!({
        "timed_out": true,
        "agent_stopped": false,
        "closing": true,
        "still": "the MCP server's input closed; the agents keep running",
        "next": "The server stopped waiting because its input closed. Nothing failed and the agent has not stopped; call agent_wait again from a session that can read the answer.",
    })
}

/// Run `work`, and while it runs send a `notifications/progress` every
/// `every` with what `describe` says. Nothing is sent without a token.
async fn with_progress<W, D, DF>(
    work: W,
    token: Option<Value>,
    every: std::time::Duration,
    outbox: Outbox,
    describe: D,
) -> W::Output
where
    W: std::future::Future,
    D: Fn() -> DF,
    DF: std::future::Future<Output = String>,
{
    let Some(token) = token else {
        return work.await;
    };
    tokio::pin!(work);
    let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    let mut count: u64 = 0;
    loop {
        tokio::select! {
            output = &mut work => return output,
            _ = ticks.tick() => {
                count += 1;
                let message = describe().await;
                let _ = outbox.send(json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {
                        "progressToken": token,
                        "progress": count,
                        "message": message,
                    }
                }));
            }
        }
    }
}

/// One JSON-RPC message in, zero or one response out (tests).
/// Test-only: the serving path is `serve`, which goes straight to
/// `handle_message_with`.
#[cfg(test)]
pub async fn handle_message(paths: &RuntimePaths, message: Value) -> Option<Value> {
    let (outbox, _) = tokio::sync::mpsc::unbounded_channel();
    handle_message_with(
        paths,
        message,
        outbox,
        tokio_util::sync::CancellationToken::new(),
    )
    .await
}

/// One JSON-RPC message in, zero or one response out; what the call says
/// meanwhile goes through `outbox`, and `closing` tells it the server is
/// shutting down (a wait answers with its cut instead of lasting an hour).
pub async fn handle_message_with(
    paths: &RuntimePaths,
    message: Value,
    outbox: Outbox,
    closing: tokio_util::sync::CancellationToken,
) -> Option<Value> {
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    if id.is_none() {
        // Notification (`notifications/initialized`, cancellations): nothing
        // to answer.
        return None;
    }
    let id = id.unwrap();
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "blazer", "version": env!("CARGO_PKG_VERSION")},
            "instructions": INSTRUCTIONS,
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tool_definitions()})),
        "tools/call" => {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            match call_tool(paths, &params, outbox, closing).await {
                Ok(text) => Ok(json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false,
                })),
                Err(error) => Ok(json!({
                    "content": [{"type": "text", "text": format!("{error:#}")}],
                    "isError": true,
                })),
            }
        }
        "resources/list" | "prompts/list" => Ok(json!({"resources": [], "prompts": []})),
        other => Err(tx!("unknown MCP method: {other}", "método MCP desconocido: {other}")),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(message) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": message}
        }),
    })
}

async fn call_tool(
    paths: &RuntimePaths,
    params: &Value,
    outbox: Outbox,
    closing: tokio_util::sync::CancellationToken,
) -> Result<String> {
    // MCP puts the token for progress notifications in the call's `_meta`.
    let progress_token = params.pointer("/_meta/progressToken").cloned();
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("{}", tx!("tools/call needs `name`", "tools/call necesita `name`")))?;
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    match name {
        "agent_start" => {
            let prompt = required(&args, "prompt")?;
            let cwd = required(&args, "cwd")?;
            let request = Request::Start {
                prompt,
                cwd,
                model: optional(&args, "model"),
                provider: optional(&args, "provider"),
                mode: optional(&args, "mode"),
                profile: optional(&args, "profile"),
                connection: optional(&args, "connection"),
                effort: optional(&args, "effort"),
                name: optional(&args, "name"),
                max_cost: args.get("max_cost").and_then(Value::as_f64),
                max_steps: args
                    .get("max_steps")
                    .and_then(Value::as_u64)
                    .map(|steps| steps as usize),
                origin: blazer_core::MCP_ORIGIN.into(),
                // The whole point of the MCP face: a permission waits for the
                // caller instead of being silently refused.
                wait_replies: true,
                // Absent means the environment's answer; `false` is an agent
                // whose commits carry no co-author line.
                coauthor: args
                    .get("coauthor")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                tools: Vec::new(),
                worktree: optional(&args, "worktree"),
            };
            match host::request(paths, &request).await? {
                Response::Started {
                    name,
                    session_id,
                    queued,
                    worktree,
                    notice,
                } => {
                    // Encargo 272: the answer says the worktree the agent was
                    // given (path and branch, and whether the origin had
                    // unsaved changes that did not travel) and carries the
                    // shared-folder notice when there is one.
                    let mut answer = json!({
                        "name": name,
                        "session_id": session_id,
                        "queued": queued,
                    });
                    if let Some(worktree) = worktree {
                        answer["worktree"] = json!({
                            "path": worktree.path,
                            "branch": worktree.branch,
                            "origin_dirty": worktree.origin_dirty,
                        });
                        if worktree.origin_dirty {
                            answer["worktree_note"] = json!(
                                "The origin had unsaved changes; they did not travel to the worktree."
                            );
                        }
                    }
                    if let Some(notice) = notice {
                        answer["notice"] = json!(notice);
                    }
                    Ok(answer.to_string())
                }
                Response::Error { message, .. } => Err(anyhow::anyhow!(message)),
                other => Err(anyhow::anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
            }
        }
        "agent_models" => {
            let cwd = optional(&args, "cwd");
            Ok(host::models_report(
                cwd.as_deref().map(std::path::Path::new),
                optional(&args, "provider").as_deref(),
            )
            .to_string())
        }
        "agent_list" => match host::request(paths, &Request::List).await? {
            Response::Agents {
                agents,
                max_concurrent,
                spend_today_usd,
                spend_today_unpriced,
            } => Ok(agent_list_answer(
                agents,
                max_concurrent,
                spend_today_usd,
                spend_today_unpriced,
            )),
            Response::Error { message, .. } => Err(anyhow::anyhow!(message)),
            other => Err(anyhow::anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
        },
        "agent_read" => {
            let name = required(&args, "name")?;
            let since = args.get("since").and_then(Value::as_u64);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map_or(READ_PAGE, |limit| (limit as usize).clamp(1, READ_PAGE_MAX));
            match host::request(paths, &Request::Show { name, since }).await? {
                Response::Agent { agent, events } => {
                    let page = read_page(events, since, limit);
                    Ok(json!({
                        "now": now_utc(),
                        "agent": agent,
                        "events": page.events,
                        "earlier": page.earlier,
                        "later": page.later,
                        "next_since": page.next_since,
                    })
                    .to_string())
                }
                Response::Error { message, .. } => Err(anyhow::anyhow!(message)),
                other => Err(anyhow::anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
            }
        }
        "agent_wait" => {
            let names: Vec<String> = args
                .get("names")
                .and_then(Value::as_array)
                .map(|names| {
                    names
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            // The host waits and answers with the oldest stop, which stays
            // queued until it is confirmed below. Watching and taking
            // everything lost the stops behind the first, and a stop written
            // just as the caller's timeout fired was lost too (15-11).
            //
            // Without `timeout_ms` it waits for the stop, up to 55 minutes so
            // the caller's prompt cache does not go cold (17-11). Claude Code
            // moves the call to the background after two minutes and tells
            // its session when it returns: that return is how the agent's
            // stop reaches whoever launched it, unasked (16-11). A progress
            // message a minute keeps the call alive past Claude Code's idle
            // cut and says, in `/tasks`, what the agent is doing.
            let timeout_ms = wait_limit(
                args.get("timeout_ms").and_then(Value::as_u64),
                progress_token.is_some(),
            );
            let waited: Vec<String> = names.clone();
            let request = Request::NextStop { names, timeout_ms };
            let response = tokio::select! {
                biased;
                // Nobody is left to read a stop: the input closed. Answer with
                // the cut the caller already knows how to read, instead of
                // keeping the process alive for a stop that goes nowhere
                // (18-11).
                _ = closing.cancelled() => return Ok(closing_answer().to_string()),
                response = with_progress(
                    host::request(paths, &request),
                    progress_token,
                    PROGRESS_EVERY,
                    outbox,
                    || waiting_for(paths, &waited),
                ) => response?,
            };
            match response {
                Response::Event { event } => {
                    let text = serde_json::to_string(&event)?;
                    host::request(
                        paths,
                        &Request::AckStop {
                            name: event.agent.clone(),
                            seq: event.seq,
                        },
                    )
                    .await?;
                    Ok(text)
                }
                Response::TimedOut => {
                    Ok(timed_out_answer(waiting_for(paths, &waited).await).to_string())
                }
                Response::Error { message, .. } => Err(anyhow::anyhow!(message)),
                other => Err(anyhow::anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
            }
        }
        "agent_reply" => {
            let request = Request::Reply {
                name: required(&args, "name")?,
                id: required(&args, "id")?,
                decision: required(&args, "decision")?,
                reason: optional(&args, "reason"),
                answer: optional(&args, "answer"),
            };
            ack(paths, request).await
        }
        "agent_send" => {
            let request = Request::Send {
                name: required(&args, "name")?,
                message: required(&args, "message")?,
                interrupt: args.get("interrupt").and_then(Value::as_bool).unwrap_or(false),
                mode: optional(&args, "mode"),
            };
            match host::request(paths, &request).await? {
                Response::Sent { delivery } => Ok(sent_answer(delivery)),
                Response::Error { message, .. } => Err(anyhow::anyhow!(message)),
                other => Err(anyhow::anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
            }
        }
        "agent_stop" => {
            let request = Request::Stop {
                name: required(&args, "name")?,
            };
            ack(paths, request).await
        }
        "agent_rename" => {
            let request = Request::Rename {
                name: required(&args, "name")?,
                new_name: required(&args, "new_name")?,
            };
            match host::request(paths, &request).await? {
                Response::Renamed { name } => Ok(json!({ "name": name }).to_string()),
                Response::Error { message, .. } => Err(anyhow::anyhow!(message)),
                other => Err(anyhow::anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
            }
        }
        other => Err(anyhow::anyhow!("{}", tx!("unknown tool: {other}", "herramienta desconocida: {other}"))),
    }
}

async fn ack(paths: &RuntimePaths, request: Request) -> Result<String> {
    match host::request(paths, &request).await? {
        Response::Ack | Response::Ok => Ok("ok".into()),
        Response::Error { message, .. } => Err(anyhow::anyhow!(message)),
        other => Err(anyhow::anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
    }
}

/// What `agent_send` answers: where the message went, in the caller's words.
///
/// The three outcomes are three different promises, and a bare «ok» hid which
/// one it was: a message that waits for a tool boundary is read later, one that
/// interrupts cuts what runs now, and a stopped agent starts again with it. A
/// caller that cannot tell them apart reports work it never gave.
fn sent_answer(delivery: SendDelivery) -> String {
    let detail = match delivery {
        SendDelivery::BetweenTools => {
            "The agent is working: the message waits for its next tool boundary. Nothing it is \
             running was cut."
        }
        SendDelivery::Interrupted => {
            "The call or command in flight was cut, as asked; the agent goes on with this message."
        }
        SendDelivery::NewTurn => {
            "The agent was not in a turn: a new turn starts with this message, on the same session."
        }
    };
    json!({ "delivery": delivery.as_str(), "detail": detail }).to_string()
}

fn required(args: &Value, key: &str) -> Result<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("{}", tx!("missing argument \"{key}\"", "falta el argumento «{key}»")))
}

fn optional(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "agent_start",
            "description": "Start a headless Blazer agent in a folder. Returns its real name (a name taken by a finished agent gets a suffix), its session id and whether it is queued. It runs on its own until it stops; wait for that with agent_wait. Permissions and questions wait for you (agent_reply). Always denied: git push, image/video generation, and anything the guardrails refuse.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": {"type": "string", "description": "The full brief. The agent knows nothing of your conversation: goal, files, limits, tests to run, and what to put in its final answer (that answer is the report you get back)."},
                    "cwd": {"type": "string", "description": "Absolute path of the folder it works in. Relative paths and commands resolve here. Give parallel agents on one repo separate git worktrees."},
                    "model": {"type": "string", "description": "Model id, usually with `provider`. Omit when using `profile`."},
                    "provider": {"type": "string", "description": "Provider id the model belongs to."},
                    "mode": {"type": "string", "enum": ["ask", "edit", "auto", "yolo", "plan"], "description": "Permission mode; default auto (approves all but the always-denied). plan changes nothing."},
                    "profile": {"type": "string", "description": "A named agent profile from the person's Blazer config ([agents.<name>]): its base agent, provider and model. `agent_models` lists the ones that exist."},
                    "connection": {"type": "string", "enum": ["direct", "server"], "description": "How the agent reaches its model: `direct` (the provider's own API from this machine) or `server` (through the person's Blazer server, which also gives the agent the server's tools: web search, GitHub, mail). Omit to use whatever the person's connection is set to."},
                    "effort": {"type": "string", "enum": crate::host::AGENT_EFFORT_LEVELS, "description": "How hard the model thinks. `agent_models` says which of these levels each model admits; where it says nothing, nobody knows and any of these may be refused by the provider. Omit it, or pass `auto`, to send nothing and let the provider's own default stand; a profile's level is used when this is absent, and this one overrules it."},
                    "name": {"type": "string", "description": "Short name to follow it by. Optional."},
                    "max_cost": {"type": "number", "description": "Spending cap in USD for the agent's whole life; it stops with `budget` when reached."},
                    "max_steps": {"type": "integer", "description": "Cap on model steps; it stops with `budget` when reached."},
                    "coauthor": {"type": "boolean", "description": "Whether the commits this agent makes carry `Co-Authored-By: Blazer <blazer@fenixmotionsystems.com>`. Default true; false is for agents whose commits must not be signed."},
                    "worktree": {"type": "string", "description": "Ask for a git worktree of its own (off by default): instead of working in `cwd`, the agent works in `<blazer home>/worktrees/<repo>/<name>` on branch `blazer/<name>`, created from the current HEAD, outside the repository. Use it for long work so parallel agents on one repo never step on each other. A folder that is not a git repository, or a name that already exists, is a clear error — an existing worktree is never reused or overwritten, and nothing is deleted when the agent finishes. The answer carries the path and the branch; unsaved changes in the origin are reported and do not travel."}
                },
                "required": ["prompt", "cwd"]
            }
        }),
        json!({
            "name": "agent_models",
            "description": "What this machine can run, before you start anything: the active connection, the named profiles, the direct providers with their models, and — when the person has a server configured — the providers and models that server has. A provider's `efforts`, when present, maps a model to the reasoning levels it admits (the words `agent_start`'s `effort` takes); it is absent where nobody knows, so do not guess a level from it. `models` is capped at 40 per provider and `more` says how many were left out; name a `provider` to get its whole list. No key and no token is in this answer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": {"type": "string", "description": "Absolute folder whose project files are read for providers and profiles. The home folder when absent."},
                    "provider": {"type": "string", "description": "One provider id: answer with its whole model list instead of the first 40 of each."}
                }
            }
        }),
        json!({
            "name": "agent_list",
            "description": "List every live and recent headless agent, one short line each: name, state, provider and model, spend, context used (with the model's window), what it is doing now, when it started and last moved, and the first line of where it ended. The whole report is not here: it comes with the stop from agent_wait, or in agent_read. Also says what the day has cost — the LOCAL day of the machine the host runs on, not the UTC day the timestamps are stamped in (spend_today_usd, null when the ledger could not be read, and spend_today_unpriced for the calls nobody could price) — and `now` (UTC, the clock every ts uses).",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "agent_read",
            "description": "Read an agent's messages and tool calls (short results), what it is doing right now, and `now` (UTC, the clock every `ts` uses). One page at a time: without `since`, its latest lines (`earlier` says how many come before); with `since`, the lines after that sequence number (`later` says how many remain; go on with `since: next_since`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "since": {"type": "integer", "description": "Sequence number of the last line you already read."},
                    "limit": {"type": "integer", "description": "Lines per page: 40 by default, at most 400."}
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "agent_wait",
            "description": "Wait until an agent stops and return the stop event (finished with its report, permission, question, context_full, budget, error, stopped or crashed; the instructions say what to do with each). Call it right after agent_start without timeout_ms: past two minutes Claude Code moves it to the background, you keep working, and the stop reaches you as the call's result. Stops come one per call, oldest first, and each one once: a stop that happened before this call is returned too, and one queued behind it waits for the next call. A permission you already answered with agent_reply does not come back. No call lasts more than 55 minutes, so the caller's one-hour prompt cache stays warm: it then returns {\"timed_out\": true, \"agent_stopped\": false, \"still\": …}, which is not a failure; call agent_wait again the same way. The same answer comes when a timeout_ms you passed runs out.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "names": {"type": "array", "items": {"type": "string"}, "description": "Agents to wait for; empty or absent means any."},
                    "timeout_ms": {"type": "integer", "description": "Leave it out to wait for the stop itself (the normal use). Pass one only to check briefly and come back."}
                }
            }
        }),
        json!({
            "name": "agent_reply",
            "description": "Answer a pending permission or question. `id` comes from the permission or question stop. decision is allow, deny or answer; deny may carry a reason (the agent reads it), answer carries the text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "id": {"type": "string"},
                    "decision": {"type": "string", "enum": ["allow", "deny", "answer"]},
                    "reason": {"type": "string"},
                    "answer": {"type": "string"}
                },
                "required": ["name", "id", "decision"]
            }
        }),
        json!({
            "name": "agent_send",
            "description": "Write to an agent and learn where the message went (`delivery`): `between_tools` — it is working and reads this at its next tool boundary, with nothing in flight cut; `interrupted` — you asked, so the call or the command running now was cut and the agent goes on with your message; `new_turn` — it was not working (stopped, error, context_full, finished) and a new turn starts with this on the same session. Pass `mode` to change the permission mode of an agent that is already running: the same words agent_start takes, in force for a stopped agent's next turn and from the next tool for one that is working. Leave `interrupt` out unless the work really must change now: a message is a change of what comes next, not a reason to kill the command that is running.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "message": {"type": "string"},
                    "interrupt": {"type": "boolean", "description": "Cut the provider call or the command running right now and go on with this message. Default false: the message waits for the next tool boundary and nothing is cut."},
                    "mode": {"type": "string", "enum": ["ask", "edit", "auto", "yolo", "plan"], "description": "The permission mode from now on, the same words agent_start takes. A stopped agent's next turn runs in it; a working one is judged in it from its next tool. What is always denied (git push, generations, the guardrails) stays denied in every mode."}
                },
                "required": ["name", "message"]
            }
        }),
        json!({
            "name": "agent_stop",
            "description": "Stop an agent now, including the command it is running. Its session stays and can be resumed with agent_send.",
            "inputSchema": {
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"]
            }
        }),
        json!({
            "name": "agent_rename",
            "description": "Give an agent another name, the same rename the TUI offers for its own. The name is cleaned the way member names are (trimmed, lowercase, dashes between words, at most 24 characters) and the answer carries the name it really took. A name another agent already has is refused (`name_taken`) rather than suffixed. Its session, history, children and spend do not move.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "The name it answers to now."},
                    "new_name": {"type": "string", "description": "The name to give it."}
                },
                "required": ["name", "new_name"]
            }
        }),
    ]
}

/// The MCP face is CLI-shaped too: `blazer mcp` is the only entry point.

/// One line on the agents a wait is for: each one's state and what it is
/// doing. Shown as progress in `/tasks` and with a timed-out wait.
async fn waiting_for(paths: &RuntimePaths, names: &[String]) -> String {
    let Ok(Response::Agents { agents, .. }) = host::request(paths, &Request::List).await else {
        return tx!(
            "waiting for an agent to stop",
            "esperando a que pare un agente"
        );
    };
    let lines: Vec<String> = agents
        .iter()
        .filter(|agent| names.is_empty() || names.contains(&agent.name))
        .filter(|agent| {
            matches!(
                agent.status.as_str(),
                "queued" | "running" | "waiting_permission" | "waiting_question"
            )
        })
        .map(|agent| match &agent.current {
            Some(current) => format!("{}: {} ({})", agent.name, agent.status, current),
            None => format!("{}: {}", agent.name, agent.status),
        })
        .collect();
    if lines.is_empty() {
        tx!(
            "waiting for an agent to stop",
            "esperando a que pare un agente"
        )
    } else {
        lines.join(" · ")
    }
}

/// Lines `agent_read` answers when the caller does not say.
const READ_PAGE: usize = 40;
const READ_PAGE_MAX: usize = 400;

/// One page of an agent's trace.
struct ReadPage {
    events: Vec<TraceRecord>,
    /// Lines before this page that it leaves out.
    earlier: usize,
    /// Lines after this page: read them with `since = next_since`.
    later: usize,
    next_since: Option<u64>,
}

/// `events` are the lines after `since` (all of them when it is `None`).
/// Without `since` the caller wants to know where the agent is, so the page is
/// the latest lines; with it, the caller is reading forward from there.
fn read_page(mut events: Vec<TraceRecord>, since: Option<u64>, limit: usize) -> ReadPage {
    let total = events.len();
    if total <= limit {
        let next_since = events.last().map(|record| record.seq);
        return ReadPage {
            events,
            earlier: 0,
            later: 0,
            next_since,
        };
    }
    if since.is_none() {
        let earlier = total - limit;
        let events = events.split_off(earlier);
        let next_since = events.last().map(|record| record.seq);
        ReadPage {
            events,
            earlier,
            later: 0,
            next_since,
        }
    } else {
        events.truncate(limit);
        let next_since = events.last().map(|record| record.seq);
        ReadPage {
            events,
            earlier: 0,
            later: total - limit,
            next_since,
        }
    }
}

/// The `agent_list` answer. What the day costs travels with every call: a
/// caller that reads `null` there knows the ledger could not be read, which is
/// not the same as a day that cost nothing. `spend_today_unpriced` counts the
/// calls nobody could price — they are not in the total, so a nonzero count
/// means the real figure is higher. The day is the LOCAL one of the machine
/// the host runs on (encargo 277), not the UTC day the timestamps use.
///
/// Each agent is one short line, never its report: five agents carrying their
/// whole reports answered 122 KB, more than a tool call can hold (18-11). The
/// report itself comes with the stop from `agent_wait`, or from `agent_read`.
fn agent_list_answer(
    agents: Vec<crate::agents_proto::AgentSummary>,
    max_concurrent: usize,
    spend_today_usd: Option<f64>,
    spend_today_unpriced: u64,
) -> String {
    let listed: Vec<Value> = agents.iter().map(list_line).collect();
    json!({
        "now": now_utc(),
        "agents": listed,
        "max_concurrent": max_concurrent,
        "spend_today_usd": spend_today_usd,
        "spend_today_unpriced": spend_today_unpriced,
    })
    .to_string()
}

/// One agent as `agent_list` shows it: where it stands, not what it said.
fn list_line(agent: &crate::agents_proto::AgentSummary) -> Value {
    let mut line = json!({
        "name": agent.name,
        "status": agent.status,
        "provider": agent.provider,
        "model": agent.model,
        // The permission mode in force right now: `mode` changed with
        // `agent_send` is what the next tool is judged by, so the list says it
        // instead of the one it was born with.
        "mode": agent.mode,
        "cost_usd": agent.cost_usd,
        "context_tokens": agent.context_tokens,
        "context_window": agent.context_window,
        "current": agent.current,
        "started_at": agent.started_at,
        "updated_at": agent.updated_at,
        // Only a stopped agent has an ending. A live one may still carry the
        // report of its previous turn, which is not where this one is going.
        "ending": if agent_is_live(&agent.status) {
            Value::Null
        } else {
            agent
                .report
                .as_ref()
                .and_then(|report| ending_line(&report.response))
                .map(Value::String)
                .unwrap_or(Value::Null)
        },
    });
    // Encargo 272: the worktree path stays in the listing so it is not
    // forgotten; nothing deletes it automatically.
    if let Some(worktree) = &agent.worktree {
        line["worktree"] = json!({
            "path": worktree.path,
            "branch": worktree.branch,
        });
    }
    line
}

/// Whether the agent is doing something right now, as opposed to having
/// stopped (the statuses the protocol documents as live).
fn agent_is_live(status: &str) -> bool {
    matches!(
        status,
        "queued" | "running" | "waiting_permission" | "waiting_question"
    )
}

/// How much of a report's first line the list shows.
const ENDING_MAX: usize = 200;

/// The first line of a report, cut at [`ENDING_MAX`] characters: enough to
/// know how it ended without carrying the report. `None` when there is
/// nothing worth showing.
fn ending_line(response: &str) -> Option<String> {
    let first = response.lines().map(str::trim).find(|line| !line.is_empty())?;
    if first.chars().count() <= ENDING_MAX {
        return Some(first.to_string());
    }
    let mut cut: String = first.chars().take(ENDING_MAX - 1).collect();
    cut.push('…');
    Some(cut)
}

/// The host's timestamps are UTC. Saying what time it is now, in the same
/// clock, lets the caller tell a quiet agent from a stuck one: a session read
/// 21:19 UTC as local time and took a finished agent for one hung an hour.
fn now_utc() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    /// A handler with one slow method, to see what the server does around it.
    async fn slow_or_fast(
        message: Value,
        _outbox: Outbox,
        _closing: tokio_util::sync::CancellationToken,
    ) -> Option<Value> {
        let id = message.get("id").cloned()?;
        if message["method"] == "slow" {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }
        Some(json!({"jsonrpc": "2.0", "id": id, "result": message["method"]}))
    }

    /// A handler shaped like `agent_wait`: it waits for something that may
    /// never come, and when the server closes it answers with its cut.
    async fn waits_or_cuts(
        message: Value,
        _outbox: Outbox,
        closing: tokio_util::sync::CancellationToken,
    ) -> Option<Value> {
        let id = message.get("id").cloned()?;
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(3600)) => {}
            _ = closing.cancelled() => {}
        }
        Some(json!({"jsonrpc": "2.0", "id": id, "result": {"cut": true}}))
    }

    async fn next_line(lines: &mut tokio::io::Lines<tokio::io::BufReader<tokio::io::DuplexStream>>) -> Value {
        let line = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
            .await
            .expect("an answer in time")
            .unwrap()
            .expect("a line");
        serde_json::from_str(&line).unwrap()
    }

    /// `agent_wait` blocks until an agent stops, which can be hours. Claude
    /// Code moves such a call to the background and keeps calling the server,
    /// so a waiting call must not hold up the rest (16-11).
    #[tokio::test]
    async fn a_slow_call_does_not_hold_up_the_next_one() {
        let (mut client_in, server_in) = tokio::io::duplex(4096);
        let (server_out, client_out) = tokio::io::duplex(4096);
        let server = tokio::spawn(serve(tokio::io::BufReader::new(server_in), server_out, slow_or_fast));
        let mut lines = tokio::io::BufReader::new(client_out).lines();
        client_in.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"slow\"}\n").await.unwrap();
        client_in.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"fast\"}\n").await.unwrap();

        assert_eq!(next_line(&mut lines).await["id"], 2, "the fast call answers first");
        assert_eq!(next_line(&mut lines).await["id"], 1);
        drop(client_in);
        let _ = server.await;
    }

    /// Stopping the background task cancels the call: no answer comes back.
    #[tokio::test]
    async fn a_cancelled_call_gets_no_answer() {
        let (mut client_in, server_in) = tokio::io::duplex(4096);
        let (server_out, client_out) = tokio::io::duplex(4096);
        let server = tokio::spawn(serve(tokio::io::BufReader::new(server_in), server_out, slow_or_fast));
        let mut lines = tokio::io::BufReader::new(client_out).lines();
        client_in.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"slow\"}\n").await.unwrap();
        client_in
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1}}\n")
            .await
            .unwrap();
        client_in.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"fast\"}\n").await.unwrap();

        assert_eq!(next_line(&mut lines).await["id"], 2);
        let late = tokio::time::timeout(std::time::Duration::from_millis(700), lines.next_line()).await;
        assert!(
            !matches!(late, Ok(Ok(Some(_)))),
            "the cancelled call must not answer: {late:?}"
        );
        drop(client_in);
        let _ = server.await;
    }

    /// 18-11: `printf '<request>' | blazer mcp` answered nothing. Closing
    /// stdin dropped every call still running, so a client that sends and
    /// closes lost its answer. The calls finish and their answers are written
    /// before the server exits.
    #[tokio::test]
    async fn a_call_still_running_when_stdin_closes_still_answers() {
        use tokio::io::AsyncReadExt;

        let (mut client_in, server_in) = tokio::io::duplex(4096);
        let (server_out, mut client_out) = tokio::io::duplex(4096);
        let server = tokio::spawn(serve(
            tokio::io::BufReader::new(server_in),
            server_out,
            slow_or_fast,
        ));
        client_in
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"slow\"}\n")
            .await
            .unwrap();
        // The whole point: send and close the pipe.
        client_in.shutdown().await.unwrap();

        let mut text = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client_out.read_to_string(&mut text),
        )
        .await
        .expect("the answer arrives after the input closed")
        .unwrap();
        server.await.unwrap().unwrap();
        let answer: Value = serde_json::from_str(text.trim()).expect("one answer line");
        assert_eq!(answer["id"], 1);
        assert_eq!(answer["result"], "slow");
    }

    /// A long wait is cut when the server closes — with its usual answer, not
    /// by hanging for the hour — so the process exits and the client that
    /// closed the pipe still gets a line.
    #[tokio::test]
    async fn a_wait_is_cut_and_answered_when_stdin_closes() {
        use tokio::io::AsyncReadExt;

        let (mut client_in, server_in) = tokio::io::duplex(4096);
        let (server_out, mut client_out) = tokio::io::duplex(4096);
        let server = tokio::spawn(serve(
            tokio::io::BufReader::new(server_in),
            server_out,
            waits_or_cuts,
        ));
        client_in
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"agent_wait\"}\n")
            .await
            .unwrap();
        client_in.shutdown().await.unwrap();

        let mut text = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client_out.read_to_string(&mut text),
        )
        .await
        .expect("the wait is cut instead of lasting the hour")
        .unwrap();
        server.await.unwrap().unwrap();
        let answer: Value = serde_json::from_str(text.trim()).expect("one answer line");
        assert_eq!(answer["id"], 7);
        assert_eq!(answer["result"]["cut"], true);
    }

    /// Claude Code aborts a stdio call that says nothing for 30 minutes; a
    /// progress notification resets that clock and shows in `/tasks`.
    #[tokio::test]
    async fn while_waiting_the_caller_hears_progress() {
        let (outbox, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let token = json!("tok-1");
        let result = with_progress(
            async {
                tokio::time::sleep(std::time::Duration::from_millis(230)).await;
                7
            },
            Some(token.clone()),
            std::time::Duration::from_millis(50),
            outbox,
            || async { "esperando a fix: corriendo los tests".to_string() },
        )
        .await;
        assert_eq!(result, 7);
        let mut seen = Vec::new();
        while let Ok(message) = sent.try_recv() {
            seen.push(message);
        }
        assert!(seen.len() >= 2, "progress every tick: {seen:?}");
        assert_eq!(seen[0]["method"], "notifications/progress");
        assert_eq!(seen[0]["params"]["progressToken"], token);
        assert!(seen[0]["params"]["message"].as_str().unwrap().contains("fix"));
        assert!(seen[1]["params"]["progress"].as_f64() > seen[0]["params"]["progress"].as_f64());

        // No token: nothing is sent.
        let (outbox, mut sent) = tokio::sync::mpsc::unbounded_channel();
        with_progress(
            tokio::time::sleep(std::time::Duration::from_millis(120)),
            None,
            std::time::Duration::from_millis(30),
            outbox,
            || async { String::new() },
        )
        .await;
        assert!(sent.try_recv().is_err());
    }

    /// No wait lasts an hour: the caller's prompt cache lives one hour, and a
    /// session left waiting longer pays its whole context again (17-11).
    /// Without a progress token it answers even sooner, before Claude Code's
    /// 30-minute idle cut.
    #[test]
    fn no_wait_outlives_the_callers_prompt_cache() {
        assert_eq!(wait_limit(None, true), Some(CACHE_SAFE_WAIT_MS));
        assert!(CACHE_SAFE_WAIT_MS < 60 * 60 * 1000);
        assert_eq!(wait_limit(None, false), Some(UNHEARD_WAIT_MS));
        assert!(UNHEARD_WAIT_MS < 30 * 60 * 1000);
        assert_eq!(wait_limit(Some(5_000), true), Some(5_000));
        assert_eq!(wait_limit(Some(5_000), false), Some(5_000));
        assert_eq!(wait_limit(Some(3 * 60 * 60 * 1000), true), Some(CACHE_SAFE_WAIT_MS));
    }

    /// A wait cut by the time limit says plainly that the agent has not
    /// stopped, and that the thing to do is wait again.
    #[test]
    fn a_timed_out_wait_says_the_agent_is_still_going() {
        let answer = timed_out_answer("a: ejecutando".into());
        assert_eq!(answer["timed_out"], true);
        assert_eq!(answer["agent_stopped"], false);
        assert!(answer["next"].as_str().unwrap().contains("agent_wait"));
        assert_eq!(answer["still"], "a: ejecutando");
    }

    /// A wait cut because the server's input closed says why, and still says
    /// the agent has not stopped: nothing failed, there is just nobody left to
    /// read a stop.
    #[test]
    fn a_wait_cut_by_the_server_closing_says_the_agent_is_still_going() {
        let answer = closing_answer();
        assert_eq!(answer["timed_out"], true);
        assert_eq!(answer["agent_stopped"], false);
        assert_eq!(answer["closing"], true);
        assert!(
            answer["still"].as_str().unwrap().contains("input closed"),
            "{answer}"
        );
    }

    /// `Response::Agents` has carried what the day costs since the ledger
    /// landed, and the MCP face threw it away. It comes out always, empty list
    /// included: `0` when the day cost nothing, `null` only when the ledger
    /// could not be read (an unpriced call is a hole in the total, so its
    /// count travels next to it).
    #[test]
    fn agent_list_says_what_the_day_has_cost_even_with_nothing_to_list() {
        let empty: Value =
            serde_json::from_str(&agent_list_answer(Vec::new(), 3, Some(0.0), 0)).unwrap();
        assert_eq!(empty["agents"], json!([]));
        assert_eq!(empty["max_concurrent"], json!(3));
        assert_eq!(empty["spend_today_usd"], json!(0.0));
        assert_eq!(empty["spend_today_unpriced"], json!(0));

        let spent: Value =
            serde_json::from_str(&agent_list_answer(Vec::new(), 1, Some(1.25), 2)).unwrap();
        assert_eq!(spent["spend_today_usd"], json!(1.25));
        assert_eq!(spent["spend_today_unpriced"], json!(2));

        let unreadable: Value =
            serde_json::from_str(&agent_list_answer(Vec::new(), 0, None, 0)).unwrap();
        assert!(unreadable["spend_today_usd"].is_null(), "{unreadable}");
    }

    fn record(seq: u64) -> TraceRecord {
        TraceRecord {
            agent: "a".into(),
            seq,
            ts: "2026-11-16T00:00:00Z".into(),
            kind: "text".into(),
            tool: None,
            text: format!("línea {seq}"),
        }
    }

    /// A finished agent as `list` sees it, carrying the report that used to
    /// travel whole: five such agents answered 122 KB, more than a tool call
    /// can carry (18-11).
    fn finished_agent(name: &str, report: &str) -> crate::agents_proto::AgentSummary {
        crate::agents_proto::AgentSummary {
            worktree: None,
            name: name.into(),
            session_id: format!("sesión-{name}"),
            status: "finished".into(),
            model: Some("deepseek-v4.1-flash".into()),
            provider: Some("opencode-go".into()),
            cwd: "/home/user/proyectos/blazer".into(),
            mode: "auto".into(),
            origin: "mcp".into(),
            started_at: "2026-11-18T09:00:00Z".into(),
            updated_at: "2026-11-18T09:41:12Z".into(),
            current: None,
            cost_usd: Some(0.7345),
            input_tokens: 128_400,
            output_tokens: 9_120,
            context_tokens: 74_210,
            context_window: Some(200_000),
            profile: None,
            connection: Some("direct".into()),
            queued: false,
            pending: None,
            report: Some(crate::agents_proto::RunReport {
                worktree: None,
                response: report.into(),
                changed_files: (0..60)
                    .map(|n| format!("crates/blazer-client/src/fichero-{n}.rs"))
                    .collect(),
                diff_stat: Some("60 files changed, 2100 insertions(+), 300 deletions(-)".into()),
                ..Default::default()
            }),
            children: Vec::new(),
            focused: false,
            ext: None,
            quota_remaining: None,
            quota_resets_at: None,
            title: None,
        }
    }

    /// The list says where every agent stands, not what it did: the report
    /// belongs to `agent_read` and `agent_wait`.
    #[test]
    fn agent_list_stays_small_even_when_every_agent_left_a_long_report() {
        let long = format!(
            "Resumen corto: hecho.\n{}",
            "Cuerpo del informe que no debe viajar en la lista.\n".repeat(800)
        );
        let agents: Vec<_> = ["fix-auth", "tests-loops", "mcp-listo", "deck", "docs"]
            .iter()
            .map(|name| finished_agent(name, &long))
            .collect();
        let text = agent_list_answer(agents, 3, Some(2.5), 0);
        assert!(
            text.len() < 1_500 * 5,
            "five agents answered {} characters: the list is carrying the reports",
            text.len()
        );
        assert!(!text.contains("Cuerpo del informe"), "the report body stayed in the list");
        assert!(!text.contains("changed_files"), "the report stayed in the list");

        let answer: Value = serde_json::from_str(&text).unwrap();
        let listed = &answer["agents"][0];
        assert_eq!(listed["name"], "fix-auth");
        assert_eq!(listed["status"], "finished");
        assert_eq!(listed["provider"], "opencode-go");
        assert_eq!(listed["model"], "deepseek-v4.1-flash");
        assert_eq!(listed["cost_usd"], 0.7345);
        assert_eq!(listed["context_tokens"], 74_210);
        assert_eq!(listed["context_window"], 200_000);
        assert_eq!(listed["started_at"], "2026-11-18T09:00:00Z");
        assert_eq!(listed["updated_at"], "2026-11-18T09:41:12Z");
        assert_eq!(listed["ending"], "Resumen corto: hecho.");
        // Lote 232, punto 3: the mode in force travels with the line, because a
        // launcher can change it with `agent_send` and the next tool is judged
        // by what it reads here.
        assert_eq!(listed["mode"], "auto");
        assert_eq!(answer["spend_today_usd"], 2.5);
        assert_eq!(answer["spend_today_unpriced"], 0);
        assert!(answer["now"].is_string());
    }

    /// The size the encargo asks to hold with a full house: twenty agents,
    /// every one of them carrying a long report. The list is a status board,
    /// not a report reader, so it must stay under a cap a tool call can hold
    /// with room to spare — 24 KB, about 1.2 KB per row. A row carries a name,
    /// a state, a model, a spend, a context and one trimmed line of ending
    /// (200 chars at most), so 1.2 KB is generous: anything close to it means
    /// a report slipped back in. Before `list_line` (18-11) five agents
    /// answered 122 KB; twenty would have answered near half a megabyte.
    #[test]
    fn twenty_agents_with_long_reports_still_fit_one_short_line_each() {
        const LIST_MAX_BYTES: usize = 24 * 1024;
        let long = format!(
            "Resumen corto: hecho.\n{}",
            "Cuerpo del informe que no debe viajar en la lista.\n".repeat(800)
        );
        let agents: Vec<_> = (0..20)
            .map(|n| finished_agent(&format!("agente-{n:02}"), &long))
            .collect();
        let text = agent_list_answer(agents, 4, Some(9.75), 1);
        assert!(
            text.len() < LIST_MAX_BYTES,
            "twenty agents answered {} characters, over the {} byte cap: the list is carrying the reports",
            text.len(),
            LIST_MAX_BYTES
        );
        assert!(!text.contains("Cuerpo del informe"), "the report body stayed in the list");
        let answer: Value = serde_json::from_str(&text).unwrap();
        let listed = answer["agents"].as_array().expect("the agents");
        assert_eq!(listed.len(), 20, "every agent gets its row");
        for (n, row) in listed.iter().enumerate() {
            assert_eq!(row["name"], format!("agente-{n:02}"));
            assert_eq!(row["ending"], "Resumen corto: hecho.");
            assert!(row.get("report").is_none(), "a row is not a report: {row}");
        }
    }

    /// The short line of the end: the report's first line, cut so one runaway
    /// paragraph cannot grow the list again.
    #[test]
    fn the_ending_line_is_the_reports_first_line_and_never_long() {
        assert_eq!(ending_line("\n\n  Hecho: 3 ficheros.\nMás detalle."), Some("Hecho: 3 ficheros.".into()));
        let long = "a".repeat(400);
        let cut = ending_line(&long).expect("a line");
        assert!(cut.chars().count() <= ENDING_MAX, "{cut}");
        assert!(cut.ends_with('…'), "{cut}");
        assert!(ending_line("   \n\n").is_none());
        assert!(ending_line("").is_none());
    }

    /// A working agent says what it is doing, and a stopped one without a
    /// report says nothing rather than an empty line.
    #[test]
    fn a_working_agent_says_what_it_is_doing_now() {
        let mut agent = finished_agent("corriendo", "Resumen del turno anterior.");
        agent.status = "running".into();
        agent.current = Some("corriendo los tests del MCP".into());
        let answer: Value =
            serde_json::from_str(&agent_list_answer(vec![agent], 1, Some(0.0), 0)).unwrap();
        assert_eq!(answer["agents"][0]["current"], "corriendo los tests del MCP");
        assert!(
            answer["agents"][0]["ending"].is_null(),
            "an agent that has not stopped has no ending: {answer}"
        );

        // An agent waiting for an answer is still going, and its report from
        // the previous turn is not where this one ended.
        let mut waiting = finished_agent("esperando", "Resumen del turno anterior.");
        waiting.status = "waiting_permission".into();
        let answer: Value =
            serde_json::from_str(&agent_list_answer(vec![waiting], 1, Some(0.0), 0)).unwrap();
        assert!(answer["agents"][0]["ending"].is_null(), "{answer}");

        // A stopped agent does show it.
        let stopped = finished_agent("parado", "Resumen del turno anterior.");
        let answer: Value =
            serde_json::from_str(&agent_list_answer(vec![stopped], 1, Some(0.0), 0)).unwrap();
        assert_eq!(answer["agents"][0]["ending"], "Resumen del turno anterior.");
    }

    /// The report left the list, not the protocol: `agent_read` answers the
    /// agent itself and `agent_wait` the stop, and both still carry it.
    #[test]
    fn the_report_still_comes_out_of_agent_read_and_agent_wait() {
        let agent = finished_agent("informe", "Hecho: 3 ficheros.\nDetalle largo");
        let read = serde_json::to_value(&agent).unwrap();
        assert_eq!(
            read["report"]["response"],
            "Hecho: 3 ficheros.\nDetalle largo"
        );
        assert_eq!(read["report"]["changed_files"].as_array().unwrap().len(), 60);

        let listed = list_line(&agent);
        assert!(listed.get("report").is_none(), "{listed}");
    }

    /// `agent_read` with `since=0` answered 150 KB on one line and the tool
    /// spilled it to a file (Fenix Deck, 15-11). Without `since` it shows the
    /// latest page; with `since` it pages forward from there.
    #[test]
    fn agent_read_answers_one_page_at_a_time() {
        let all: Vec<TraceRecord> = (1..=100).map(record).collect();

        let latest = read_page(all.clone(), None, 10);
        let seqs: Vec<u64> = latest.events.iter().map(|record| record.seq).collect();
        assert_eq!(seqs, (91..=100).collect::<Vec<_>>());
        assert_eq!(latest.earlier, 90);
        assert_eq!(latest.later, 0);

        let after: Vec<TraceRecord> = all.into_iter().filter(|record| record.seq > 20).collect();
        let forward = read_page(after, Some(20), 10);
        let seqs: Vec<u64> = forward.events.iter().map(|record| record.seq).collect();
        assert_eq!(seqs, (21..=30).collect::<Vec<_>>());
        assert_eq!(forward.later, 70);
        assert_eq!(forward.next_since, Some(30));
    }

    /// `agent_start` can say how hard to think, in the words `/effort` uses,
    /// and points at `agent_models` for the levels a model admits. A closed
    /// list, never a free-text box: a level the provider does not know is its
    /// own 400, hours from whoever typed it.
    #[test]
    fn agent_start_carries_the_effort_and_says_where_to_learn_the_levels() {
        let tools = tool_definitions();
        let start = tools
            .iter()
            .find(|tool| tool["name"] == "agent_start")
            .expect("agent_start is one of the tools");
        let effort = &start["inputSchema"]["properties"]["effort"];
        assert_eq!(effort["type"], "string");
        assert_eq!(
            effort["enum"],
            json!(["none", "minimal", "low", "medium", "high", "xhigh", "max"]),
            "the levels the TUI knows and nothing else"
        );
        let description = effort["description"]
            .as_str()
            .expect("the schema explains the field");
        assert!(
            description.contains("agent_models"),
            "it says where the levels each model admits are: {description}"
        );
        assert!(
            description.contains("auto"),
            "and that leaving it out, or saying auto, sends nothing: {description}"
        );
    }

    #[test]
    fn the_mcp_exposes_the_nine_tools_the_design_names() {
        let tools = tool_definitions();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "agent_start",
                "agent_models",
                "agent_list",
                "agent_read",
                "agent_wait",
                "agent_reply",
                "agent_send",
                "agent_stop",
                "agent_rename"
            ]
        );
        for tool in tools {
            assert!(tool.get("description").is_some());
            assert_eq!(tool["inputSchema"]["type"], "object");
        }
    }

    /// `agent_models` answers what this machine can run without going through
    /// the host: it is a question about files, not about agents.
    #[tokio::test]
    async fn agent_models_answers_what_this_machine_can_run() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("blazer-providers.json"),
            r#"{"providers":[{"id":"prueba","baseUrl":"http://127.0.0.1:9/v1","apiKey":"clave-que-no-sale","models":["m1","m2"]}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("blazer-client.toml"),
            "[connection]\nmode = \"direct\"\nprovider = \"prueba\"\nmodel_name = \"m1\"\n",
        )
        .unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("agentes"));

        let response = handle_message(
            &paths,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "agent_models",
                    "arguments": {"cwd": dir.path().to_string_lossy()},
                },
            }),
        )
        .await
        .expect("an answer");
        assert_eq!(response["result"]["isError"], false);
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("the report as text");
        let report: Value = serde_json::from_str(text).expect("the answer is JSON");
        assert_eq!(report["active"]["connection"], "direct");
        assert_eq!(report["active"]["provider"], "prueba");
        assert!(
            report["direct"]
                .as_array()
                .expect("a list of providers")
                .iter()
                .any(|provider| provider["id"] == "prueba"),
            "the configured provider is there: {report}"
        );
        assert!(!text.contains("clave-que-no-sale"));
    }

    #[tokio::test]
    async fn initialize_tells_the_caller_how_to_be_proactive() {
        let paths = RuntimePaths::in_dir(std::env::temp_dir().join("blazer-mcp-test"));
        let response = handle_message(
            &paths,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        )
        .await
        .expect("a response");
        let instructions = response["result"]["instructions"]
            .as_str()
            .unwrap_or_default();
        assert!(instructions.contains("agent_start"));
        // Being told is the MCP's own job (16-11): an agent_wait without a
        // timeout that the caller's harness moves to the background, so the
        // stop arrives as its result.
        assert!(instructions.contains("agent_wait"));
        // What this machine has comes first, and the connection is a choice.
        assert!(instructions.contains("agent_models"));
        assert!(instructions.contains("`connection` chooses"));
        // How hard it thinks is a choice too, and the levels a model admits
        // are in `agent_models`.
        assert!(instructions.contains("`effort`"));
        assert!(instructions.contains("web search"));
        assert!(instructions.contains("without `timeout_ms`"));
        assert!(instructions.contains("background"));
        // A shell recipe stays as the fallback for harnesses that never
        // background a tool call; it must END at the stop.
        assert!(instructions.contains("blazer agents watch <name> --once --jsonl"));
        assert!(!instructions.contains("| head"), "a piped watch never wakes anyone");
    }
}

#[cfg(test)]
mod language_tests {
    use super::*;

    #[test]
    fn a_missing_argument_goes_out_in_english_when_asked() {
        let error = blazer_common::lang::with_spanish(false, || {
            required(&json!({}), "name").unwrap_err()
        });
        assert_eq!(error.to_string(), "missing argument \"name\"");
    }
}
