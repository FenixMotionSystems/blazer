//! Snippet execution: one-shot interpreted code in a hardened jail.
//!
//! Serves the web chat's "Ejecutar" button (design:
//! `docs/superpowers/specs/2026-08-03-snippet-runner-design.md`). Unlike the
//! agent's `workspace_exec`, this profile is built for hostile-by-default
//! model output:
//!
//! - **No network, ever** (`--unshare-net`): the model reads web pages; a
//!   networked snippet would egress from inside the host network.
//! - **Resource caps via a per-run cgroup v2** (`pids.max`, `memory.max`,
//!   `cpu.max`) — NOT RLIMIT_NPROC: the jail deliberately shares the
//!   container's PID namespace, and the rlimit counts the *outer* user's
//!   processes (breaks the jail instantly on a dev box) while inside the
//!   user namespace the check is bypassed entirely (proved empirically
//!   2026-08-03). Where the cgroupfs is not writable (dev machines), the run
//!   proceeds without the caps and logs a warning — the container-level
//!   `--pids-limit` and the wall-clock timeout remain as backstops.
//! - **The code never crosses a shell**: it is written to a file and the
//!   interpreter is invoked on a constant path.
//! - Output streams back as NDJSON so the server can forward it live.

use crate::workspace::{Kind, Store};
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use blazer_common::sandbox::{build_bwrap_command_with_options, SandboxOptions, WorkspaceManifest};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tokio::sync::mpsc;

const MAX_CODE_BYTES: usize = 256 * 1024;
const MAX_STDIN_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_RUNS: usize = 16;
const DEFAULT_TIMEOUT_S: u64 = 30;
const MAX_TIMEOUT_S: u64 = 120;
const SNIPPET_TMPFS_BYTES: u64 = 64 * 1024 * 1024;
const SNIPPET_MAX_PROCS: &str = "64";
const SNIPPET_MEM_BYTES: u64 = 512 * 1024 * 1024;
/// One core, cgroup v2 syntax: 100000 units per 100000 period.
const SNIPPET_CPU_MAX: &str = "100000 100000";
const CGROUP_ROOT: &str = "/sys/fs/cgroup/blazer-snippets";

/// lang id → (interpreter, snippet file name).
const LANGS: [(&str, &str, &str); 4] = [
    ("python", "python3", "snippet.py"),
    ("bash", "bash", "snippet.sh"),
    ("node", "node", "snippet.js"),
    ("lua", "lua", "snippet.lua"),
];

fn lang_spec(lang: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    LANGS.iter().find(|(id, _, _)| *id == lang)
}

fn interpreter_available(bin: &str) -> bool {
    std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|p| !p.is_empty())
        .any(|dir| Path::new(dir).join(bin).is_file())
}

/// Langs both supported and installed in this runner's image.
pub fn supported_langs() -> Vec<&'static str> {
    LANGS
        .iter()
        .filter(|(_, bin, _)| interpreter_available(bin))
        .map(|(id, _, _)| *id)
        .collect()
}

// --- Per-run cgroup v2 (resource caps) --------------------------------------

/// A per-run cgroup with pids/memory/cpu caps. Removed on drop.
struct RunCgroup {
    dir: std::path::PathBuf,
}

