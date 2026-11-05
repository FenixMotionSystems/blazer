//! What must hold when an MCP misbehaves, driven against real processes: a
//! small shell script that speaks just enough of the protocol.

use crate::connection_manager::{McpConnectionManager, McpEvent, McpLimits, McpServerStatus};
use crate::types::McpServerConfig;
use blazer_core::agent::McpToolExecutor;
use blazer_core::hooks::AgentHook;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// Answers the handshake, `tools/list` and `ping`. Runs `$ON_CALL` for each
/// `tools/call`, with `$id` set to the request's id.
fn stand_in_server(on_call: &str) -> String {
    format!(
        r#"
answer() {{ printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$1" "$2"; }}
while read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":([0-9]+).*/\1/p')
  case "$line" in
    *'"initialize"'*) answer "$id" '{{"protocolVersion":"2024-11-05","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"stand-in","version":"1"}}}}' ;;
    *'tools/list'*) answer "$id" '{{"tools":[{{"name":"echo","description":"Says hi","inputSchema":{{"type":"object"}}}}]}}' ;;
    *'tools/call'*) {on_call} ;;
    *'"ping"'*) answer "$id" '{{}}' ;;
  esac
done
"#
    )
}

const ANSWERS_THE_CALL: &str =
    r#"answer "$id" '{"content":[{"type":"text","text":"hi"}],"isError":false}'"#;

fn script_config(name: &str, script: String) -> (String, McpServerConfig) {
    (
        name.to_string(),
        McpServerConfig {
            name: name.to_string(),
            server_type: "stdio".to_string(),
            url: None,
            command: Some("sh".to_string()),
            args: vec!["-c".to_string(), script],
            env: HashMap::new(),
            tool_timeout_secs: None,
        },
    )
}

/// Short enough that giving up happens within a test.
fn quick_limits() -> McpLimits {
    McpLimits {
        connect: Duration::from_millis(500),
        ping: Duration::from_millis(300),
        tool_call: Duration::from_millis(300),
        foreground: Duration::from_secs(30),
        recovery_delays: vec![Duration::from_millis(20); 2],
    }
}

fn quick_manager(servers: Vec<(String, McpServerConfig)>) -> McpConnectionManager {
    McpConnectionManager::with_limits(servers.into_iter().collect(), quick_limits())
}

async fn next_event(events: &mut broadcast::Receiver<McpEvent>) -> McpEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("no event came")
        .expect("the event channel closed")
}

fn is_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// A server that puts its own pid, and its child's, in `pid_file`.
fn records_pids(pid_file: &std::path::Path) -> String {
    let path = pid_file.display();
    format!(
        "sleep 600 & echo \"$$ $!\" > {path}; {}",
        stand_in_server(ANSWERS_THE_CALL)
    )
}

async fn read_pids(pid_file: &std::path::Path) -> Vec<i32> {
    wait_for("the pid file", Duration::from_secs(3), || pid_file.exists()).await;
    let mut pids = Vec::new();
    for _ in 0..50 {
        pids = std::fs::read_to_string(pid_file)
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|pid| pid.parse().ok())
            .collect();
        if pids.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(pids.len(), 2, "{pids:?}");
    pids
}

fn temp_pid_file(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("blazer-mcp-{tag}-{}", uuid_like()))
}

fn uuid_like() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn manager(servers: Vec<(String, McpServerConfig)>) -> McpConnectionManager {
    McpConnectionManager::new(servers.into_iter().collect())
}

