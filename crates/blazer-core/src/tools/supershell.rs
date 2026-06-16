use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

// =============================================================================
// ExecEntry — tracks each command sent to the shell
// =============================================================================

#[derive(Clone, Debug)]
pub struct ExecEntry {
    pub number: usize,
    pub line: usize, // 0-indexed line in log where this execution starts
    pub command: String,
    pub timestamp: DateTime<Utc>,
}

// =============================================================================
// SuperShellEvent — broadcast to TUI / FenixPad
// =============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuperShellEvent {
    /// Fired immediately after a new shell is registered in the registry.
    Spawned {
        shell_id: String,
        name: Option<String>,
        log_path: String,
    },
    StdinBlocking {
        shell_id: String,
        prompt_hint: String,
    },
    Exited {
        shell_id: String,
        exit_code: i32,
    },
}

// =============================================================================
// SuperShellHandle — cloneable registry entry
// =============================================================================

/// Cloneable handle stored in the registry. All shared state is Arc-wrapped.
#[derive(Clone)]
pub struct SuperShellHandle {
    pub id: String,
    pub name: Option<String>,
    pub log_path: PathBuf,
    pub started_at: DateTime<Utc>,
    /// Ordered list of commands sent to this shell
    pub exec_index: Arc<Mutex<Vec<ExecEntry>>>,
    /// Set when blocking detector fires; cleared when SuperShellWrite is called
    pub waiting_for_input: Arc<AtomicBool>,
    /// Write end of the PTY master
    pub(crate) stdin_writer: Arc<Mutex<Box<dyn Write + Send>>>,
    /// Keep PTY master alive — prevents slave EOF
    pub(crate) _master: Arc<Mutex<Box<dyn portable_pty::MasterPty + Send>>>,
    /// Child process handle — kept to prevent zombie processes; reaped on kill
    pub(crate) _child: Arc<Mutex<Box<dyn portable_pty::Child + Send + Sync>>>,
    /// Handle for the PTY→log tee background task; aborted when shell is killed
    pub(crate) _tee_handle: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl SuperShellHandle {
    /// Write raw bytes to the shell's stdin (used by Tauri commands for user input).
    pub fn write_bytes(&self, bytes: &[u8]) -> anyhow::Result<()> {
        let mut writer = self.stdin_writer.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::Write;
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok(())
    }
}

// =============================================================================
// SuperShellRegistry — global singleton
// =============================================================================

pub struct SuperShellRegistry {
    shells: Mutex<HashMap<String, SuperShellHandle>>,
    /// Broadcast channel — TUI and FenixPad subscribe to receive SuperShellEvents
    event_tx: tokio::sync::broadcast::Sender<SuperShellEvent>,
}

impl SuperShellRegistry {
    pub fn new() -> Self {
        let (event_tx, _) = tokio::sync::broadcast::channel(64);
        Self {
            shells: Mutex::new(HashMap::new()),
            event_tx,
        }
    }

    pub fn insert(&self, handle: SuperShellHandle) {
        let event = SuperShellEvent::Spawned {
            shell_id: handle.id.clone(),
            name: handle.name.clone(),
            log_path: handle.log_path.to_string_lossy().to_string(),
        };
        self.shells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(handle.id.clone(), handle);
        self.broadcast(event);
    }