impl Drop for RunCgroup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// Create the run's cgroup and write the caps. Returns None — with a warning
/// — anywhere the cgroupfs is not writable (dev machines, host cgroupns); the
/// run then goes ahead WITHOUT the caps, never breaks the jail the way
/// RLIMIT_NPROC did.
fn setup_run_cgroup(run_id: &str) -> Option<RunCgroup> {
    let root = Path::new(CGROUP_ROOT);
    if std::fs::create_dir_all(root).is_err() {
        tracing::warn!(
            "cgroupfs not writable ({CGROUP_ROOT}); snippet runs WITHOUT pids/mem/cpu caps"
        );
        return None;
    }
    // The controllers must be enabled in OUR subtree_control before children
    // can use them; failures here just mean they were enabled already or are
    // unavailable — the per-cgroup writes below are what matter.
    let _ = std::fs::write(root.join("cgroup.subtree_control"), "+pids +memory +cpu");
    let dir = root.join(run_id);
    if std::fs::create_dir(&dir).is_err() {
        tracing::warn!("cannot create per-run cgroup; snippet runs without resource caps");
        return None;
    }
    let _ = std::fs::write(dir.join("pids.max"), SNIPPET_MAX_PROCS);
    let _ = std::fs::write(dir.join("memory.max"), SNIPPET_MEM_BYTES.to_string());
    let _ = std::fs::write(dir.join("cpu.max"), SNIPPET_CPU_MAX);
    Some(RunCgroup { dir })
}

/// Move a process into the run's cgroup (best-effort).
fn apply_run_cgroup(cg: &RunCgroup, pid: u32) {
    if let Err(e) = std::fs::write(cg.dir.join("cgroup.procs"), pid.to_string()) {
        tracing::warn!("failed to move snippet pid {pid} into its cgroup: {e}");
    }
}

/// One live snippet run.
struct RunSlot {
    stdin: Arc<tokio::sync::Mutex<tokio::process::ChildStdin>>,
    child: Arc<tokio::sync::Mutex<tokio::process::Child>>,
    stopped: Arc<AtomicBool>,
}

static RUNS: OnceLock<Mutex<HashMap<String, RunSlot>>> = OnceLock::new();

fn runs() -> &'static Mutex<HashMap<String, RunSlot>> {
    RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Events streamed to the caller as NDJSON, one JSON object per line.
#[derive(Debug, PartialEq)]
pub enum SnippetEvent {
    Out(String),
    Err(String),
    Exit {
        code: Option<i32>,
        elapsed_ms: u64,
        stopped: bool,
    },
}

impl SnippetEvent {
    pub fn to_json(&self) -> Value {
        match self {
            SnippetEvent::Out(d) => json!({ "s": "out", "d": d }),
            SnippetEvent::Err(d) => json!({ "s": "err", "d": d }),
            SnippetEvent::Exit {
                code,
                elapsed_ms,
                stopped,
            } => json!({
                "exit": true,
                "code": code,
                "elapsed_ms": elapsed_ms,
                "stopped": stopped,
            }),
        }
    }
}

#[derive(Deserialize)]
pub struct SnippetExecReq {
    pub run_id: String,
    pub lang: String,
    pub code: String,
    pub timeout_s: Option<u64>,
}

#[derive(Deserialize)]
pub struct SnippetIoReq {
    pub run_id: String,
    pub data: Option<String>,
}

/// Build the full host-side command: `timeout → bwrap(snippet profile) →
/// interpreter`. Resource caps are NOT here — they live in the per-run
/// cgroup (see `setup_run_cgroup`).
///
/// `shell_command` must be a constant per language (e.g. "python3 -u
/// snippet.py") — user code lives in the FILE, never in this string.
pub fn build_snippet_command(
    manifest: &WorkspaceManifest,
    cwd: &Path,
    shell_command: &str,
    timeout_s: u64,
) -> std::process::Command {
    let scratch_home = manifest.scratch_dir.clone();
    let scratch_tmp = manifest.scratch_dir.join("tmp");
    std::fs::create_dir_all(&scratch_tmp).ok();
    let inner = build_bwrap_command_with_options(
        shell_command,
        cwd,
        manifest,
        &scratch_home,
        &scratch_tmp,
        "snippet",
        SandboxOptions {
            no_net: true,
            tmpfs_bytes: Some(SNIPPET_TMPFS_BYTES),
            force_seccomp: true,
        },
    );
    let mut cmd = std::process::Command::new("timeout");
    cmd.arg("--kill-after=5s").arg(format!("{timeout_s}s"));
    cmd.arg(inner.get_program());
    for a in inner.get_args() {
        cmd.arg(a);
    }
    cmd
}