async fn wait_for(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < limit, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn is_connected(mgr: &McpConnectionManager, name: &str) -> bool {
    matches!(
        mgr.server_status(name),
        Some(McpServerStatus::Connected { .. })
    )
}

/// Nobody read the server's stderr, so past the pipe's 64 KiB the server sat
/// blocked on a write and every call hung. Chatty logging is normal for an MCP.
#[tokio::test]
async fn a_server_that_logs_a_lot_keeps_answering() {
    let flood = format!(r#"head -c 300000 /dev/zero | tr '\0' 'x' >&2; {ANSWERS_THE_CALL}"#);
    let mgr = manager(vec![script_config("chatty", stand_in_server(&flood))]);
    mgr.connect("chatty").await.unwrap();

    let answer = tokio::time::timeout(
        Duration::from_secs(5),
        mgr.call_mcp_tool("chatty", "echo", serde_json::json!({})),
    )
    .await
    .expect("the server stalled writing to a stderr nobody reads");
    assert_eq!(answer.unwrap(), "hi");
}

/// One server that never says hello must not keep the others from connecting.
#[tokio::test]
async fn a_server_that_never_answers_does_not_hold_up_the_others() {
    let mgr = std::sync::Arc::new(manager(vec![
        script_config("mute-a", "sleep 600".to_string()),
        script_config("mute-b", "sleep 600".to_string()),
        script_config("mute-c", "sleep 600".to_string()),
        script_config("good", stand_in_server(ANSWERS_THE_CALL)),
    ]));
    let connecting = mgr.clone();
    let task = tokio::spawn(async move { connecting.connect_all().await });

    wait_for(
        "the healthy server to connect",
        Duration::from_secs(3),
        || is_connected(&mgr, "good"),
    )
    .await;
    task.abort();
}

/// The handle of a finished recovery stayed on the list, and a handle on the
/// list meant "already recovering": the first recovery was the last one.
#[tokio::test]
async fn a_server_can_recover_more_than_once() {
    let mgr = manager(vec![script_config(
        "phoenix",
        stand_in_server(ANSWERS_THE_CALL),
    )]);
    mgr.connect("phoenix").await.unwrap();

    for round in 1..=2 {
        let client = mgr.client("phoenix").expect("connected");
        client.transport().close().await.unwrap();
        wait_for(&format!("recovery {round}"), Duration::from_secs(8), || {
            mgr.client("phoenix")
                .is_some_and(|fresh| !std::sync::Arc::ptr_eq(&fresh, &client))
        })
        .await;
    }
}

/// Nobody has to call it for a death to be noticed, announced and recovered.
#[tokio::test]
async fn a_death_is_noticed_and_announced_without_any_call() {
    let mgr = quick_manager(vec![script_config(
        "phoenix",
        stand_in_server(ANSWERS_THE_CALL),
    )]);
    let mut events = mgr.subscribe();
    mgr.connect("phoenix").await.unwrap();

    mgr.client("phoenix")
        .unwrap()
        .transport()
        .close()
        .await
        .unwrap();

    assert!(matches!(
        next_event(&mut events).await,
        McpEvent::Lost { .. }
    ));
    assert_eq!(
        next_event(&mut events).await,
        McpEvent::Recovered {
            server: "phoenix".to_string(),
            tool_count: 1
        }
    );
}

/// Past its attempts it stays down and says so, with what the server said, and
/// stops trying until someone restarts it.
#[tokio::test]
async fn a_server_that_keeps_dying_is_left_down_and_says_why() {
    let mgr = quick_manager(vec![script_config(
        "doomed",
        "echo 'missing API key' >&2; exit 1".to_string(),
    )]);
    let mut events = mgr.subscribe();
    mgr.connect_all().await.unwrap();

    assert!(matches!(
        next_event(&mut events).await,
        McpEvent::Lost { .. }
    ));
    let McpEvent::Dead { server, error } = next_event(&mut events).await else {
        panic!("expected it to give up");
    };
    assert_eq!(server, "doomed");
    assert!(error.contains("missing API key"), "{error}");
    assert!(matches!(
        mgr.server_status("doomed"),
        Some(McpServerStatus::Dead { .. })
    ));

    let refusal = mgr
        .call_mcp_tool("doomed", "echo", serde_json::json!({}))
        .await
        .unwrap_err()
        .to_string();
    assert!(refusal.contains("/mcp"), "{refusal}");
    assert!(events.try_recv().is_err(), "a call must not revive it");
}

#[tokio::test]
async fn a_command_that_does_not_exist_is_not_retried() {
    let (name, mut config) = script_config("typo", String::new());
    config.command = Some("no-such-command-anywhere".to_string());
    let mgr = McpConnectionManager::new(HashMap::from([(name, config)]));
    let mut events = mgr.subscribe();
    mgr.connect_all().await.unwrap();
    assert!(matches!(
        next_event(&mut events).await,
        McpEvent::Dead { .. }
    ));
}

#[tokio::test]
async fn a_transport_we_do_not_have_says_so_at_once() {
    let (name, mut config) = script_config("remote", String::new());
    config.server_type = "http".to_string();
    let mgr = McpConnectionManager::new(HashMap::from([(name, config)]));
    let mut events = mgr.subscribe();
    mgr.connect_all().await.unwrap();
    let McpEvent::Dead { error, .. } = next_event(&mut events).await else {
        panic!("expected it to give up at once");
    };
    assert!(error.contains("not supported"), "{error}");
}

/// A tool that takes too long fails, but a server that still answers keeps its
/// connection: the other tools work, and its process is not thrown away.
#[tokio::test]
async fn a_slow_tool_fails_without_costing_a_healthy_server_its_connection() {
    let mgr = quick_manager(vec![script_config(
        "slow-tool",
        // Never answers the call, keeps reading the next line.
        stand_in_server(":"),
    )]);
    let mut events = mgr.subscribe();
    mgr.connect("slow-tool").await.unwrap();
    let client = mgr.client("slow-tool").unwrap();

    let error = mgr
        .call_mcp_tool("slow-tool", "echo", serde_json::json!({}))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("toolTimeoutSecs"), "{error}");

    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(Arc::ptr_eq(&mgr.client("slow-tool").unwrap(), &client));
    assert!(events.try_recv().is_err(), "nothing happened to the server");
}

/// A server stuck for good, not answering even a ping, is replaced.
#[tokio::test]
async fn a_server_that_no_longer_answers_at_all_is_replaced() {
    let stuck_after_handshake = stand_in_server("sleep 600");
    let mgr = quick_manager(vec![script_config("stuck", stuck_after_handshake)]);
    let mut events = mgr.subscribe();
    mgr.connect("stuck").await.unwrap();

    let _ = mgr
        .call_mcp_tool("stuck", "echo", serde_json::json!({}))
        .await;

    assert!(matches!(
        next_event(&mut events).await,
        McpEvent::Lost { .. }
    ));
    assert!(matches!(
        next_event(&mut events).await,
        McpEvent::Recovered { .. }
    ));
}

/// A server's refusal of one call says nothing about the server. A refusal used
/// to tear the connection down and start a reconnection.
#[tokio::test]
async fn a_refused_call_leaves_the_connection_alone() {
    let refuses = r#"printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"bad arguments"}}\n' "$id""#;
    let mgr = quick_manager(vec![script_config("picky", stand_in_server(refuses))]);
    mgr.connect("picky").await.unwrap();
    let client = mgr.client("picky").unwrap();

    let error = mgr
        .call_mcp_tool("picky", "echo", serde_json::json!({}))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("bad arguments"), "{error}");

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(Arc::ptr_eq(&mgr.client("picky").unwrap(), &client));
}