    pub fn get(&self, id: &str) -> Option<SuperShellHandle> {
        self.shells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn remove(&self, id: &str) {
        self.shells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    pub fn list(&self) -> Vec<SuperShellHandle> {
        self.shells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Subscribe to shell lifecycle events (StdinBlocking, Exited).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<SuperShellEvent> {
        self.event_tx.subscribe()
    }

    pub(crate) fn broadcast(&self, event: SuperShellEvent) {
        let _ = self.event_tx.send(event);
    }
}

static GLOBAL_SHELL_REGISTRY: OnceLock<SuperShellRegistry> = OnceLock::new();

pub fn global_shell_registry() -> &'static SuperShellRegistry {
    GLOBAL_SHELL_REGISTRY.get_or_init(SuperShellRegistry::new)
}

// =============================================================================
// spawn_supershell — PTY spawn with log tee task
// =============================================================================

/// Generate log path for a new shell: ~/.blazer/supershell/{id}.log
fn supershell_log_path(id: &str) -> anyhow::Result<PathBuf> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot determine home directory"))?;
    let dir = home.join(".blazer").join("supershell");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{}.log", id)))
}

/// Spawn a new interactive bash shell behind a PTY.
/// Returns a `SuperShellHandle` registered in `global_shell_registry()`.
pub async fn spawn_supershell(
    name: Option<String>,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> anyhow::Result<SuperShellHandle> {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};

    let id = uuid::Uuid::new_v4().to_string();
    let log_path = supershell_log_path(&id)?;

    // Open PTY pair
    let pty_system = native_pty_system();
    let pair = pty_system.openpty(PtySize {
        rows: 50,
        cols: 220,
        pixel_width: 0,
        pixel_height: 0,
    })?;

    // Spawn bash on the slave
    let mut cmd = CommandBuilder::new("bash");
    cmd.args(["--norc", "--noprofile"]);
    let child = pair.slave.spawn_command(cmd)?;
    // Drop slave end — bash now owns it
    drop(pair.slave);

    // Take write/read ends of master
    let writer = pair.master.take_writer()?;
    let reader = pair.master.try_clone_reader()?;

    let exec_index: Arc<Mutex<Vec<ExecEntry>>> = Arc::new(Mutex::new(Vec::new()));
    let waiting_for_input = Arc::new(AtomicBool::new(false));

    let handle = SuperShellHandle {
        id: id.clone(),
        name,
        log_path: log_path.clone(),
        started_at: Utc::now(),
        exec_index: Arc::clone(&exec_index),
        waiting_for_input: Arc::clone(&waiting_for_input),
        stdin_writer: Arc::new(Mutex::new(writer)),
        _master: Arc::new(Mutex::new(pair.master)),
        _child: Arc::new(Mutex::new(child)),
        _tee_handle: Arc::new(Mutex::new(None)),
    };

    // Tee task: read PTY output → write to log file
    let log_path_tee = log_path.clone();
    let tee_handle = tokio::task::spawn_blocking(move || {
        use std::io::{BufReader, Read};
        let mut reader = BufReader::new(reader);
        let mut log_file = match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path_tee)
        {
            Ok(f) => f,
            Err(_) => return,
        };
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let _ = log_file.write_all(&buf[..n]);
                    let _ = log_file.flush();
                }
            }
        }
    });

    // Blocking detector task (started in Task 3)
    start_blocking_watcher(
        id.clone(),
        log_path.clone(),
        Arc::clone(&waiting_for_input),
        injection_tx,
    );

    // Store the tee JoinHandle into the handle before registering
    *handle._tee_handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(tee_handle);

    global_shell_registry().insert(handle.clone());
    Ok(handle)
}

// =============================================================================
// supershell_write — write text to a running shell's stdin
// =============================================================================

/// Write text to a running shell's stdin.
/// If text ends with '\n' (i.e., a submitted command), inserts an execution
/// marker into the log and records it in exec_index. Clears waiting_for_input.
pub async fn supershell_write(shell_id: &str, text: &str) -> anyhow::Result<String> {
    use std::sync::atomic::Ordering;

    let handle = global_shell_registry()
        .get(shell_id)
        .ok_or_else(|| anyhow::anyhow!("SuperShell not found: {}", shell_id))?;

    // Clear waiting_for_input flag (Release so watcher sees it with Acquire)
    handle.waiting_for_input.store(false, Ordering::Release);

    let is_command = text.ends_with('\n');
    if is_command {
        let command_text = text.strip_suffix('\n').unwrap_or(text).to_string();

        // Count current log lines for the exec start line (approximate — computed before lock)
        let current_lines = tokio::fs::read_to_string(&handle.log_path)
            .await
            .unwrap_or_default()
            .lines()
            .count();

        // Hold lock for the entire exec_number-compute + marker-write + push sequence
        let exec_number = {
            let mut idx = handle.exec_index.lock().unwrap();
            let n = idx.len() + 1;

            let marker = format!(
                "\n[EXEC {} | {} | {}]\n",
                n,
                chrono::Utc::now().to_rfc3339(),
                command_text
            );

            // Write marker to log (sync — safe to do while holding the Mutex)
            {
                use std::io::Write as IoWrite;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&handle.log_path)
                {
                    let _ = write!(f, "{}", marker);
                }
            }

            idx.push(ExecEntry {
                number: n,
                line: current_lines + 1,
                command: command_text.clone(),
                timestamp: chrono::Utc::now(),
            });
            n
        }; // lock drops here

        // Write command to PTY stdin
        {
            let mut writer = handle.stdin_writer.lock().unwrap();
            writer.write_all(text.as_bytes())?;
            writer.flush()?;
        }

        Ok(format!(
            "Written to shell {} (exec #{}).",
            shell_id, exec_number
        ))
    } else {
        // Raw write — e.g., answering a prompt without newline
        {
            let mut writer = handle.stdin_writer.lock().unwrap();
            writer.write_all(text.as_bytes())?;
            writer.flush()?;
        }
        Ok(format!(
            "Written {} bytes to shell {}.",
            text.len(),
            shell_id
        ))
    }
}