/// Drain one output pipe into the event channel as lossy UTF-8 chunks.
async fn read_pipe<R: tokio::io::AsyncRead + Unpin>(
    mut pipe: R,
    tx: mpsc::Sender<SnippetEvent>,
    err: bool,
) {
    use tokio::io::AsyncReadExt;
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let ev = if err {
                    SnippetEvent::Err(text)
                } else {
                    SnippetEvent::Out(text)
                };
                if tx.send(ev).await.is_err() {
                    break;
                }
            }
        }
    }
}

/// Spawn a jailed one-shot snippet run. Returns the event stream receiver;
/// the run is registered in RUNS (for stdin/stop) before this returns.
pub async fn spawn_snippet(
    store: &Store,
    req: &SnippetExecReq,
) -> anyhow::Result<mpsc::Receiver<SnippetEvent>> {
    if req.run_id.is_empty()
        || req.run_id.len() > 64
        || !req
            .run_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        anyhow::bail!("invalid run_id");
    }
    let (_, interpreter, file_name) =
        lang_spec(&req.lang).ok_or_else(|| anyhow::anyhow!("unknown lang '{}'", req.lang))?;
    if !interpreter_available(interpreter) {
        anyhow::bail!("interpreter '{interpreter}' not installed on this runner");
    }
    if req.code.len() > MAX_CODE_BYTES {
        anyhow::bail!("code exceeds {MAX_CODE_BYTES} bytes");
    }
    if runs().lock().unwrap().len() >= MAX_CONCURRENT_RUNS {
        anyhow::bail!("busy");
    }
    let timeout_s = req
        .timeout_s
        .filter(|&t| t > 0)
        .unwrap_or(DEFAULT_TIMEOUT_S)
        .min(MAX_TIMEOUT_S);

    // One ephemeral workspace per run: the runner's reaper gives the files it
    // leaves behind the 7-day TTL for free (design §4), and the jail layout
    // comes from the existing manifest machinery.
    let meta = store.create_with_scope(
        Some(format!(
            "snippet-{}",
            &req.run_id[..req.run_id.len().min(8)]
        )),
        Kind::Ephemeral,
        None,
        Some("snippets".into()),
    )?;
    let ws_id = meta.id.clone();
    let manifest = store.manifest(&ws_id)?;
    let cwd = manifest.scratch_dir.clone();
    std::fs::write(cwd.join(file_name), &req.code)?;
    // python needs -u or prints sit in the buffer until exit — streaming
    // output is the whole point.
    let shell_command = format!(
        "{interpreter}{}{file_name}",
        if *interpreter == "python3" {
            " -u "
        } else {
            " "
        }
    );

    let cmd = build_snippet_command(&manifest, &cwd, &shell_command, timeout_s);
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;

    // Resource caps: move the jail's process tree into its own capped cgroup.
    // Best-effort: where the cgroupfs is not writable the run still happens
    // (timeout + --die-with-parent + the container's --pids-limit remain).
    let cgroup = setup_run_cgroup(&req.run_id);
    if let (Some(cg), Some(pid)) = (&cgroup, child.id()) {
        apply_run_cgroup(cg, pid);
    }

    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let child = Arc::new(tokio::sync::Mutex::new(child));
    let stopped = Arc::new(AtomicBool::new(false));

    runs().lock().unwrap().insert(
        req.run_id.clone(),
        RunSlot {
            stdin: Arc::new(tokio::sync::Mutex::new(stdin)),
            child: child.clone(),
            stopped: stopped.clone(),
        },
    );

    let (tx, rx) = mpsc::channel::<SnippetEvent>(256);
    let out_task = tokio::spawn(read_pipe(stdout, tx.clone(), false));
    let err_task = tokio::spawn(read_pipe(stderr, tx.clone(), true));

    let run_id = req.run_id.clone();
    let started = Instant::now();
    let store = store.clone();
    tokio::spawn(async move {
        // Keep the cgroup alive until the process tree is dead; its Drop
        // removes the directory.
        let _cgroup = cgroup;
        // Drain readers before reporting exit so the final output is not
        // reordered after the exit line.
        let _ = out_task.await;
        let _ = err_task.await;
        let status = child.lock().await.wait().await;
        let code = status.ok().and_then(|s| s.code());
        let _ = tx
            .send(SnippetEvent::Exit {
                code,
                elapsed_ms: started.elapsed().as_millis() as u64,
                stopped: stopped.load(Ordering::Relaxed),
            })
            .await;
        runs().lock().unwrap().remove(&run_id);
        let _ = store.touch(&ws_id);
    });

    Ok(rx)
}