/// `npx` and `uvx` start the real server as a child. Killing only the launcher
/// left that one running.
#[tokio::test]
async fn disconnecting_ends_the_server_and_what_it_started() {
    let pid_file = temp_pid_file("disconnect");
    let mgr = manager(vec![script_config("tree", records_pids(&pid_file))]);
    mgr.connect("tree").await.unwrap();
    let pids = read_pids(&pid_file).await;
    assert!(pids.iter().all(|pid| is_alive(*pid)));

    mgr.disconnect("tree").await;

    wait_for("the process tree to end", Duration::from_secs(3), || {
        // A zombie still answers to signal 0, so look at what state it is in.
        pids.iter().all(|pid| !running(*pid))
    })
    .await;
    let _ = std::fs::remove_file(&pid_file);
}

fn running(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !stat
            .rsplit(')')
            .next()
            .is_some_and(|rest| rest.trim_start().starts_with('Z'))
    })
}

/// Agents keep the manager they were built with, so changing the config must
/// not swap it, and must leave servers that did not change running.
#[tokio::test]
async fn reconfiguring_touches_only_what_changed() {
    let (keep_name, keep) = script_config("keep", stand_in_server(ANSWERS_THE_CALL));
    let (gone_name, gone) = script_config("gone", stand_in_server(ANSWERS_THE_CALL));
    let mgr = McpConnectionManager::new(HashMap::from([
        (keep_name.clone(), keep.clone()),
        (gone_name, gone),
    ]));
    mgr.connect_all().await.unwrap();
    let kept = mgr.client("keep").unwrap();

    let (new_name, new) = script_config("new", stand_in_server(ANSWERS_THE_CALL));
    mgr.reconfigure(HashMap::from([(keep_name, keep), (new_name, new)]))
        .await;

    assert!(Arc::ptr_eq(&mgr.client("keep").unwrap(), &kept));
    assert!(mgr.server_status("gone").is_none());
    assert!(is_connected(&mgr, "new"));
}

#[tokio::test]
async fn the_tool_list_follows_the_servers() {
    let mgr = manager(vec![script_config(
        "listed",
        stand_in_server(ANSWERS_THE_CALL),
    )]);
    assert!(mgr.live_mcp_tools().unwrap().is_empty());

    mgr.connect("listed").await.unwrap();
    let tools = mgr.live_mcp_tools().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].tool_name, "echo");
    assert!(tools[0].description.contains("Says hi"));
    assert!(
        tools[0].description.contains("\"object\""),
        "the agent needs the arguments: {}",
        tools[0].description
    );

    mgr.disconnect("listed").await;
    assert!(mgr.live_mcp_tools().unwrap().is_empty());
}

/// The agent hears when something changes, not every turn: the same text each
/// turn costs tokens and says nothing.
#[tokio::test]
async fn the_agent_is_told_of_changes_once() {
    let mgr = Arc::new(quick_manager(vec![script_config(
        "phoenix",
        stand_in_server(ANSWERS_THE_CALL),
    )]));
    let hook = crate::McpDetectionHook::new(mgr.clone());
    let mut events = mgr.subscribe();
    mgr.connect("phoenix").await.unwrap();

    let first = hook.pre_turn(None).unwrap().expect("first report");
    assert!(first.contains("`phoenix` (1 tools)"), "{first}");
    assert!(hook.pre_turn(None).unwrap().is_none(), "nothing changed");

    mgr.client("phoenix")
        .unwrap()
        .transport()
        .close()
        .await
        .unwrap();
    assert!(matches!(
        next_event(&mut events).await,
        McpEvent::Lost { .. }
    ));
    let lost = hook.pre_turn(None).unwrap().expect("report of the loss");
    assert!(lost.contains("`phoenix`"), "{lost}");
    assert!(!lost.contains("Available"), "{lost}");

    assert!(matches!(
        next_event(&mut events).await,
        McpEvent::Recovered { .. }
    ));
    let back = hook.pre_turn(None).unwrap().expect("report of the return");
    assert!(back.contains("Back up: `phoenix`"), "{back}");
    assert!(hook.pre_turn(None).unwrap().is_none());
}
