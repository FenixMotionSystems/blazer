//! `blazer mcp`: the seven agent tools over MCP stdio.
//!
//! A thin wrapper: every call becomes one request to the local host, exactly
//! like `blazer run` and `blazer agents`. Nothing about agents lives here, so
//! the MCP and the CLI cannot drift apart.

use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

use crate::agents_proto::{Request, Response, TraceRecord};
use crate::host::{self, RuntimePaths};

/// What a calling agent (Claude Code, Codex, another Blazer) reads before it
/// uses these tools. Written for that reader: when to delegate, how to brief,
/// and what every stop means, so it never has to guess from a tool name.
const INSTRUCTIONS: &str = r#"Blazer runs coding agents headless on this machine. Each one works alone in one folder, with its own model, its own context window and its own budget, and stops with a report. Use one the way you would use a subagent of your own, when the work is bounded and long: implement a change with its tests, chase a bug through a module, refactor, write a document from the code. It costs you none of your own context or quota and can run for hours. Do not use one for a two-minute job, or for work that needs a decision only you or the person can make halfway through.

HOW IT GOES
1. agent_start with `prompt` and an absolute `cwd`. Pick the model with `profile` (a named profile from the person's Blazer config) or with `provider` + `model`; with neither, the person's active connection is used. Set `max_cost` (USD). It answers with the agent's real `name`: use that one, because a name already taken by a finished agent gets a suffix (`fix-2`).
2. Be told when it stops. MCP only answers when asked, so nothing reaches you by itself. The reliable way, right after agent_start: run `blazer agents watch <name> --once --jsonl` as a BACKGROUND command of your own harness (Claude Code: Bash with run_in_background). It prints the agent's next stop and exits, and your harness wakes you when a background command ends. Arm it again after you answer each stop. Never pipe a watch into `head`: the pipe only ends when the watch dies, so it never wakes you. If you would rather wait in the foreground, use agent_wait (`names`, `timeout_ms`): always pass a timeout (for example 600000, ten minutes) and call again on {"timed_out": true}. Use one of the two per agent, not both: each stop reaches whichever asks first, once. Stops come one at a time, oldest first, and none is lost; a permission you already answered does not come back. A permission or question left unanswered keeps the agent parked, doing nothing, until you reply.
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
agent_read shows its messages and tool calls a page at a time: its latest lines, or with `since` the lines after the last one you saw. Every `ts` is UTC; `now` in agent_list and agent_read is the same clock, so compare against it, not against your local time. agent_send to a working agent is a steer it reads at its next step; to a stopped agent it is a new turn. agent_list shows every agent with its state, spend and context. Up to a few run at once (`max_concurrent` in agent_list); the rest queue.

MODES (`mode`)
auto (default): approves everything except what is always denied. edit: file edits pass, commands ask. ask: every tool asks. plan: reads and plans, changes nothing. yolo: no questions at all. Always denied, in every mode and whatever you answer: `git push`, image and video generation, and what the safety guardrails refuse. Pushing is the person's call.

FOLDERS, GIT AND MACHINE
- Relative paths and commands without `cwd` resolve in the agent's own folder. Two agents editing the same repo at the same time will step on each other: give each its own git worktree.
- Commits it makes with its git tool carry `Co-Authored-By: Blazer <blazer@fenixmotionsystems.com>`. Pass `coauthor: false` for an agent whose commits must not carry it.
- Agents share this machine's CPU and memory with you. Parallel builds (cargo, webpack, test suites) can exhaust it: keep builds few, or serialize them.
- Every agent's session is saved; the person can open one in the interface with `blazer attach <name>`."#;

pub async fn run_cli() -> Result<i32> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let stdin = tokio::io::BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut stdout = tokio::io::stdout();
    let paths = RuntimePaths::default_runtime();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                write_json_line(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {"code": -32700, "message": format!("JSON inválido: {error}")}
                    }),
                )
                .await?;
                continue;
            }
        };
        if let Some(response) = handle_message(&paths, message).await {
            write_json_line(&mut stdout, &response).await?;
        }
    }
    Ok(0)
}

async fn write_json_line(stdout: &mut tokio::io::Stdout, value: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    stdout.write_all(&line).await?;
    stdout.flush().await?;
    Ok(())
}