/// Write to a live run's stdin. Returns false when the run is gone.
pub async fn write_stdin(run_id: &str, data: &str) -> anyhow::Result<bool> {
    if data.len() > MAX_STDIN_BYTES {
        anyhow::bail!("stdin chunk exceeds {MAX_STDIN_BYTES} bytes");
    }
    let stdin = {
        let map = runs().lock().unwrap();
        map.get(run_id).map(|s| s.stdin.clone())
    };
    let Some(stdin) = stdin else { return Ok(false) };
    use tokio::io::AsyncWriteExt;
    let mut guard = stdin.lock().await;
    guard.write_all(data.as_bytes()).await?;
    guard.flush().await?;
    Ok(true)
}

/// Kill a live run. Returns false when the run is gone.
///
/// The child is the `timeout` wrapper, and `timeout` put itself in a process
/// group of its own (it does that to be able to signal the whole group at the
/// budget). Killing the leader alone left the jail and the snippet running, so
/// the group goes. Windows has no such group here: the wrapper is not in one.
pub async fn stop_run(run_id: &str) -> bool {
    let (child, stopped) = {
        let map = runs().lock().unwrap();
        match map.get(run_id) {
            Some(s) => (s.child.clone(), s.stopped.clone()),
            None => return false,
        }
    };
    stopped.store(true, Ordering::Relaxed);
    let mut child = child.lock().await;
    #[cfg(unix)]
    if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
        // SAFETY: `kill` takes no pointers. The negative pid names the group
        // `timeout` created for this run.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
    true
}

// --- HTTP handlers (mounted under the token-protected router) --------------

pub async fn exec(State(store): State<Store>, Json(req): Json<SnippetExecReq>) -> Response {
    match spawn_snippet(&store, &req).await {
        Ok(rx) => {
            let stream = futures::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|ev| {
                    let line = format!("{}\n", ev.to_json());
                    (Ok::<_, std::convert::Infallible>(line), rx)
                })
            });
            Response::builder()
                .header("content-type", "application/x-ndjson")
                .body(axum::body::Body::from_stream(stream))
                .unwrap()
        }
        Err(e) => {
            let msg = e.to_string();
            let status = if msg == "busy" {
                StatusCode::SERVICE_UNAVAILABLE
            } else if msg.starts_with("unknown lang") || msg.starts_with("invalid run_id") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (status, Json(json!({ "error": msg }))).into_response()
        }
    }
}

pub async fn stdin(Json(req): Json<SnippetIoReq>) -> Response {
    let data = req.data.unwrap_or_default();
    match write_stdin(&req.run_id, &data).await {
        Ok(true) => StatusCode::OK.into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no such run" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn stop(Json(req): Json<SnippetIoReq>) -> Response {
    if stop_run(&req.run_id).await {
        StatusCode::OK.into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no such run" })),
        )
            .into_response()
    }
}