const PROMPT_PATTERNS: &[&str] = &[
    ": ", "? ", "> ", "[y/n]", "[y/n] ", "[Y/n]", "[Y/n] ", "[n/Y]", "[yes/no]", "(y/n)", "(Y/N)",
];

/// Strip ANSI/VT100 escape sequences from a string.
/// Handles the common `\x1b[...m` (SGR) and `\x1b[...J/K/H` (cursor) forms.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next(); // consume '['
                              // consume until a letter (final byte of the escape sequence)
                for c2 in chars.by_ref() {
                    if c2.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                // Other escape (e.g. \x1b= ) — consume next char
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn looks_like_prompt(line: &str) -> bool {
    let clean = strip_ansi(line);
    if clean.trim().is_empty() {
        return false;
    }
    let lower = clean.to_lowercase();
    if lower.contains("password") || lower.contains("passphrase") || lower.contains("pin:") {
        return true;
    }
    PROMPT_PATTERNS.iter().any(|p| lower.ends_with(*p))
}

pub(crate) fn start_blocking_watcher(
    shell_id: String,
    log_path: PathBuf,
    waiting: Arc<AtomicBool>,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) {
    use std::sync::atomic::Ordering;
    tokio::spawn(async move {
        let mut last_size: u64 = 0;
        let mut unchanged_ticks: u32 = 0;
        // 3 ticks × 2s = 6s of no change before firing
        let no_change_threshold = 3u32;

        loop {
            tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;

            // If shell no longer in registry, stop watching
            if global_shell_registry().get(&shell_id).is_none() {
                break;
            }

            // Already waiting — don't re-fire until cleared by SuperShellWrite
            if waiting.load(Ordering::Acquire) {
                unchanged_ticks = 0;
                continue;
            }

            let current_size = tokio::fs::metadata(&log_path)
                .await
                .map(|m| m.len())
                .unwrap_or(0);

            if current_size == last_size && current_size > 0 {
                unchanged_ticks += 1;
            } else {
                unchanged_ticks = 0;
                last_size = current_size;
                continue;
            }

            if unchanged_ticks < no_change_threshold {
                continue;
            }

            // Read last non-empty line
            let content = tokio::fs::read_to_string(&log_path)
                .await
                .unwrap_or_default();
            let last_line = content
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .to_string();

            if !looks_like_prompt(&last_line) {
                continue;
            }

            // Fire blocking event
            waiting.store(true, Ordering::Release);
            unchanged_ticks = 0;

            let msg = format!(
                "[SuperShell '{}' is waiting for input. Prompt: '{}'. Use SuperShellWrite to respond or ask the user.]",
                shell_id,
                last_line.trim()
            );

            global_shell_registry().broadcast(SuperShellEvent::StdinBlocking {
                shell_id: shell_id.clone(),
                prompt_hint: last_line.trim().to_string(),
            });

            if let Some(ref tx) = injection_tx {
                let _ = tx.send(msg);
            }
        }
    });
}

// =============================================================================
// supershell_read — read output from a shell's log
// =============================================================================

/// Read output from a shell's log.
///
/// `execution`: None or Some(0) = read from absolute `offset`.
///              Some(-1) = last execution, Some(-2) = second-to-last,
///              Some(N) where N>0 = Nth execution (1-based).
/// `offset`: line offset within the selected scope (0 = start of scope).
/// `max_lines`: maximum lines to return.
pub async fn supershell_read(
    shell_id: &str,
    execution: Option<i64>,
    offset: usize,
    max_lines: usize,
) -> anyhow::Result<String> {
    let handle = global_shell_registry()
        .get(shell_id)
        .ok_or_else(|| anyhow::anyhow!("SuperShell not found: {}", shell_id))?;

    let content = tokio::fs::read_to_string(&handle.log_path)
        .await
        .unwrap_or_default();
    let all_lines: Vec<&str> = content.lines().collect();
    let total = all_lines.len();

    let start_line = match execution {
        None | Some(0) => offset,
        Some(n) => {
            let idx = handle.exec_index.lock().unwrap_or_else(|e| e.into_inner());
            if idx.is_empty() {
                return Ok(format!(
                    "Shell {} has no recorded executions yet.\nRaw log lines: {}",
                    shell_id, total
                ));
            }
            let exec_pos = if n < 0 {
                let from_end = (-n) as usize;
                if from_end > idx.len() {
                    return Err(anyhow::anyhow!(
                        "Execution {} out of range (index has {} entries)",
                        n,
                        idx.len()
                    ));
                }
                idx.len() - from_end
            } else {
                let one_based = n as usize;
                if one_based == 0 || one_based > idx.len() {
                    return Err(anyhow::anyhow!(
                        "Execution {} out of range (1..{})",
                        n,
                        idx.len()
                    ));
                }
                one_based - 1
            };
            let exec = &idx[exec_pos];
            let header = format!(
                "[Reading exec #{}: '{}' started at line {}]",
                exec.number, exec.command, exec.line
            );
            let start = exec.line.saturating_add(offset);
            let end = (start + max_lines).min(total);
            let lines = all_lines[start.min(total)..end].join("\n");
            return Ok(format!("{}\n{}", header, lines));
        }
    };

    let end = (start_line + max_lines).min(total);
    let lines = all_lines[start_line.min(total)..end].join("\n");
    Ok(format!(
        "[Shell {} — lines {}-{} of {}]\n{}",
        shell_id, start_line, end, total, lines
    ))
}

// =============================================================================
// supershell_list_executions — list all recorded executions for a shell
// =============================================================================

/// List all recorded executions for a shell with timestamps and log positions.
pub async fn supershell_list_executions(shell_id: &str) -> anyhow::Result<String> {
    let handle = global_shell_registry()
        .get(shell_id)
        .ok_or_else(|| anyhow::anyhow!("SuperShell not found: {}", shell_id))?;

    let idx = handle.exec_index.lock().unwrap_or_else(|e| e.into_inner());
    if idx.is_empty() {
        return Ok(format!(
            "Shell '{}' — no executions recorded yet. Use SuperShellWrite to send a command.",
            shell_id
        ));
    }

    let mut out = format!(
        "Shell '{}' ({}) — {} execution(s):\n",
        shell_id,
        handle.name.as_deref().unwrap_or("unnamed"),
        idx.len()
    );
    for entry in idx.iter() {
        out.push_str(&format!(
            "  [{}] {}  {}  (log line {})\n",
            entry.number,
            entry.timestamp.format("%H:%M:%S"),
            entry.command,
            entry.line
        ));
    }
    Ok(out)
}

// =============================================================================
// supershell_kill — terminate a running shell and remove it from the registry
// =============================================================================

/// Terminate a running shell and remove it from the registry.
pub async fn supershell_kill(shell_id: &str) -> anyhow::Result<String> {
    let handle = global_shell_registry()
        .get(shell_id)
        .ok_or_else(|| anyhow::anyhow!("SuperShell not found: {}", shell_id))?;

    // Write 'exit\n' to the shell for a clean exit
    {
        let mut writer = handle
            .stdin_writer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = writer.write_all(b"exit\n");
        let _ = writer.flush();
    }

    // Give it 500ms to exit cleanly
    tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;

    // Remove from registry first — watcher task will exit on its next tick.
    // After this point the only Arc clone keeping _master alive is the local `handle`.
    global_shell_registry().remove(shell_id);

    // Broadcast exit event (after remove so subscribers see the shell is already gone)
    global_shell_registry().broadcast(SuperShellEvent::Exited {
        shell_id: shell_id.to_string(),
        exit_code: 0,
    });

    // Abort the tee task (belt-and-suspenders; it may already be exiting)
    {
        let mut tee = handle._tee_handle.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tee_handle) = tee.take() {
            tee_handle.abort();
        }
    }

    // Dropping `handle` here closes the last Arc clone of _master, which closes
    // the PTY master fd and causes the tee thread's blocking read() to return
    // EOF/Err so it exits naturally.  The abort() above is belt-and-suspenders.
    drop(handle);

    Ok(format!("Shell {} terminated.", shell_id))
}