/// One JSON-RPC message in, zero or one response out.
pub async fn handle_message(paths: &RuntimePaths, message: Value) -> Option<Value> {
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
            match call_tool(paths, &params).await {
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
        other => Err(format!("método MCP desconocido: {other}")),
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

async fn call_tool(paths: &RuntimePaths, params: &Value) -> Result<String> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("tools/call necesita `name`"))?;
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
                name: optional(&args, "name"),
                max_cost: args.get("max_cost").and_then(Value::as_f64),
                max_steps: args
                    .get("max_steps")
                    .and_then(Value::as_u64)
                    .map(|steps| steps as usize),
                origin: "mcp".into(),
                // The whole point of the MCP face: a permission waits for the
                // caller instead of being silently refused.
                wait_replies: true,
                // Absent means the environment's answer; `false` is an agent
                // whose commits carry no co-author line.
                coauthor: args
                    .get("coauthor")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            };
            match host::request(paths, &request).await? {
                Response::Started {
                    name,
                    session_id,
                    queued,
                } => Ok(json!({
                    "name": name,
                    "session_id": session_id,
                    "queued": queued,
                })
                .to_string()),
                Response::Error { message } => Err(anyhow::anyhow!(message)),
                other => Err(anyhow::anyhow!("respuesta inesperada: {other:?}")),
            }
        }
        "agent_list" => match host::request(paths, &Request::List).await? {
            Response::Agents {
                agents,
                max_concurrent,
            } => Ok(json!({
                "now": now_utc(),
                "agents": agents,
                "max_concurrent": max_concurrent,
            })
            .to_string()),
            Response::Error { message } => Err(anyhow::anyhow!(message)),
            other => Err(anyhow::anyhow!("respuesta inesperada: {other:?}")),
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
                Response::Error { message } => Err(anyhow::anyhow!(message)),
                other => Err(anyhow::anyhow!("respuesta inesperada: {other:?}")),
            }
        }
        "agent_wait" => {
            let names = args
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
            let timeout_ms = args.get("timeout_ms").and_then(Value::as_u64);
            match host::request(paths, &Request::NextStop { names, timeout_ms }).await? {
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
                Response::TimedOut => Ok(json!({"timed_out": true}).to_string()),
                Response::Error { message } => Err(anyhow::anyhow!(message)),
                other => Err(anyhow::anyhow!("respuesta inesperada: {other:?}")),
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
            };
            ack(paths, request).await
        }
        "agent_stop" => {
            let request = Request::Stop {
                name: required(&args, "name")?,
            };
            ack(paths, request).await
        }
        other => Err(anyhow::anyhow!("herramienta desconocida: {other}")),
    }
}

async fn ack(paths: &RuntimePaths, request: Request) -> Result<String> {
    match host::request(paths, &request).await? {
        Response::Ack | Response::Ok => Ok("ok".into()),
        Response::Error { message } => Err(anyhow::anyhow!(message)),
        other => Err(anyhow::anyhow!("respuesta inesperada: {other:?}")),
    }
}

fn required(args: &Value, key: &str) -> Result<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("falta el argumento «{key}»"))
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
                    "profile": {"type": "string", "description": "A named agent profile from the person's Blazer config ([agents.<name>]): its base agent, provider and model. The simplest way to pick a model."},
                    "name": {"type": "string", "description": "Short name to follow it by. Optional."},
                    "max_cost": {"type": "number", "description": "Spending cap in USD for the agent's whole life; it stops with `budget` when reached."},
                    "max_steps": {"type": "integer", "description": "Cap on model steps; it stops with `budget` when reached."},
                    "coauthor": {"type": "boolean", "description": "Whether the commits this agent makes carry `Co-Authored-By: Blazer <blazer@fenixmotionsystems.com>`. Default true; false is for agents whose commits must not be signed."}
                },
                "required": ["prompt", "cwd"]
            }
        }),
        json!({
            "name": "agent_list",
            "description": "List every live and recent headless agent: state, model, folder, spend, context and what it is doing now (or the queue).",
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
            "description": "Block until one agent stops and return the stop event (finished with its report, permission, question, context_full, budget, error, stopped or crashed; the instructions say what to do with each). Stops come one per call, oldest first, and each one once: a stop that happened before this call is returned too, and a second stop queued behind it waits for the next call, so looping loses nothing. A permission you already answered with agent_reply does not come back. Returns {\"timed_out\": true} when the timeout passes first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "names": {"type": "array", "items": {"type": "string"}, "description": "Agents to wait for; empty or absent means any."},
                    "timeout_ms": {"type": "integer", "description": "Always pass one (for example 600000) and loop: without it the call blocks until a stop, however long that takes."}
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
            "description": "Write to an agent: a steer it reads at its next step if it is working, or a new turn if it stopped (this is how context_full, error, stopped and crashed agents continue).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "message": {"type": "string"}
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
    ]
}

/// The MCP face is CLI-shaped too: `blazer mcp` is the only entry point.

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

/// The host's timestamps are UTC. Saying what time it is now, in the same
/// clock, lets the caller tell a quiet agent from a stuck one: a session read
/// 21:19 UTC as local time and took a finished agent for one hung an hour.
fn now_utc() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn the_mcp_exposes_the_seven_tools_the_design_names() {
        let tools = tool_definitions();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "agent_start",
                "agent_list",
                "agent_read",
                "agent_wait",
                "agent_reply",
                "agent_send",
                "agent_stop"
            ]
        );
        for tool in tools {
            assert!(tool.get("description").is_some());
            assert_eq!(tool["inputSchema"]["type"], "object");
        }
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
        // The wake-up recipe must END at the stop: a caller's harness only
        // wakes it when a background command finishes, and a bare `watch`
        // never does (seen 15-11: a Fenix Deck session never heard its agent
        // was waiting for a permission).
        assert!(instructions.contains("blazer agents watch <name> --once --jsonl"));
        assert!(!instructions.contains("| head"), "a piped watch never wakes anyone");
    }
}
