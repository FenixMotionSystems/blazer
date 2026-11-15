//! `blazer mcp`: the seven agent tools over MCP stdio.
//!
//! A thin wrapper: every call becomes one request to the local host, exactly
//! like `blazer run` and `blazer agents`. Nothing about agents lives here, so
//! the MCP and the CLI cannot drift apart.

use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

use crate::agents_proto::{Request, Response};
use crate::host::{self, RuntimePaths};

const INSTRUCTIONS: &str = "Blazer agents run headless on this machine. Use agent_start to launch one in a repo with a model and a permission mode; the answer is its name. Use agent_list/agent_read to see what they are doing, agent_wait to block until one stops, agent_reply to answer a permission or question, agent_send to give more work, and agent_stop to stop one. A stop can be `finished` (with a report), `permission`, `question`, `context_full`, `budget`, `error`, `stopped` or `crashed`; none is lost. MCP only answers when asked, so for proactive work leave `blazer agents watch --jsonl` running in the background (one JSON line per stop) and let your process watcher wake you. Permission modes are ask, edit, auto, yolo and plan; auto is the default.";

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
            match host::request(paths, &Request::Show { name, since }).await? {
                Response::Agent { agent, events } => Ok(json!({
                    "agent": agent,
                    "events": events,
                })
                .to_string()),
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
            let timeout = args
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .map(std::time::Duration::from_millis);
            let mut stream = host::stream_request(
                paths,
                &Request::Watch {
                    names,
                    events: false,
                },
            )
            .await?;
            let wait = async {
                while let Ok(Some(response)) = host::next_response(&mut *stream).await {
                    if let Response::Event { event } = response {
                        return Some(event);
                    }
                }
                None
            };
            let event = match timeout {
                Some(timeout) => tokio::time::timeout(timeout, wait).await.ok().flatten(),
                None => wait.await,
            };
            match event {
                Some(event) => Ok(serde_json::to_string(&event)?),
                None => Ok(json!({"timed_out": true}).to_string()),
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
            "description": "Start a headless Blazer agent in a folder. Returns its name and session id. Permissions and questions wait for you (agent_reply). Always denied: git push, image/video generation, and anything the guardrails refuse.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": {"type": "string", "description": "What the agent must do."},
                    "cwd": {"type": "string", "description": "Folder it works in."},
                    "model": {"type": "string"},
                    "provider": {"type": "string"},
                    "mode": {"type": "string", "enum": ["ask", "edit", "auto", "yolo", "plan"], "description": "Permission mode; default auto."},
                    "profile": {"type": "string"},
                    "name": {"type": "string"},
                    "max_cost": {"type": "number"},
                    "max_steps": {"type": "integer"},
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
            "description": "Read what an agent has done since a sequence number (or from the start): messages, tool calls with short results, and what it is doing right now.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "since": {"type": "integer"}
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "agent_wait",
            "description": "Block until one agent stops and return the stop event (finished with its report, permission, question, context_full, budget, error, stopped or crashed). A stop that happened before this call is returned too.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "names": {"type": "array", "items": {"type": "string"}},
                    "timeout_ms": {"type": "integer"}
                }
            }
        }),
        json!({
            "name": "agent_reply",
            "description": "Answer a pending permission or question. decision is allow, deny or answer; deny may carry a reason and answer carries the text.",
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
            "description": "Write to an agent: a steer if it is working, or a new turn if it stopped.",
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
            "description": "Stop an agent. Its session stays and can be resumed with agent_send.",
            "inputSchema": {
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"]
            }
        }),
    ]
}

/// The MCP face is CLI-shaped too: `blazer mcp` is the only entry point.

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(instructions.contains("blazer agents watch --jsonl"));
    }
}