pub async fn langs() -> Json<Value> {
    Json(json!({ "langs": supported_langs() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::sandbox::bubblewrap_supported;
    use std::time::Duration;

    fn args_of(cmd: &std::process::Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn test_manifest(root: &std::path::Path) -> WorkspaceManifest {
        for sub in [
            "repo",
            "scratch",
            "scratch/tmp",
            "artifacts",
            "logs",
            "attachments",
        ] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        WorkspaceManifest {
            surface: Some("web".into()),
            workspace_root: root.to_path_buf(),
            repo_dir: Some(root.join("repo")),
            attachments_dir: root.join("attachments"),
            artifacts_dir: root.join("artifacts"),
            scratch_dir: root.join("scratch"),
            logs_dir: root.join("logs"),
        }
    }

    #[test]
    fn snippet_command_hardens_the_jail() {
        let dir = tempfile::tempdir().unwrap();
        let m = test_manifest(dir.path());
        let cmd =
            build_snippet_command(&m, &dir.path().join("scratch"), "python3 -u snippet.py", 30);
        assert_eq!(cmd.get_program().to_string_lossy(), "timeout");
        let args = args_of(&cmd);
        let has = |needle: &str| args.iter().any(|a| a == needle);
        // Jail flags — asserted on the actual argv, not on "a function was called".
        assert!(has("--unshare-net"), "no network, ever: {args:?}");
        assert!(!has("--share-net"));
        assert!(has("--size"), "sized tmpfs: {args:?}");
        assert!(has("67108864"));
        #[cfg(target_os = "linux")]
        assert!(has("--seccomp"), "seccomp forced on for snippets");
        // The interpreter invocation is a constant; the code never enters it.
        assert!(has("python3 -u snippet.py"));
        // No prlimit/taskset tricks: the PID namespace is shared, so rlimits
        // count the OUTER user (breaks bwrap on a dev box) or get bypassed
        // (caps inside the userns). Caps live in the per-run cgroup instead.
        assert!(!has("prlimit"));
        assert!(!has("taskset"));
    }

    #[test]
    fn cgroup_setup_degrades_gracefully_where_unwritable() {
        // On this dev box /sys/fs/cgroup is read-only for us: setup must
        // return None, never break the run. Where it IS writable (the runner
        // container, private cgroupns), the caps must actually be on disk.
        match setup_run_cgroup("test-cgroup-probe") {
            None => eprintln!("cgroupfs not writable here: degraded mode asserted"),
            Some(cg) => {
                let pids = std::fs::read_to_string(cg.dir.join("pids.max")).unwrap();
                assert_eq!(pids.trim(), "64");
                let mem = std::fs::read_to_string(cg.dir.join("memory.max")).unwrap();
                assert_eq!(mem.trim(), "536870912");
            }
        }
    }

    #[test]
    fn langs_are_filtered_by_availability() {
        let langs = supported_langs();
        assert!(
            langs.contains(&"bash"),
            "bash must exist on any Linux runner"
        );
        assert!(
            !langs.contains(&"node"),
            "this dev box has no node — it must be filtered out"
        );
        for id in &langs {
            let (_, bin, _) = LANGS.iter().find(|(l, _, _)| l == id).unwrap();
            assert!(interpreter_available(bin));
        }
    }

    fn test_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        (dir, store)
    }

    fn req(run_id: &str, lang: &str, code: &str) -> SnippetExecReq {
        SnippetExecReq {
            run_id: run_id.into(),
            lang: lang.into(),
            code: code.into(),
            timeout_s: None,
        }
    }

    async fn drain(mut rx: mpsc::Receiver<SnippetEvent>, budget: Duration) -> Vec<SnippetEvent> {
        let mut events = Vec::new();
        let deadline = tokio::time::Instant::now() + budget;
        while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
            let done = matches!(ev, SnippetEvent::Exit { .. });
            events.push(ev);
            if done {
                break;
            }
        }
        events
    }

    fn out_text(events: &[SnippetEvent]) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                SnippetEvent::Out(d) => Some(d.as_str()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn spawn_rejects_unknown_lang_and_oversize_code() {
        let (_d, store) = test_store();
        let bad = spawn_snippet(&store, &req("r1", "cobol", "DISPLAY 1")).await;
        assert!(bad.unwrap_err().to_string().contains("unknown lang"));
        let big = spawn_snippet(
            &store,
            &req("r2", "python", &"x".repeat(MAX_CODE_BYTES + 1)),
        )
        .await;
        assert!(big.unwrap_err().to_string().contains("exceeds"));
    }

    #[tokio::test]
    async fn echo_streams_stdout_and_exit_zero() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let (_d, store) = test_store();
        let id = uuid::Uuid::new_v4().to_string();
        let rx = spawn_snippet(&store, &req(&id, "python", "print('snippet-ok')"))
            .await
            .unwrap();
        let events = drain(rx, Duration::from_secs(15)).await;
        assert!(out_text(&events).contains("snippet-ok"), "{events:?}");
        assert!(matches!(
            events.last(),
            Some(SnippetEvent::Exit {
                code: Some(0),
                stopped: false,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn network_is_denied_inside_the_jail() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let (_d, store) = test_store();
        let id = uuid::Uuid::new_v4().to_string();
        // TEST-NET-3, nothing listens. With --unshare-net the connect fails
        // INSTANTLY with ENETUNREACH (101); with a shared-but-offline network
        // it would burn the 3s socket timeout first.
        let code = r#"
import socket
s = socket.socket()
s.settimeout(3)
try:
    s.connect(("203.0.113.1", 9))
    print("NET-OPEN")
except OSError as e:
    print("NET-BLOCKED", e.errno)
"#;
        let rx = spawn_snippet(&store, &req(&id, "python", code))
            .await
            .unwrap();
        let events = drain(rx, Duration::from_secs(20)).await;
        let out = out_text(&events);
        assert!(out.contains("NET-BLOCKED 101"), "{out}");
        assert!(!out.contains("NET-OPEN"));
        let elapsed = match events.last() {
            Some(SnippetEvent::Exit { elapsed_ms, .. }) => *elapsed_ms,
            other => panic!("no exit event: {other:?}"),
        };
        assert!(
            elapsed < 2000,
            "instant ENETUNREACH proves the net ns is gone; took {elapsed}ms"
        );
    }

    #[tokio::test]
    async fn stdin_reaches_the_interpreter() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let (_d, store) = test_store();
        let id = uuid::Uuid::new_v4().to_string();
        let rx = spawn_snippet(&store, &req(&id, "python", "n = input()\nprint('got', n)"))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(write_stdin(&id, "42\n").await.unwrap());
        let events = drain(rx, Duration::from_secs(15)).await;
        assert!(out_text(&events).contains("got 42"), "{events:?}");
    }

    #[tokio::test]
    async fn stop_kills_a_live_run() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let (_d, store) = test_store();
        let id = uuid::Uuid::new_v4().to_string();
        let rx = spawn_snippet(&store, &req(&id, "python", "import time\ntime.sleep(30)"))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(stop_run(&id).await);
        let events = drain(rx, Duration::from_secs(10)).await;
        match events.last() {
            Some(SnippetEvent::Exit {
                stopped: true,
                elapsed_ms,
                ..
            }) => assert!(*elapsed_ms < 10_000),
            other => panic!("expected a stopped exit, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn timeout_kills_a_runaway() {
        if !bubblewrap_supported() {
            eprintln!("skip: no bwrap");
            return;
        }
        let (_d, store) = test_store();
        let id = uuid::Uuid::new_v4().to_string();
        let mut r = req(&id, "python", "import time\ntime.sleep(30)");
        r.timeout_s = Some(1);
        let rx = spawn_snippet(&store, &r).await.unwrap();
        let events = drain(rx, Duration::from_secs(10)).await;
        // `timeout` exits 124 when it had to kill.
        assert!(
            matches!(
                events.last(),
                Some(SnippetEvent::Exit {
                    code: Some(124),
                    ..
                })
            ),
            "{events:?}"
        );
    }
}