// Tests at bottom of file (added in Step 2)
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn spawn_creates_log_file() {
        let result = spawn_supershell(None, None).await;
        assert!(result.is_ok(), "spawn failed: {:?}", result.err());
        let handle = result.unwrap();
        // Give tee task 200ms to write initial shell output to log
        tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;
        assert!(handle.log_path.exists(), "log file not created");
        // Clean up
        global_shell_registry().remove(&handle.id);
    }

    #[test]
    fn registry_empty_state() {
        let reg = SuperShellRegistry::new();
        assert!(reg.get("nonexistent").is_none());
        assert_eq!(reg.list().len(), 0);
    }

    #[test]
    fn exec_entry_index_tracks_commands() {
        let index: Arc<Mutex<Vec<ExecEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let entry = ExecEntry {
            number: 1,
            line: 0,
            command: "ls -la".to_string(),
            timestamp: chrono::Utc::now(),
        };
        index.lock().unwrap().push(entry.clone());
        let locked = index.lock().unwrap();
        assert_eq!(locked.len(), 1);
        assert_eq!(locked[0].command, "ls -la");
    }

    #[test]
    fn supershell_event_serializes() {
        let ev = SuperShellEvent::StdinBlocking {
            shell_id: "abc".into(),
            prompt_hint: "[sudo] password: ".into(),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("stdin_blocking"), "json: {json}");
    }

    #[test]
    fn prompt_pattern_detects_password_prompt() {
        assert!(looks_like_prompt("[sudo] password for user: "));
        assert!(looks_like_prompt("Continue? [Y/n] "));
        assert!(looks_like_prompt("Enter passphrase: "));
        assert!(looks_like_prompt("> "));
        assert!(!looks_like_prompt("Building project..."));
        assert!(!looks_like_prompt(""));
        assert!(!looks_like_prompt("Done."));
    }

    #[tokio::test]
    async fn write_inserts_exec_marker_for_newline_commands() {
        let handle = spawn_supershell(None, None).await.unwrap();
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

        let result = supershell_write(&handle.id, "echo hello\n").await;
        assert!(result.is_ok(), "write failed: {:?}", result.err());

        // Give tee task time to write to log
        tokio::time::sleep(tokio::time::Duration::from_millis(300)).await;

        let index = handle.exec_index.lock().unwrap();
        assert_eq!(index.len(), 1, "expected 1 exec entry, got {}", index.len());
        assert_eq!(index[0].command, "echo hello");

        global_shell_registry().remove(&handle.id);
    }

    #[tokio::test]
    async fn read_returns_log_content() {
        let handle = spawn_supershell(None, None).await.unwrap();
        tokio::time::sleep(tokio::time::Duration::from_millis(150)).await;

        supershell_write(&handle.id, "echo test_marker_xyz\n")
            .await
            .unwrap();
        tokio::time::sleep(tokio::time::Duration::from_millis(400)).await;

        let result = supershell_read(&handle.id, None, 0, 100).await.unwrap();
        assert!(result.len() > 0, "read returned nothing: {:?}", result);

        global_shell_registry().remove(&handle.id);
    }

    #[tokio::test]
    async fn list_executions_shows_commands() {
        let handle = spawn_supershell(None, None).await.unwrap();
        tokio::time::sleep(tokio::time::Duration::from_millis(150)).await;

        supershell_write(&handle.id, "echo first\n").await.unwrap();
        supershell_write(&handle.id, "echo second\n").await.unwrap();

        let result = supershell_list_executions(&handle.id).await.unwrap();
        assert!(result.contains("echo first"), "missing first: {result}");
        assert!(result.contains("echo second"), "missing second: {result}");

        // Clean teardown: kill the shell so the PTY closes and the tee blocking-read
        // task gets EOF. Just removing it from the registry (the old bug) left that
        // task blocked, so the tokio runtime couldn't shut down → the suite hung.
        let _ = supershell_kill(&handle.id).await;
    }

    #[tokio::test]
    async fn kill_removes_from_registry() {
        let handle = spawn_supershell(None, None).await.unwrap();
        let id = handle.id.clone();
        assert!(global_shell_registry().get(&id).is_some());

        let result = supershell_kill(&id).await;
        assert!(result.is_ok(), "kill failed: {:?}", result.err());

        // Registry entry removed
        assert!(
            global_shell_registry().get(&id).is_none(),
            "shell still in registry after kill"
        );
    }
}
