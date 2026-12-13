use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::process_tree;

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
        #[serde(default)]
        owner: Option<String>,
    },
    StdinBlocking {
        shell_id: String,
        prompt_hint: String,
        /// Session id of the agent that spawned the shell. The registry
        /// broadcasts every shell of the process, so this is what tells a
        /// listener whose notice it is.
        #[serde(default)]
        owner: Option<String>,
    },
    /// Fired when a custom watch_pattern matches in the shell output.
    /// This is an active wake-up — the agent must respond immediately.
    WatchPatternMatched {
        shell_id: String,
        pattern: String,
        matched_line: String,
        #[serde(default)]
        owner: Option<String>,
    },
    Exited {
        shell_id: String,
        exit_code: i32,
        /// Carried on the event, not read back from the registry: the shell is
        /// removed from it before this fires.
        #[serde(default)]
        owner: Option<String>,
    },
}

impl SuperShellEvent {
    /// Session id of the agent that owns the shell, if the producer knew it.
    pub fn owner(&self) -> Option<&str> {
        match self {
            SuperShellEvent::Spawned { owner, .. }
            | SuperShellEvent::StdinBlocking { owner, .. }
            | SuperShellEvent::WatchPatternMatched { owner, .. }
            | SuperShellEvent::Exited { owner, .. } => owner.as_deref(),
        }
    }

    /// What this event has to tell the agent that owns the shell, or `None`
    /// when there is nothing to act on.
    ///
    /// One text for both readers: the injection the watcher sends down the
    /// running agent's channel, and the note the TUI queues for the wake-up it
    /// starts when that agent is idle — where the channel is gone by then, so
    /// the turn would otherwise begin with no idea what woke it.
    pub fn agent_note(&self) -> Option<String> {
        match self {
            SuperShellEvent::StdinBlocking {
                shell_id,
                prompt_hint,
                ..
            } => Some(format!(
                "[SuperShell '{}' is waiting for input. Prompt: '{}'. Use SuperShellWrite to respond or ask the user.]",
                shell_id,
                clean_notice_line(prompt_hint)
            )),
            SuperShellEvent::WatchPatternMatched {
                shell_id,
                pattern,
                matched_line,
                ..
            } => Some(format!(
                "[SuperShell '{}' matched watch_pattern '{}'. Output: '{}'. \
                This is an active wake-up — respond immediately with SuperShellWrite or ask the user.]",
                shell_id,
                pattern,
                clean_notice_line(matched_line)
            )),
            SuperShellEvent::Spawned { .. } | SuperShellEvent::Exited { .. } => None,
        }
    }

    /// The id of the shell this event is about.
    pub fn shell_id(&self) -> &str {
        match self {
            SuperShellEvent::Spawned { shell_id, .. }
            | SuperShellEvent::StdinBlocking { shell_id, .. }
            | SuperShellEvent::WatchPatternMatched { shell_id, .. }
            | SuperShellEvent::Exited { shell_id, .. } => shell_id,
        }
    }

    /// What the shell is doing, as far as a notice is concerned. `None` for the
    /// one event that is not a state (`Spawned`).
    ///
    /// The blocker detector fires again for as long as the prompt does not
    /// change — every few minutes, as many times as it takes — so a listener
    /// that painted a notice per event told the person the same thing over and
    /// over (reported 03-12). Comparing this state is what lets it say nothing
    /// when nothing has changed.
    pub fn state(&self) -> Option<SuperShellState> {
        match self {
            SuperShellEvent::Spawned { .. } => None,
            SuperShellEvent::StdinBlocking { prompt_hint, .. } => {
                Some(SuperShellState::WaitingForInput {
                    prompt_hint: prompt_hint.clone(),
                })
            }
            SuperShellEvent::WatchPatternMatched {
                pattern,
                matched_line,
                ..
            } => Some(SuperShellState::WatchMatched {
                pattern: pattern.clone(),
                line: matched_line.clone(),
            }),
            SuperShellEvent::Exited { exit_code, .. } => {
                Some(SuperShellState::Exited { exit_code: *exit_code })
            }
        }
    }
}

/// What one shell is doing, as last announced. Two events with the same state
/// say the same thing: the prompt on screen is the same, the pattern matched
/// the same line, the exit code did not move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuperShellState {
    /// The shell sits at a prompt, waiting for input.
    WaitingForInput { prompt_hint: String },
    /// A watch pattern matched this line.
    WatchMatched { pattern: String, line: String },
    /// The shell ended with this code.
    Exited { exit_code: i32 },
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
    /// Session id of the agent that spawned this shell. The registry broadcasts
    /// every shell of the process to every client, so a notice needs this to
    /// find the one agent that can write to it.
    pub owner: Option<String>,
    /// Ordered list of commands sent to this shell
    pub exec_index: Arc<Mutex<Vec<ExecEntry>>>,
    /// The half-typed line: what has been sent since the last Enter. The risk
    /// classifier reads it, so a line split across two writes is graded as one
    /// (lote 114, §5.3).
    pub typed: Arc<Mutex<TypedLine>>,
    /// Set when blocking detector fires; cleared when SuperShellWrite is called
    pub waiting_for_input: Arc<AtomicBool>,
    /// Custom patterns to watch for in output. When matched, triggers an active
    /// wake-up injection so the agent responds immediately.
    pub watch_patterns: Arc<Mutex<Vec<String>>>,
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
            owner: handle.owner.clone(),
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

/// Whether a shell spawned by `owner` may be read, typed into or killed by
/// `asker`. The registry is global, so one process with several sessions would
/// otherwise let any of them drive another's shell. A shell with no owner (one
/// started outside an agent) and an asker with no session (a plain tool
/// executor) stay as they were.
pub fn shell_belongs_to(owner: Option<&str>, asker: Option<&str>) -> bool {
    match (owner, asker) {
        (Some(owner), Some(asker)) => owner == asker,
        _ => true,
    }
}

/// The shell `shell_id`, if it is the asking session's.
fn owned_shell(
    shell_id: &str,
    asker: Option<&str>,
) -> anyhow::Result<SuperShellHandle> {
    let handle = global_shell_registry()
        .get(shell_id)
        .ok_or_else(|| anyhow::anyhow!("SuperShell not found: {}", shell_id))?;
    if !shell_belongs_to(handle.owner.as_deref(), asker) {
        return Err(anyhow::anyhow!(
            "SuperShell {} belongs to another session",
            shell_id
        ));
    }
    Ok(handle)
}

// =============================================================================
// spawn_supershell — PTY spawn with log tee task
// =============================================================================

/// Generate log path for a new shell: ~/.blazer/supershell/{id}.log
fn supershell_log_path(id: &str) -> anyhow::Result<PathBuf> {
    let dir = blazer_common::machine_guard::scratch_dir("supershell");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{}.log", id)))
}

/// Spawn a new interactive shell behind a PTY (cross-platform: bash/pwsh/powershell/cmd).
/// Returns a `SuperShellHandle` registered in `global_shell_registry()`.
pub async fn spawn_supershell(
    name: Option<String>,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> anyhow::Result<SuperShellHandle> {
    spawn_supershell_in_dir(name, injection_tx, None, None).await
}

/// Spawn a new interactive bash shell behind a PTY in `cwd` when provided.
/// `owner` is the session id of the agent that will write to it.
/// Returns a `SuperShellHandle` registered in `global_shell_registry()`.
///
/// On Unix spawns `bash --norc --noprofile`.
/// On Windows detects and spawns pwsh / powershell / cmd via `ShellKind::detect()`.
pub async fn spawn_supershell_in_dir(
    name: Option<String>,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cwd: Option<&std::path::Path>,
    owner: Option<String>,
) -> anyhow::Result<SuperShellHandle> {
    spawn_supershell_in_pty(name, injection_tx, cwd, owner, None).await
}

/// Same as [`spawn_supershell_in_dir`], inside the YOLO jail when there is one
/// (P5, lote 105).
///
/// The jail is the shell's parent process (`bwrap`), so the PTY is what the
/// person and the agent already talk to and nothing above this line has to
/// know: keystrokes reach the shell inside the jail, and its output reaches the
/// log.
pub async fn spawn_supershell_in_jail(
    name: Option<String>,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cwd: Option<&std::path::Path>,
    owner: Option<String>,
    jail: Option<&blazer_common::sandbox::AgentJail>,
) -> anyhow::Result<SuperShellHandle> {
    spawn_supershell_in_pty(name, injection_tx, cwd, owner, jail).await
}

async fn spawn_supershell_in_pty(
    name: Option<String>,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cwd: Option<&std::path::Path>,
    owner: Option<String>,
    jail: Option<&blazer_common::sandbox::AgentJail>,
) -> anyhow::Result<SuperShellHandle> {
    use blazer_common::sandbox::ShellKind;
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

    // Detect the platform shell and spawn it on the slave. Inside the jail the
    // same shell is the last thing on `bwrap`'s argv; the PTY is inherited all
    // the way down, so an interactive shell is still interactive.
    let shell = ShellKind::detect();
    let shell_args: Vec<String> = match shell {
        ShellKind::Bash => vec!["--norc".into(), "--noprofile".into()],
        ShellKind::Pwsh | ShellKind::PowerShell => {
            vec!["-NoProfile".into(), "-NoLogo".into(), "-NoExit".into()]
        }
        ShellKind::Cmd => Vec::new(),
    };
    let mut cmd = match jail {
        Some(jail) => {
            let start = cwd.unwrap_or(&jail.workspace);
            let invocation = blazer_common::sandbox::build_agent_jail(&shell_args, start, jail)?;
            let mut c = CommandBuilder::new(&invocation.program);
            c.args(&invocation.args);
            c
        }
        None => {
            let program = match shell {
                ShellKind::Bash => "bash",
                ShellKind::Pwsh => "pwsh",
                ShellKind::PowerShell => "powershell",
                ShellKind::Cmd => "cmd",
            };
            let mut c = CommandBuilder::new(program);
            if !shell_args.is_empty() {
                c.args(&shell_args);
            }
            c
        }
    };
    if let Some(cwd) = cwd {
        cmd.cwd(cwd);
    }
    // A build under test owns no place in the person's history: the shell
    // listed `~/.bash_history` on every run of the suite (lote 37). A normal
    // build keeps the real one, which is the point of a shell the person uses.
    // Inside the jail the history belongs to the jail (`--clearenv` would drop
    // this variable anyway, and the home it would write to is read-only).
    if jail.is_none() && blazer_common::machine_guard::active() {
        let history = log_path.with_file_name(format!("{id}.history"));
        cmd.env("HISTFILE", history);
    }
    let child = pair.slave.spawn_command(cmd)?;
    // Drop slave end — shell now owns it
    drop(pair.slave);

    // Take write/read ends of master
    let writer = pair.master.take_writer()?;
    let reader = pair.master.try_clone_reader()?;

    let exec_index: Arc<Mutex<Vec<ExecEntry>>> = Arc::new(Mutex::new(Vec::new()));
    let waiting_for_input = Arc::new(AtomicBool::new(false));

    // portable-pty creates Windows ConPTY with INHERIT_CURSOR. ConPTY then
    // emits CSI 6 n and waits for the host terminal to answer with a cursor
    // position before PowerShell becomes usable. SuperShell is the terminal
    // host here; without this handshake the log contained only `\x1b[6n`,
    // every command appeared to succeed (the bytes were queued), and no
    // command ever ran.
    #[cfg(target_os = "windows")]
    let (cursor_query_tx, cursor_query_rx) = tokio::sync::oneshot::channel::<()>();

    let handle = SuperShellHandle {
        id: id.clone(),
        name,
        log_path: log_path.clone(),
        started_at: Utc::now(),
        owner,
        exec_index: Arc::clone(&exec_index),
        typed: Arc::new(Mutex::new(TypedLine::default())),
        waiting_for_input: Arc::clone(&waiting_for_input),
        watch_patterns: Arc::new(Mutex::new(Vec::new())),
        stdin_writer: Arc::new(Mutex::new(writer)),
        _master: Arc::new(Mutex::new(pair.master)),
        _child: Arc::new(Mutex::new(child)),
        _tee_handle: Arc::new(Mutex::new(None)),
    };

    // Tee task: read PTY output → write to log file
    let log_path_tee = log_path.clone();
    let id_tee = id.clone();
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
        #[cfg(target_os = "windows")]
        let mut cursor_query_tx = Some(cursor_query_tx);
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    #[cfg(target_os = "windows")]
                    if buf[..n].windows(4).any(|window| window == b"\x1b[6n") {
                        if let Some(tx) = cursor_query_tx.take() {
                            let _ = tx.send(());
                        }
                    }
                    let _ = log_file.write_all(&buf[..n]);
                    let _ = log_file.flush();
                }
            }
        }
        // PTY closed → the shell process ended. If it wasn't already torn down by
        // `supershell_kill` (which removes it from the registry FIRST), this is a
        // NATURAL exit (the user typed `exit`, or a script finished): clean up now so
        // the handle doesn't leak and the blocking watcher self-terminates on its next
        // tick (it breaks when `registry.get()` is `None`). Still being present in the
        // registry is the guard against emitting a duplicate `Exited` after a kill.
        if let Some(handle) = global_shell_registry().get(&id_tee) {
            global_shell_registry().remove(&id_tee);
            global_shell_registry().broadcast(SuperShellEvent::Exited {
                shell_id: id_tee,
                exit_code: 0,
                owner: handle.owner,
            });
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

    #[cfg(target_os = "windows")]
    if tokio::time::timeout(std::time::Duration::from_secs(2), cursor_query_rx)
        .await
        .is_ok()
    {
        let mut writer = handle
            .stdin_writer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Row 1, column 1. SuperShell has no visible cursor of its own; ConPTY
        // only needs a syntactically valid CPR to finish initialization.
        let _ = writer.write_all(b"\x1b[1;1R");
        let _ = writer.flush();
    }

    global_shell_registry().insert(handle.clone());
    Ok(handle)
}

// =============================================================================
// supershell_write — write text to a running shell's stdin
// =============================================================================

/// The text to send for a `super_shell_write`, given whether to press Enter.
///
/// Submitting is the default. The tool used to press Enter only when the text
/// itself ended in a newline, and models send commands without one: on
/// 2026-10-07 the first five writes of a session went in without it, so each
/// command sat typed at the prompt until the next write supplied the Enter and
/// ran both glued together (`ls /tmp | head -3echo …` → "head: invalid option
/// -- e"). That one cause read as three bugs — output that "only flushes on the
/// next command", an `ssh` that "hangs", and "no recorded executions yet".
/// `submit: false` is the way to type without Enter (half a line, a key).
pub fn submitted_text(text: &str, submit: bool) -> std::borrow::Cow<'_, str> {
    if submit && !text.ends_with('\n') {
        std::borrow::Cow::Owned(format!("{text}\n"))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

/// What has been typed into a shell since the last Enter, as far as SuperShell
/// can tell.
///
/// A shell takes keystrokes, not commands. `super_shell_write` may type half a
/// line and press Enter in a later call, so the line that will run is the one
/// typed before it plus the one this write carries — and that whole line is
/// what the classifier grades.
///
/// The model keeps the cursor, so the keys that only move it (the arrows that
/// edit, Home, End, Delete, Backspace) are followed exactly: the line edited
/// with them is still the line that will run. Two keys cannot be followed
/// because the text they produce was never written by anyone: a Tab (the
/// shell completes the word) and the history arrows (the shell recalls a
/// previous order). They leave a **gap** — `before_gap` is what was typed
/// before them, `text` what was typed after — and `unclear` is reserved for
/// the keys nobody can follow at all (a function key, a bare escape, any
/// other control key: an open editor's keys land here, which is what keeps a
/// `vi` session on the high side of the classifier).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypedLine {
    /// The text before the first key that hid part of the line, kept exactly.
    before_gap: String,
    /// The text typed after the last such key, with the cursor inside it.
    text: String,
    /// Where the cursor is inside `text`, a char boundary.
    cursor: usize,
    /// A key nobody can follow was used: the line is graded as hidden, and
    /// the screen is not asked, because the screen cannot speak for a key
    /// that never reached the shell's line editor.
    unclear: bool,
    /// A Tab or a history arrow hid part of the line. The screen (the
    /// shell's own echo) may still show it whole; see [`line_on_the_screen`].
    hidden: bool,
}

/// The piece of a line no write carried: a Tab completion or a history recall
/// put text between `before` and `after` that SuperShell never typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenGap {
    before: String,
    after: String,
}

/// What one write does to the shell: nothing runs yet, or the line (or lines)
/// it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteRuns {
    Nothing,
    Runs {
        line: String,
        unclear: bool,
        /// A Tab or a history recall hid part of the line, and no weirder key
        /// was used: the shell's own echo may still show it whole
        /// ([`line_on_the_screen`]). `None` for a line that is either fully
        /// known or fully unreadable.
        gap: Option<ScreenGap>,
    },
}

impl TypedLine {
    /// The line this write runs, and the line the shell is left with.
    ///
    /// `wire` is the text exactly as it goes to the terminal, Enter included
    /// (LF on Unix, CR on Windows — both end a line here). `answering` is
    /// whether the shell's last line is a question: then the first line of this
    /// write is the answer to it, not command text, and it is not kept — a
    /// password must not sit in a buffer the reviewer or the session record
    /// could read.
    pub fn after_write(&self, wire: &str, answering: bool) -> (WriteRuns, TypedLine) {
        // The state of the line being built. When the write starts by
        // answering a question, the line begins empty (the answer is not
        // command text); otherwise it begins where the last write left it.
        let mut state = if answering {
            TypedLine::default()
        } else {
            self.clone()
        };
        let mut runs: Vec<(String, TypedLine)> = Vec::new();
        let mut unclear = false;
        // Only the first line of a write can be the answer to a question.
        let mut first_line = true;

        for piece in wire.split_inclusive(['\n', '\r']) {
            let ends_the_line = piece.ends_with('\n') || piece.ends_with('\r');
            let body = if ends_the_line {
                &piece[..piece.len() - 1]
            } else {
                piece
            };
            let this_line_is_an_answer = answering && first_line;

            if !this_line_is_an_answer {
                for key in keystrokes(body) {
                    match key {
                        // Ctrl-C abandons what was half typed; Ctrl-D closes
                        // the shell. Neither runs anything.
                        Key::Cancel => state = TypedLine::default(),
                        // The cursor keys and the two deletes are followed
                        // exactly: the line is still the line that will run.
                        Key::Char(ch) => {
                            let at = state
                                .cursor
                                .min(state.text.len());
                            state.text.insert(at, ch);
                            state.cursor = at + ch.len_utf8();
                        }
                        Key::Backspace => {
                            let at = state
                                .cursor
                                .min(state.text.len());
                            if at > 0 {
                                let before = state.text[..at]
                                    .char_indices()
                                    .next_back()
                                    .map(|(idx, _)| idx)
                                    .unwrap_or(0);
                                state.text.replace_range(before..at, "");
                                state.cursor = before;
                            }
                        }
                        Key::Delete => {
                            let at = state
                                .cursor
                                .min(state.text.len());
                            if at < state.text.len() {
                                let to = state.text[at..]
                                    .char_indices()
                                    .nth(1)
                                    .map(|(idx, _)| at + idx)
                                    .unwrap_or(state.text.len());
                                state.text.replace_range(at..to, "");
                            }
                        }
                        Key::Left => {
                            state.cursor = state
                                .cursor
                                .min(state.text.len());
                            if state.cursor > 0 {
                                state.cursor = state.text[..state.cursor]
                                    .char_indices()
                                    .next_back()
                                    .map(|(idx, _)| idx)
                                    .unwrap_or(0);
                            }
                        }
                        Key::Right => {
                            state.cursor = state
                                .cursor
                                .min(state.text.len());
                            state.cursor = state.text[state.cursor..]
                                .char_indices()
                                .nth(1)
                                .map(|(idx, _)| state.cursor + idx)
                                .unwrap_or(state.text.len());
                        }
                        Key::Home => state.cursor = 0,
                        Key::End => state.cursor = state.text.len(),
                        // A Tab completes text nobody wrote: the line keeps a
                        // gap, and what was typed before it stays as the
                        // anchor for reading the screen.
                        Key::Tab => {
                            state.before_gap.push_str(&state.text);
                            state.text.clear();
                            state.cursor = 0;
                            state.hidden = true;
                        }
                        // A history arrow recalls an order that replaces the
                        // line: nothing of the old one is left to anchor on,
                        // and the screen read falls back to the orders the
                        // shell already ran.
                        Key::Recall => {
                            state.before_gap.clear();
                            state.text.clear();
                            state.cursor = 0;
                            state.hidden = true;
                        }
                        // Any other escape or control key — a function key, a
                        // bare Esc, what an open editor takes: the line is
                        // not readable, and the screen is not asked.
                        Key::Weird => state.unclear = true,
                    }
                }
            }

            if ends_the_line {
                if !this_line_is_an_answer
                    && (state.unclear || state.hidden || !state.text.trim().is_empty())
                {
                    let mut line = state.before_gap.clone();
                    line.push_str(&state.text);
                    unclear |= state.unclear || state.hidden;
                    runs.push((line, state.clone()));
                }
                state = TypedLine::default();
                first_line = false;
            }
        }

        let runs = if runs.is_empty() {
            WriteRuns::Nothing
        } else {
            // A gap can be read off the screen only when it is the one line
            // this write runs and no weirder key is in it: with several lines
            // the shell's echo cannot say which of them the gap belongs to,
            // and any line with a weird key stays unreadable whatever the
            // screen shows. Unresolved, a gap grades like any unreadable
            // line (`WriteRuns::risk`).
            let gap = (runs.len() == 1 && runs[0].1.hidden && !runs[0].1.unclear).then(|| {
                ScreenGap {
                    before: runs[0].1.before_gap.clone(),
                    after: runs[0].1.text.clone(),
                }
            });
            WriteRuns::Runs {
                line: runs
                    .iter()
                    .map(|(line, _)| line.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                unclear,
                gap,
            }
        };
        (runs, state)
    }
}

/// One key of a write, as the line editor of a shell sees it. The escape
/// sequences a terminal sends for the cursor keys are spelled out; anything
/// else that is not plain text is [`Key::Weird`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Char(char),
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    /// The two history arrows: the line becomes an order the shell already
    /// ran, and no write carried it.
    Recall,
    Home,
    End,
    /// Ctrl-C or Ctrl-D: abandon the line, run nothing.
    Cancel,
    /// An escape or control key the model cannot follow.
    Weird,
}

/// The keys of a piece of a write, in the order they arrive. The wire is what
/// goes to the terminal, so the sequences are the terminal's own spellings —
/// `\u{1b}[D` for left, `\u{1b}OD` when the shell asked for application mode,
/// `\u{1b}[3~` for Delete — plus the control characters that are keys and not
/// text. Anything else that is not plain text is a key the model cannot
/// follow.
fn keystrokes(body: &str) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\u{1b}' => match chars.peek() {
                Some('[') => {
                    chars.next();
                    let mut params = String::new();
                    let final_byte = loop {
                        match chars.next() {
                            Some(c) if c.is_ascii_digit() || c == ';' => params.push(c),
                            Some(c) => break Some(c),
                            None => break None,
                        }
                    };
                    // A modified key (`\u{1b}[1;5C` is Ctrl-Right) moves by
                    // words, and following it as one step would leave the
                    // cursor somewhere it is not: it is one of the weird
                    // keys instead.
                    if params.contains(';') {
                        keys.push(Key::Weird);
                        continue;
                    }
                    match final_byte {
                        Some('A') | Some('B') => keys.push(Key::Recall),
                        Some('C') => keys.push(Key::Right),
                        Some('D') => keys.push(Key::Left),
                        Some('H') => keys.push(Key::Home),
                        Some('F') => keys.push(Key::End),
                        Some('~') => match params.as_str() {
                            "1" | "7" => keys.push(Key::Home),
                            "3" => keys.push(Key::Delete),
                            "4" | "8" => keys.push(Key::End),
                            _ => keys.push(Key::Weird),
                        },
                        _ => keys.push(Key::Weird),
                    }
                }
                Some('O') => {
                    chars.next();
                    match chars.next() {
                        Some('A') | Some('B') => keys.push(Key::Recall),
                        Some('C') => keys.push(Key::Right),
                        Some('D') => keys.push(Key::Left),
                        Some('H') => keys.push(Key::Home),
                        Some('F') => keys.push(Key::End),
                        _ => keys.push(Key::Weird),
                    }
                }
                // A bare escape — vi's way of leaving insert mode — or a
                // sequence nobody spells here.
                _ => keys.push(Key::Weird),
            },
            '\u{3}' | '\u{4}' => keys.push(Key::Cancel),
            '\u{7f}' | '\u{8}' => keys.push(Key::Backspace),
            '\t' => keys.push(Key::Tab),
            ch if ch.is_control() => keys.push(Key::Weird),
            ch => keys.push(Key::Char(ch)),
        }
    }
    keys
}

impl WriteRuns {
    /// The level of the line this write runs: the classifier's own, and at
    /// least `High` when the line could not be read. What hides itself is
    /// graded up — the design's own rule for `powershell -EncodedCommand` and
    /// `base64 -d | sh`, and a key nobody can follow is the same move: a
    /// command written where the classifier cannot see it. A line the screen
    /// could not corroborate arrives here still `unclear` and grades the
    /// same way.
    pub fn risk(&self, workspace_root: Option<&Path>) -> Option<crate::tools::RiskLevel> {
        use crate::tools::RiskLevel;
        match self {
            WriteRuns::Nothing => None,
            WriteRuns::Runs { line, unclear, .. } => {
                let level = crate::tools::classify_bash_command_in(line, workspace_root, None);
                Some(if *unclear {
                    level.max(RiskLevel::High)
                } else {
                    level
                })
            }
        }
    }
}

/// How much of the screen may be the prompt before an anchor stops being one.
/// A prompt is a short thing (`$ `, `ana@casa:~/src$ `); anything longer is
/// output the anchor landed inside, and a read that cannot tell them apart is
/// not a read to trust.
const SCREEN_PROMPT_LIMIT: usize = 80;

/// How much the screen may add inside a gap. A completion or a recalled order
/// is a word or a line; anything longer is a redraw the anchors cannot speak
/// for.
const SCREEN_GAP_LIMIT: usize = 400;

/// Whether what sits in front of an anchor looks like a prompt: nothing, or a
/// short line ending the way a prompt does (the shell's own characters, or
/// the `>` family). The same vocabulary `looks_like_prompt` and the echo
/// detector already speak.
fn screen_prompt_is_short(prompt: &str) -> bool {
    if prompt.chars().count() > SCREEN_PROMPT_LIMIT {
        return false;
    }
    let trimmed = prompt.trim_end();
    trimmed.is_empty()
        || trimmed
            .chars()
            .last()
            .is_some_and(|c| SHELL_PROMPT_ENDS.contains(&c) || c == '>')
}

/// The line the terminal is showing, when the screen can be trusted to be it
/// (decision of 13-12, tanda A5).
///
/// A Tab and the history arrows put text on the line that no write carried,
/// so the model cannot know it — but the shell echoes its own line, and the
/// echo is in the log. `tail` is the log's content since the last line break,
/// which is the prompt plus the line as displayed; the known text before and
/// after the gap anchors the read, and the read is taken only when both ends
/// corroborate:
///
/// - the text typed before the gap appears with a prompt in front of it, so
///   the line starts where the person's screen says it does;
/// - the display ends with what was typed after the gap (when something was);
/// - what the screen added in between is plain text and short — a completion
///   or a redraw, not a screenful;
/// - a history recall, where nothing of the line is known, matches one of the
///   orders this shell already ran, which is what a recall is.
///
/// Anything else is `None`, and the gap keeps the High of an unreadable line:
/// reading the screen is only allowed to make a line *known*, never to guess.
pub(crate) fn line_on_the_screen(
    tail: &str,
    runs: &WriteRuns,
    executions: &[ExecEntry],
) -> Option<String> {
    let WriteRuns::Runs {
        gap: Some(gap), ..
    } = runs
    else {
        return None;
    };
    // The display as it stands: ANSI gone, and after the last `\r` — a
    // redraw is `\r` plus a clear-to-end, and what follows it is the line.
    let mut screen = strip_ansi(tail);
    if let Some(at) = screen.rfind('\r') {
        screen = screen[at + '\r'.len_utf8()..].to_string();
    }
    if !gap.before.is_empty() {
        let at = screen.rfind(gap.before.as_str())?;
        if !screen_prompt_is_short(&screen[..at]) {
            return None;
        }
        if !gap.after.is_empty() && !screen.ends_with(gap.after.as_str()) {
            return None;
        }
        let middle_end = screen.len().saturating_sub(gap.after.len());
        let middle = &screen[at + gap.before.len()..middle_end];
        if middle.chars().any(|c| c.is_control()) || middle.chars().count() > SCREEN_GAP_LIMIT {
            return None;
        }
        return Some(screen[at..].to_string());
    }
    // A history recall: the line is one of the orders this shell already ran,
    // newest first, plus whatever was typed after recalling it.
    for execution in executions.iter().rev() {
        let order = execution.command.lines().last().unwrap_or("").trim_end();
        if order.is_empty() {
            continue;
        }
        let mut expected = String::with_capacity(order.len() + gap.after.len());
        expected.push_str(order);
        expected.push_str(gap.after.as_str());
        if !screen.ends_with(expected.as_str()) {
            continue;
        }
        let prompt = &screen[..screen.len() - expected.len()];
        if screen_prompt_is_short(prompt) {
            return Some(expected);
        }
    }
    None
}

/// The shell's screen: the log's content since the last line break, which is
/// the prompt and the line under it. Read at the moment a write is about to
/// run, so what the echo says is what the terminal shows **before** the Enter
/// goes in — the completion of an earlier write is there, and the Enter's own
/// echo is not, which is exactly the line that will run.
async fn the_screen(handle: &SuperShellHandle) -> String {
    let Ok(log) = tokio::fs::read_to_string(&handle.log_path).await else {
        return String::new();
    };
    match log.rfind(['\n']) {
        Some(at) => log[at + 1..].to_string(),
        None => log,
    }
}

/// Whether a line, the last the shell wrote, asks for an **answer** — a
/// password, a `[y/N]`, a `Continue?` — instead of the rest of a command.
///
/// Two kinds of line are the shell talking to itself, not asking: its own
/// prompt (a bare `$ `, `# `, `❯`) and SuperShell's own `[EXEC …]` marker. And
/// the continuation prompt is the opposite of an answer: bash's `> ` and
/// PowerShell's `>> ` mean the command is half sent, so what is typed there is
/// still command text and must be graded.
fn asks_for_an_answer(line: &str, executions: &[ExecEntry]) -> bool {
    let clean = strip_ansi(line);
    let trimmed = clean.trim();
    if trimmed.is_empty() || trimmed.ends_with('>') {
        return false;
    }
    line_waits_for_input(&clean, executions)
}

/// Whether the shell's last line is a question it wants an answer to.
///
/// Read from the shell's own log: the PTY echo is the only place a prompt
/// exists, and the tool has no other way to know that `sudo` is now asking for
/// a password. An answer to that question is neither graded nor kept, which is
/// what keeps a password out of a reviewer's request and out of the session
/// record.
async fn the_shell_is_asking(handle: &SuperShellHandle) -> bool {
    let Ok(log) = tokio::fs::read_to_string(&handle.log_path).await else {
        return false;
    };
    let last = log
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    if is_exec_marker(last) {
        return false;
    }
    let executions = handle
        .exec_index
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    asks_for_an_answer(last, &executions)
}

/// The level a `super_shell_write` will be judged by: the line it runs, with
/// the half-typed line before it. `None` when nothing runs yet (a partial line,
/// an answer to a question the shell is asking) and when the shell is not there
/// to ask — that write fails on its own.
pub async fn write_risk(
    shell_id: &str,
    text: &str,
    submit: bool,
    workspace_root: Option<&Path>,
) -> Option<crate::tools::RiskLevel> {
    let handle = global_shell_registry().get(shell_id)?;
    let answering = the_shell_is_asking(&handle).await;
    let wire = submitted_text(text, submit);
    let typed = handle
        .typed
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let (runs, _) = typed.after_write(&wire, answering);
    // A line the model could not follow (a Tab, a history arrow) is read off
    // the terminal's own echo when that corroborates both ends: only then is
    // it graded as itself, and otherwise it keeps the High of an unreadable
    // line (decision of 13-12, tanda A5).
    if let WriteRuns::Runs {
        gap: Some(_), ..
    } = runs
    {
        let screen = the_screen(&handle).await;
        let executions = handle
            .exec_index
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(line) = line_on_the_screen(&screen, &runs, &executions) {
            return Some(crate::tools::classify_bash_command_in(
                &line, workspace_root, None,
            ));
        }
    }
    runs.risk(workspace_root)
}

/// Keep what this write typed. The write and the risk read share one function
/// (`TypedLine::after_write`), so what is graded and what the shell remembers
/// cannot drift apart.
async fn note_what_was_typed(handle: &SuperShellHandle, wire: &str) {
    let answering = the_shell_is_asking(handle).await;
    let mut typed = handle.typed.lock().unwrap_or_else(|e| e.into_inner());
    let (_, next) = typed.after_write(wire, answering);
    *typed = next;
}

/// Write text to a running shell's stdin.
/// If text ends with '\n' (i.e., a submitted command), inserts an execution
/// marker into the log and records it in exec_index. Clears waiting_for_input.
///
/// `watch_patterns`: optional list of strings to watch for in the output.
/// When any pattern is found, an active wake-up injection is sent to the agent
/// so it responds immediately (e.g., "do you want to continue?", "Proceed?").
pub async fn supershell_write(
    shell_id: &str,
    text: &str,
    watch_patterns: Option<&[String]>,
    asker: Option<&str>,
) -> anyhow::Result<String> {
    use std::sync::atomic::Ordering;

    let handle = owned_shell(shell_id, asker)?;

    // Update watch_patterns if provided
    if let Some(patterns) = watch_patterns {
        if !patterns.is_empty() {
            let mut current = handle.watch_patterns.lock().unwrap();
            // Merge: add new patterns, avoid duplicates
            for p in patterns {
                if !current.iter().any(|existing| existing == p) {
                    current.push(p.clone());
                }
            }
        }
    }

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

        // Write command to PTY stdin. A terminal Enter key is CR on Windows;
        // feeding LF to PowerShell under ConPTY leaves it at the continuation
        // prompt (`>>`) instead of executing the line. Unix shells consume LF.
        #[cfg(target_os = "windows")]
        let wire_text = format!("{}\r", text.strip_suffix('\n').unwrap_or(text));
        #[cfg(not(target_os = "windows"))]
        let wire_text = text.to_string();
        {
            let mut writer = handle.stdin_writer.lock().unwrap();
            writer.write_all(wire_text.as_bytes())?;
            writer.flush()?;
        }
        note_what_was_typed(&handle, text).await;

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
        note_what_was_typed(&handle, text).await;
        Ok(format!(
            "Written {} bytes to shell {}.",
            text.len(),
            shell_id
        ))
    }
}

// Prompt suffixes that indicate the shell is waiting for user input.
const PROMPT_SUFFIXES: &[&str] = &[
    // Confirmation prompts
    "[y/n]",
    "[y/n] ",
    "[Y/n]",
    "[Y/n] ",
    "[n/Y]",
    "[n/Y]",
    "[yes/no]",
    "[yes/no] ",
    "(y/n)",
    "(Y/N)",
    "Proceed? ",
    "Continue? ",
    "Apply? ",
    "Are you sure? ",
    "Do you want to continue? ",
    "Do you want to proceed? ",
    // Generic prompt endings
    ": ",
    "? ",
    "> ",
    "$ ",
    "# ",
    // Package manager prompts
    "hit: ",
    "skip: ",
    "no: ",
];

/// Keywords that strongly indicate a prompt asking for input.
const PROMPT_KEYWORDS: &[&str] = &[
    "password",
    "passphrase",
    "pin:",
    "pin code",
    "enter passphrase",
    "enter password",
    "authentication",
    "sudo password",
    "press enter",
    "press return",
    "hit enter",
    "hit return",
    "any key to continue",
    "press any key",
];

/// New content appended since a byte offset carried from a previous scan tick.
///
/// `last_read_pos` is a byte offset saved on a prior tick. If the log was
/// truncated/rotated, or a read returned a shorter string than before (e.g. a
/// partial-UTF-8 read failed and defaulted to `""`), a raw `content[pos..]` slice
/// would PANIC ("byte index out of bounds" / not a char boundary) and silently kill
/// the watcher task. `get()` turns a stale/invalid offset into a harmless no-op.
fn content_since(content: &str, last_read_pos: usize) -> &str {
    content.get(last_read_pos..).unwrap_or("")
}

/// Strip ANSI/VT100 escape sequences from a string.
/// Handles the common `\x1b[...m` (SGR) and `\x1b[...J/K/H` (cursor) forms.
pub(crate) fn strip_ansi(s: &str) -> String {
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

/// The characters a shell's primary prompt ends with (`bash-5.3$ `, `# ` for
/// root, `% ` for zsh, the `❯` of the modern prompts). A line that ends on one
/// of these and has nothing after it is the shell sitting at its prompt.
const SHELL_PROMPT_ENDS: &[char] = &['$', '#', '%', '❯'];

/// Check if a line looks like an interactive prompt waiting for user input.
///
/// Uses a multi-signal approach:
/// 1. Strong keyword match (password, passphrase, etc.) — always true
/// 2. The shell's own prompt, standing alone — always false
/// 3. Suffix match against known prompt patterns
/// 4. Heuristic: line is short (<80 chars) and ends with common prompt chars
pub fn looks_like_prompt(line: &str) -> bool {
    let clean = strip_ansi(line);
    if clean.trim().is_empty() {
        return false;
    }
    let lower = clean.to_lowercase();
    let trimmed = clean.trim();

    // Strong keyword match — these always indicate a prompt
    if PROMPT_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
        return true;
    }

    // The prompt itself, with nothing after it, is not a question. bash prints
    // `bash-5.3$ ` again as soon as the command it was running ends, and the
    // detector read that as "waiting for input" and woke the agent for a shell
    // that was simply ready for the next order (reported 03-12). `> ` stays a
    // prompt: that is PS2, and bash only shows it mid-command.
    if trimmed.chars().last().is_some_and(|c| SHELL_PROMPT_ENDS.contains(&c)) {
        return false;
    }

    // Suffix match
    if PROMPT_SUFFIXES.iter().any(|p| lower.ends_with(p)) {
        return true;
    }

    // Heuristic: short line ending with common interactive prompt characters
    // This catches custom prompts not in our list
    if trimmed.len() < 100 {
        let last_char = trimmed.chars().last().unwrap_or(' ');
        if last_char == ':' || last_char == '?' || last_char == '>' {
            // But exclude lines that look like log output (contain timestamps, brackets, etc.)
            let has_timestamp = lower.contains("error")
                || lower.contains("warn")
                || lower.contains("info")
                || lower.contains("debug");
            if !has_timestamp {
                return true;
            }
        }
    }

    false
}

/// Whether this line is the terminal repeating an order SuperShell just wrote.
///
/// A PTY echoes what is typed into it, so the log carries the order itself
/// (`bash-5.3$ sleep 5; echo done`) before any output does. That line is neither
/// the answer to the order nor a question about it: it is the order. Only the
/// most recent execution counts — the echo of a write arrives as it is written,
/// not later — and the text before it has to be the prompt, so an output line
/// that ends with the same words as the command is left alone.
fn echoes_the_order_just_written(line: &str, executions: &[ExecEntry]) -> bool {
    let Some(last) = executions.last() else {
        return false;
    };
    let command = last.command.lines().last().unwrap_or("").trim_end();
    if command.is_empty() {
        return false;
    }
    let clean = strip_ansi(line);
    let Some(prompt) = clean.trim_end().strip_suffix(command) else {
        return false;
    };
    let prompt = prompt.trim_end();
    prompt.is_empty()
        || prompt
            .chars()
            .last()
            .is_some_and(|c| SHELL_PROMPT_ENDS.contains(&c) || c == '>')
}

/// Whether this line, the last the shell wrote, is asking for something.
///
/// The one decision the blocking detector makes, kept out of the polling loop
/// so it can be read (and tested) as a sequence: an order SuperShell wrote, the
/// echo of it, the prompt, the output. `executions` is what SuperShell itself
/// wrote to this shell.
pub fn line_waits_for_input(line: &str, executions: &[ExecEntry]) -> bool {
    if echoes_the_order_just_written(line, executions) {
        return false;
    }
    looks_like_prompt(line)
}

/// Longest snippet of shell output a notice carries. A notice is a status, not
/// a transcript.
pub const NOTICE_MAX_CHARS: usize = 200;

/// One clean, short line out of whatever a PTY log holds.
///
/// A full-screen program repaints with cursor moves and no newlines, so what
/// looks like "the last line" of the log can be a whole screen: escape
/// sequences, box drawing and all. The tail is kept, because that is where a
/// repainting program leaves the prompt the notice is about.
pub fn clean_notice_line(text: &str) -> String {
    let collapsed = strip_ansi(text)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= NOTICE_MAX_CHARS {
        return collapsed;
    }
    // `…` plus NOTICE_MAX_CHARS - 1: the clamp holds for the whole string.
    let tail: String = collapsed
        .chars()
        .skip(collapsed.chars().count() - (NOTICE_MAX_CHARS - 1))
        .collect();
    format!("…{tail}")
}

/// Check if any watch_pattern matches in a line (case-insensitive substring match).
/// Returns the first matching pattern, if any.
fn matches_watch_pattern(line: &str, patterns: &[String]) -> Option<String> {
    let lower = line.to_lowercase();
    patterns.iter().find_map(|p| {
        if lower.contains(&p.to_lowercase()) {
            Some(p.clone())
        } else {
            None
        }
    })
}

/// Whether a log line is SuperShell's own bookkeeping — the
/// `[EXEC n | date | order]` marker it writes before every order — and not
/// output the command produced.
///
/// Review of lot 66 (B6): the marker carries the whole order, so the
/// `watch_patterns` scan used to match the order itself the moment it was
/// written (`echo "Proceed?"` fired a `Proceed?` watch before anything ran).
fn is_exec_marker(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("[EXEC ") && trimmed.ends_with(']')
}

/// One pass of the `watch_patterns` scan over the lines a shell wrote.
///
/// The marker SuperShell writes and the echo the terminal repeats are
/// bookkeeping, not output: a pattern that matches either says nothing about
/// what the command printed. Returns the pattern and the clean line, in the
/// order the lines arrived.
fn watch_pattern_hits(
    lines: &[&str],
    patterns: &[String],
    executions: &[ExecEntry],
) -> Vec<(String, String)> {
    let mut hits = Vec::new();
    for line in lines {
        let stripped = strip_ansi(line);
        if is_exec_marker(&stripped) || echoes_the_order_just_written(&stripped, executions) {
            continue;
        }
        if let Some(matched_pattern) = matches_watch_pattern(&stripped, patterns) {
            hits.push((matched_pattern, clean_notice_line(&stripped)));
        }
    }
    hits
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
        let mut last_read_pos: usize = 0; // Track position in log for watch_pattern scanning
                                          // 3 ticks × 2s = 6s of no change before firing
        let no_change_threshold = 3u32;

        loop {
            tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;

            // If shell no longer in registry, stop watching
            let handle = match global_shell_registry().get(&shell_id) {
                Some(h) => h,
                None => break,
            };

            // Do not rely exclusively on PTY EOF for natural-exit cleanup.
            // ConPTY can keep its output reader open until the master is
            // dropped, while the master stays alive because this registry
            // still owns the handle: a lifecycle cycle. Polling the child
            // breaks it and also preserves the real exit code.
            let exited = handle
                ._child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_wait()
                .ok()
                .flatten();
            if let Some(status) = exited {
                global_shell_registry().remove(&shell_id);
                global_shell_registry().broadcast(SuperShellEvent::Exited {
                    shell_id: shell_id.clone(),
                    exit_code: status.exit_code() as i32,
                    owner: handle.owner.clone(),
                });
                #[cfg(target_os = "windows")]
                std::thread::spawn(move || drop(handle));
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

            // Scan for watch_patterns whenever the log grows (even if not a prompt)
            if current_size > last_read_pos as u64 {
                let content = tokio::fs::read_to_string(&log_path)
                    .await
                    .unwrap_or_default();
                let content_bytes = content.len();
                let new_lines: Vec<&str> = content_since(&content, last_read_pos).lines().collect();

                // Get current watch_patterns from handle
                let patterns = handle.watch_patterns.lock().unwrap().clone();
                let executions = handle
                    .exec_index
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();

                if !patterns.is_empty() {
                    for (matched_pattern, matched_line) in
                        watch_pattern_hits(&new_lines, &patterns, &executions)
                    {
                        let event = SuperShellEvent::WatchPatternMatched {
                            shell_id: shell_id.clone(),
                            pattern: matched_pattern,
                            matched_line,
                            owner: handle.owner.clone(),
                        };
                        let note = event.agent_note();
                        global_shell_registry().broadcast(event);

                        if let (Some(tx), Some(note)) = (injection_tx.as_ref(), note) {
                            let _ = tx.send(note);
                        }
                    }
                }

                last_read_pos = content_bytes;
            }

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

            if !line_waits_for_input(
                &last_line,
                &handle
                    .exec_index
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            ) {
                continue;
            }

            let prompt_hint = clean_notice_line(&last_line);
            if prompt_hint.is_empty() {
                continue;
            }

            // Fire blocking event
            waiting.store(true, Ordering::Release);
            unchanged_ticks = 0;

            let event = SuperShellEvent::StdinBlocking {
                shell_id: shell_id.clone(),
                prompt_hint,
                owner: handle.owner.clone(),
            };
            let note = event.agent_note();
            global_shell_registry().broadcast(event);

            if let (Some(tx), Some(note)) = (injection_tx.as_ref(), note) {
                let _ = tx.send(note);
            }
        }
    });
}

// =============================================================================
// supershell_read — read output from a shell's log
// =============================================================================

/// Read output from a shell's log.
///
/// `execution`: None = read from absolute `offset` (raw mode).
///              Some(-1) = last execution, Some(-2) = second-to-last,
///              Some(N) where N>0 = Nth execution (1-based).
///              Some(0) is treated as raw offset (same as None).
/// `offset`: line offset within the selected scope (0 = start of scope).
/// `max_lines`: maximum lines to return.
pub async fn supershell_read(
    shell_id: &str,
    execution: Option<i64>,
    offset: usize,
    max_lines: usize,
    asker: Option<&str>,
) -> anyhow::Result<String> {
    let handle = owned_shell(shell_id, asker)?;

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

            // Validate exec.line is within log bounds
            if exec.line >= total && total > 0 {
                return Ok(format!(
                    "[Reading exec #{}: '{}' — log has shrunk since execution was recorded \
                    (exec at line {}, log has {} lines). Returning last 10 lines.]\n{}",
                    exec.number,
                    exec.command,
                    exec.line,
                    total,
                    all_lines[total.saturating_sub(10)..].join("\n")
                ));
            }

            let header = format!(
                "[Reading exec #{}: '{}' started at line {}]",
                exec.number, exec.command, exec.line
            );
            let start = exec.line.saturating_add(offset);
            // Bound this exec's window by the NEXT exec's start line, so a large
            // max_lines doesn't bleed later executions' output into this one.
            let exec_end = idx
                .get(exec_pos + 1)
                .map(|e| e.line)
                .unwrap_or(total)
                .min(total);
            let end = (start + max_lines).min(exec_end);

            if start >= exec_end {
                return Ok(format!(
                    "{}\n[Offset {} beyond exec output ({} lines). No more output.]",
                    header,
                    offset,
                    exec_end.saturating_sub(exec.line)
                ));
            }

            let lines = all_lines[start..end].join("\n");
            return Ok(format!("{}\n{}", header, lines));
        }
    };

    let clamped_start = start_line.min(total);
    let end = (start_line + max_lines).min(total);
    let lines = all_lines[clamped_start..end].join("\n");
    Ok(format!(
        "[Shell {} — lines {}-{} of {}]\n{}",
        shell_id, clamped_start, end, total, lines
    ))
}

// =============================================================================
// supershell_list_executions — list all recorded executions for a shell
// =============================================================================

/// List all recorded executions for a shell with timestamps and log positions.
pub async fn supershell_list_executions(
    shell_id: &str,
    asker: Option<&str>,
) -> anyhow::Result<String> {
    let handle = owned_shell(shell_id, asker)?;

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
pub async fn supershell_kill(shell_id: &str, asker: Option<&str>) -> anyhow::Result<String> {
    let handle = owned_shell(shell_id, asker)?;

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

    // Force-kill if `exit` didn't take. A shell BLOCKED on a foreground process (or
    // waiting on stdin) never processes the `exit` above and would survive — dropping
    // the PTY master alone does not guarantee the child dies. The shell runs with
    // job control in a session of its own, so the foreground job is in a group of
    // its own: stopping the tree means signalling the session, not the shell alone.
    {
        let pid = {
            let mut child = handle._child.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(child.try_wait(), Ok(Some(_))) {
                None
            } else {
                child.process_id()
            }
        };
        if let Some(pid) = pid {
            process_tree::signal_session(pid, true);
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            while tokio::time::Instant::now() < deadline {
                let exited = {
                    let mut child = handle._child.lock().unwrap_or_else(|e| e.into_inner());
                    matches!(child.try_wait(), Ok(Some(_)))
                };
                if exited {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            process_tree::signal_session(pid, false);
        }
        let mut child = handle._child.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
        }
        let _ = child.try_wait(); // best-effort reap; final reap happens on drop
    }

    // Remove from registry first — watcher task will exit on its next tick.
    // After this point the only Arc clone keeping _master alive is the local `handle`.
    global_shell_registry().remove(shell_id);

    // Broadcast exit event (after remove so subscribers see the shell is already gone)
    global_shell_registry().broadcast(SuperShellEvent::Exited {
        shell_id: shell_id.to_string(),
        exit_code: 0,
        owner: handle.owner.clone(),
    });

    // Abort the tee task (belt-and-suspenders; it may already be exiting)
    {
        let mut tee = handle._tee_handle.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tee_handle) = tee.take() {
            tee_handle.abort();
        }
    }

    // Dropping the last ConPTY master calls ClosePseudoConsole. On Windows that
    // call can block while its output pipe is still being drained (observed
    // live: Exited was broadcast, but this tool never emitted ToolCompleted).
    // Keep that OS cleanup off the async worker and, crucially, off the result
    // path. The detached thread is allowed to finish when ConPTY unblocks; the
    // shell has already been killed and removed from the registry.
    #[cfg(target_os = "windows")]
    std::thread::spawn(move || drop(handle));
    #[cfg(not(target_os = "windows"))]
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

    /// The shell registry is global: without this, a session could read, type
    /// into or kill the shell another session is working in.
    #[test]
    fn a_shell_belongs_to_the_session_that_spawned_it() {
        assert!(shell_belongs_to(Some("sesion-a"), Some("sesion-a")));
        assert!(!shell_belongs_to(Some("sesion-a"), Some("sesion-b")));
        // A shell started outside any agent is nobody's in particular, and an
        // asker with no session cannot be told apart: both stay open.
        assert!(shell_belongs_to(None, Some("sesion-b")));
        assert!(shell_belongs_to(Some("sesion-a"), None));
    }

    /// A shell that waits for input must reach the agent that writes to it
    /// with the words that tell it how to answer. The panel notice and the
    /// wake-up carry the same ones, so both read them from here.
    #[test]
    fn a_blocking_event_says_which_shell_and_how_to_answer() {
        let event = SuperShellEvent::StdinBlocking {
            shell_id: "shell-9".into(),
            prompt_hint: "[sudo] password: ".into(),
            owner: Some("sub-a".into()),
        };

        let note = event.agent_note().expect("a blocking shell has something to say");

        assert!(note.contains("shell-9"), "{note:?}");
        assert!(note.contains("[sudo] password:"), "{note:?}");
        assert!(note.contains("SuperShellWrite"), "{note:?}");
    }

    /// A spawn and an exit are state the agent set off or can read from the
    /// registry: neither is a reason to start a turn.
    #[test]
    fn events_with_nothing_to_say_have_no_note() {
        let spawned = SuperShellEvent::Spawned {
            shell_id: "shell-1".into(),
            name: None,
            log_path: "/tmp/log".into(),
            owner: Some("sub-a".into()),
        };
        let exited = SuperShellEvent::Exited {
            shell_id: "shell-1".into(),
            exit_code: 0,
            owner: Some("sub-a".into()),
        };

        assert!(spawned.agent_note().is_none());
        assert!(exited.agent_note().is_none());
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
            owner: Some("sub-a".into()),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("stdin_blocking"), "json: {json}");
        assert!(json.contains("\"owner\":\"sub-a\""), "json: {json}");
    }

    /// A shell at its own prompt is ready for the next order, not waiting on
    /// this one: bash prints `bash-5.3$ ` again when the command it was running
    /// ended. Sol saw the false alert on 03-12, right after launching a command
    /// that then finished fine.
    #[test]
    fn the_shells_own_prompt_is_not_a_request_for_input() {
        assert!(!looks_like_prompt("bash-5.3$ "));
        assert!(
            !looks_like_prompt("\x1b[1;32msol@casa\x1b[0m:\x1b[1;34m~/src\x1b[0m$ "),
            "a coloured prompt is the same prompt"
        );
        // The rule does not cost a real question: it still asks.
        assert!(looks_like_prompt("Continue? [Y/n] "));
    }

    /// The real sequence, as it lands in the log: the order SuperShell wrote,
    /// the echo the terminal repeats of it, the prompt, and then the output.
    /// None of the first three is an answer or a request.
    ///
    /// Review of lot 66 (B6): the old version used `sleep 5; echo done`, and
    /// none of its lines would have been a prompt even without the echo rule,
    /// so it never exercised `echoes_the_order_just_written`. The orders here
    /// end in `?` and `:`, which `looks_like_prompt` reads as a question.
    #[test]
    fn the_echo_of_the_order_and_the_prompt_ask_nothing() {
        let executions = vec![ExecEntry {
            number: 1,
            line: 0,
            command: "echo Proceed?".to_string(),
            timestamp: chrono::Utc::now(),
        }];

        for line in [
            "bash-5.3$ echo Proceed?",
            "bash-5.3$",
            "bash-5.3$ ",
        ] {
            assert!(
                !line_waits_for_input(line, &executions),
                "this line asks for nothing: {line:?}"
            );
        }
        // The same text with no prompt in front of it is output: the docstring
        // promises that only the prompt plus the order is the echo.
        assert!(
            line_waits_for_input("Almost done:", &executions),
            "an output line that ends like an order is still output"
        );

        // The output of the order is not a question either.
        assert!(!line_waits_for_input("done", &executions));

        // What does ask is still caught, echo or no echo.
        assert!(line_waits_for_input("Continue? [Y/n] ", &executions));
        assert!(line_waits_for_input("[sudo] password for sol: ", &executions));
    }

    /// Review of lot 66 (B6): the `[EXEC n | date | order]` marker SuperShell
    /// writes before every order carries the whole order, so the
    /// `watch_patterns` scan read it as output: `echo "Proceed?"` fired a
    /// `Proceed?` watch the moment it was written, before anything ran.
    #[test]
    fn the_exec_marker_and_the_echo_are_not_watched() {
        let executions = vec![ExecEntry {
            number: 1,
            line: 0,
            command: "echo \"Proceed?\"".to_string(),
            timestamp: chrono::Utc::now(),
        }];
        let patterns = vec!["Proceed?".to_string()];
        let lines = [
            "[EXEC 1 | 2026-12-03T10:00:00Z | echo \"Proceed?\"]",
            "bash-5.3$ echo \"Proceed?\"",
            "Proceed?",
        ];

        let hits = watch_pattern_hits(&lines, &patterns, &executions);

        assert_eq!(
            hits.len(),
            1,
            "only the command's own output is an answer: {hits:?}"
        );
        assert_eq!(hits[0].0, "Proceed?");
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

        let result = supershell_write(&handle.id, "echo hello\n", None, None).await;
        assert!(result.is_ok(), "write failed: {:?}", result.err());

        // Give tee task time to write to log
        tokio::time::sleep(tokio::time::Duration::from_millis(300)).await;

        let index = handle.exec_index.lock().unwrap();
        assert_eq!(index.len(), 1, "expected 1 exec entry, got {}", index.len());
        assert_eq!(index[0].command, "echo hello");

        global_shell_registry().remove(&handle.id);
    }

    /// What models actually send: a command with no trailing newline.
    #[tokio::test]
    async fn a_command_without_a_newline_still_runs_and_shows_its_output() {
        let handle = spawn_supershell(None, None).await.unwrap();
        tokio::time::sleep(tokio::time::Duration::from_millis(150)).await;

        let text = submitted_text("echo NO_NEWLINE_MARKER_42", true);
        supershell_write(&handle.id, &text, None, None).await.unwrap();
        // Waiting for the marker, not for a nap: a shell that has just started
        // on a Windows runner takes longer than the 500 ms this used to sleep,
        // and the read came back with only the exec notice (06-12 run).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut out = String::new();
        while std::time::Instant::now() < deadline {
            out = supershell_read(&handle.id, Some(-1), 0, 100, None)
                .await
                .unwrap_or_default();
            if strip_ansi(&out)
                .lines()
                .any(|line| line.trim() == "NO_NEWLINE_MARKER_42")
            {
                break;
            }
            tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        }

        let executions = handle.exec_index.lock().unwrap().len();
        // Close the shell BEFORE asserting: a failing assertion with the PTY
        // still open leaves the reader task blocked and hangs the whole suite.
        let _ = supershell_kill(&handle.id, None).await;

        assert_eq!(executions, 1, "recorded as an execution");
        let clean = strip_ansi(&out);
        assert!(
            clean.lines().any(|l| l.trim() == "NO_NEWLINE_MARKER_42"),
            "the output is there without a second command: {out}"
        );
        assert_eq!(
            submitted_text("half a line", false),
            "half a line",
            "submit=false types only"
        );
    }

    #[tokio::test]
    async fn read_returns_log_content() {
        let handle = spawn_supershell(None, None).await.unwrap();
        tokio::time::sleep(tokio::time::Duration::from_millis(150)).await;

        supershell_write(&handle.id, "echo test_marker_xyz\n", None, None)
            .await
            .unwrap();
        tokio::time::sleep(tokio::time::Duration::from_millis(400)).await;

        let result = supershell_read(&handle.id, None, 0, 100, None).await.unwrap();
        assert!(result.len() > 0, "read returned nothing: {:?}", result);

        global_shell_registry().remove(&handle.id);
    }

    #[tokio::test]
    async fn list_executions_shows_commands() {
        let handle = spawn_supershell(None, None).await.unwrap();
        tokio::time::sleep(tokio::time::Duration::from_millis(150)).await;

        supershell_write(&handle.id, "echo first\n", None, None)
            .await
            .unwrap();
        supershell_write(&handle.id, "echo second\n", None, None)
            .await
            .unwrap();

        let result = supershell_list_executions(&handle.id, None).await.unwrap();
        assert!(result.contains("echo first"), "missing first: {result}");
        assert!(result.contains("echo second"), "missing second: {result}");

        // Clean teardown: kill the shell so the PTY closes and the tee blocking-read
        // task gets EOF. Just removing it from the registry (the old bug) left that
        // task blocked, so the tokio runtime couldn't shut down → the suite hung.
        let _ = supershell_kill(&handle.id, None).await;
    }

    #[tokio::test]
    async fn kill_removes_from_registry() {
        let handle = spawn_supershell(None, None).await.unwrap();
        let id = handle.id.clone();
        assert!(global_shell_registry().get(&id).is_some());

        let result = supershell_kill(&id, None).await;
        assert!(result.is_ok(), "kill failed: {:?}", result.err());

        // Registry entry removed
        assert!(
            global_shell_registry().get(&id).is_none(),
            "shell still in registry after kill"
        );
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn windows_shell_answers_cursor_query_runs_commands_and_kills() {
        let handle = spawn_supershell(None, None).await.unwrap();
        let id = handle.id.clone();
        supershell_write(&id, "Write-Output ('BLAZER_' + 'CONPTY_READY')\n", None, None)
            .await
            .unwrap();

        let output = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let text = tokio::fs::read_to_string(&handle.log_path)
                    .await
                    .unwrap_or_default();
                if text.contains("BLAZER_CONPTY_READY") {
                    break text;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("PowerShell never completed the ConPTY cursor handshake");
        assert!(output.contains("BLAZER_CONPTY_READY"));

        tokio::time::timeout(std::time::Duration::from_secs(3), supershell_kill(&id, None))
            .await
            .expect("super_shell_kill blocked after broadcasting Exited")
            .expect("super_shell_kill returned an error");
        assert!(global_shell_registry().get(&id).is_none());
    }

    // Fix #5: a stale/invalid byte offset must not panic the watcher.
    #[test]
    fn content_since_is_panic_safe_on_stale_offset() {
        assert_eq!(content_since("abcdef", 3), "def"); // normal
        assert_eq!(content_since("abc", 3), ""); // offset == len
        assert_eq!(content_since("abc", 10), ""); // offset past end (truncated/rotated)
        assert_eq!(content_since("", 5), ""); // empty read after a prior non-empty tick
        assert_eq!(content_since("áé", 1), ""); // offset mid multi-byte char → no panic
    }

    // Fix #8: a shell that exits on its own (not via kill) must be removed from the
    // registry and emit an Exited event, so the handle + watcher don't leak.
    #[tokio::test]
    async fn natural_exit_removes_from_registry_and_broadcasts() {
        let handle = spawn_supershell(None, None).await.unwrap();
        let id = handle.id.clone();
        tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;

        let mut events = global_shell_registry().subscribe();
        // Shell exits on its own — deliberately NOT calling supershell_kill.
        supershell_write(&id, "exit\n", None, None).await.unwrap();
        // The watcher polls the child every two seconds; wait for that state
        // transition rather than assuming PTY EOF arrives first (it doesn't on
        // Windows ConPTY while the master is still registered).
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while global_shell_registry().get(&id).is_some() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("natural shell exit was not observed by the watcher");

        assert!(
            global_shell_registry().get(&id).is_none(),
            "shell not cleaned up on natural exit"
        );

        let mut saw_exit = false;
        while let Ok(ev) = events.try_recv() {
            if let SuperShellEvent::Exited { shell_id, .. } = ev {
                if shell_id == id {
                    saw_exit = true;
                }
            }
        }
        assert!(saw_exit, "no Exited event broadcast on natural exit");
    }

    // Fix #7: killing a shell BLOCKED on a foreground process must SIGKILL it, not
    // just write `exit` (which the blocked shell can't process) — the bash process
    // itself must be gone, not orphaned. Linux-only (checks /proc).
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn kill_sigkills_shell_blocked_on_foreground_process() {
        let handle = spawn_supershell(None, None).await.unwrap();
        let id = handle.id.clone();
        let pid = handle
            ._child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .process_id();
        tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;

        // Block the shell on a long foreground process; `exit` alone can't free it.
        supershell_write(&id, "sleep 300\n", None, None).await.unwrap();
        tokio::time::sleep(tokio::time::Duration::from_millis(300)).await;

        let killed =
            tokio::time::timeout(std::time::Duration::from_secs(5), supershell_kill(&id, None)).await;
        assert!(killed.is_ok(), "supershell_kill hung on a blocked shell");
        assert!(killed.unwrap().is_ok(), "supershell_kill returned an error");
        assert!(
            global_shell_registry().get(&id).is_none(),
            "blocked shell not removed after kill"
        );

        if let Some(pid) = pid {
            tokio::time::sleep(tokio::time::Duration::from_millis(300)).await;
            assert!(
                !std::path::Path::new(&format!("/proc/{pid}")).exists(),
                "bash process {pid} survived kill (not SIGKILLed)"
            );
        }
    }

    // Reported live 15-11: a notice reached the panel with `[1;34m` in it and,
    // while a full-screen program ran, a whole screen of box drawing. Such a
    // program repaints with cursor moves and no newlines, so the log has no
    // line boundary to cut on: the "last line" is the entire screen.
    #[test]
    fn a_full_screen_of_escape_codes_is_clamped_to_one_readable_line() {
        let screen = format!("\x1b[1;34m{}\x1b[0m Enter passphrase:", "░▒▓█".repeat(2000));

        let clean = clean_notice_line(&screen);

        assert!(!clean.contains('\x1b'), "escapes survived: {clean:?}");
        assert_eq!(clean.lines().count(), 1, "{clean:?}");
        assert!(
            clean.chars().count() <= NOTICE_MAX_CHARS,
            "not clamped: {} chars",
            clean.chars().count()
        );
        assert!(
            clean.ends_with("Enter passphrase:"),
            "the tail is what the person reads: {clean:?}"
        );
    }

    #[test]
    fn a_short_prompt_is_only_trimmed() {
        assert_eq!(clean_notice_line("  [sudo] password: "), "[sudo] password:");
        assert_eq!(clean_notice_line("Stage this hunk [y,n]?"), "Stage this hunk [y,n]?");
    }

    /// The broadcast is process-wide, but a notice is only actionable by the
    /// agent that owns the shell: the event has to say whose it is. The exit is
    /// the one that cannot ask the registry — the shell is removed first — so
    /// it carries the owner on the event itself.
    #[tokio::test]
    async fn every_event_says_which_session_owns_the_shell() {
        let mut events = global_shell_registry().subscribe();
        let handle = spawn_supershell_in_dir(None, None, None, Some("sub-a".to_string()))
            .await
            .unwrap();
        let shell_id = handle.id.clone();

        // Kill BEFORE asserting anything. This channel is the whole process's,
        // so the shells of the tests running beside this one are in it as well
        // and reading "the first event" reads theirs. Worse, an assertion that
        // fires with this shell still registered leaves the tee's blocking read
        // waiting on a shell nobody will ever kill, so the runtime drop waits on
        // it in turn: the suite HANGS instead of failing (it did, for over 20
        // minutes). Collect, kill, then assert.
        supershell_kill(&shell_id, None).await.unwrap();
        drop(handle);

        let mut spawned_owner = None;
        let mut exit_owner = None;
        while let Ok(event) = events.try_recv() {
            match event {
                SuperShellEvent::Spawned {
                    shell_id: id,
                    owner,
                    ..
                } if id == shell_id => spawned_owner = Some(owner),
                SuperShellEvent::Exited {
                    shell_id: id,
                    owner,
                    ..
                } if id == shell_id => exit_owner = Some(owner),
                _ => {}
            }
        }

        assert_eq!(
            spawned_owner,
            Some(Some("sub-a".to_string())),
            "the spawn has to say whose shell it is"
        );
        assert_eq!(
            exit_owner,
            Some(Some("sub-a".to_string())),
            "the exit notice still has an owner to go to"
        );
    }

    /// The prompt on screen does not move while nobody writes, and the blocker
    /// detector keeps firing: same shell, same prompt, same state (03-12).
    #[test]
    fn the_same_prompt_is_the_same_state_and_another_is_not() {
        let first = SuperShellEvent::StdinBlocking {
            shell_id: "shell-1".into(),
            prompt_hint: "bash-5.3$".into(),
            owner: None,
        };
        let again = first.clone();
        let next_prompt = SuperShellEvent::StdinBlocking {
            shell_id: "shell-1".into(),
            prompt_hint: "[sudo] password: ".into(),
            owner: None,
        };

        assert_eq!(first.state(), again.state());
        assert_ne!(first.state(), next_prompt.state());
        assert_eq!(first.shell_id(), "shell-1");
    }

    /// A spawn is news once, not a state to compare; a watch match and an exit
    /// are states of their own.
    #[test]
    fn spawned_has_no_state_and_the_rest_do() {
        let spawned = SuperShellEvent::Spawned {
            shell_id: "shell-1".into(),
            name: None,
            log_path: "/tmp/shell-1.log".into(),
            owner: None,
        };
        let matched = SuperShellEvent::WatchPatternMatched {
            shell_id: "shell-1".into(),
            pattern: "ERROR".into(),
            matched_line: "ERROR compile failed".into(),
            owner: None,
        };
        let exited = SuperShellEvent::Exited {
            shell_id: "shell-1".into(),
            exit_code: 1,
            owner: None,
        };

        assert_eq!(spawned.state(), None);
        assert_eq!(
            matched.state(),
            Some(SuperShellState::WatchMatched {
                pattern: "ERROR".into(),
                line: "ERROR compile failed".into(),
            })
        );
        assert_eq!(
            exited.state(),
            Some(SuperShellState::Exited { exit_code: 1 })
        );
    }

    // -----------------------------------------------------------------------
    // Lote 114, §5.3 — the line a write runs, which is what the classifier
    // grades. A live terminal takes keystrokes, not commands: nothing runs
    // until the Enter, and the line is read as one piece with what was already
    // typed. These are the cases the brief named when it said «supershell es
    // tricky».
    // -----------------------------------------------------------------------

    /// Typing is not running. The Enter is what submits, and it submits the
    /// whole line, including the half that arrived in an earlier write.
    #[test]
    fn nothing_runs_until_the_enter_and_then_the_whole_line_runs() {
        let (runs, typed) = TypedLine::default().after_write("echo hola", false);
        assert_eq!(runs, WriteRuns::Nothing, "typing is not running");

        let (runs, typed) = typed.after_write("\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "echo hola".into(),
                unclear: false,
                gap: None,
            }
        );
        assert_eq!(
            typed,
            TypedLine::default(),
            "the line ran: the shell is back at its prompt"
        );
    }

    /// `sudo` and its order typed as two writes is one line, and it is graded
    /// as one: never the half that arrived first.
    #[test]
    fn a_line_split_across_writes_is_graded_as_one_line() {
        let (runs, typed) = TypedLine::default().after_write("sudo ", false);
        assert_eq!(runs, WriteRuns::Nothing);
        let (runs, _) = typed.after_write("rm -rf /", false);
        assert_eq!(runs, WriteRuns::Nothing, "still typing");
        let (runs, _) = typed.after_write("rm -rf /\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "sudo rm -rf /".into(),
                unclear: false,
                gap: None,
            }
        );
    }

    /// An Enter of its own submits what was typed before it: the write that
    /// presses Enter may carry no text at all.
    #[test]
    fn a_bare_enter_submits_what_was_typed_before_it() {
        let (_, typed) = TypedLine::default().after_write("sudo rm -rf /", false);
        let (runs, _) = typed.after_write("\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "sudo rm -rf /".into(),
                unclear: false,
                gap: None,
            }
        );
    }

    /// Ctrl-C abandons the line: nothing runs, and the abandoned half is
    /// forgotten, so the next Enter finds no order waiting.
    #[test]
    fn ctrl_c_abandons_what_was_typed() {
        let (_, typed) = TypedLine::default().after_write("sudo ", false);
        let (runs, typed) = typed.after_write("\u{3}", false);
        assert_eq!(runs, WriteRuns::Nothing, "Ctrl-C runs nothing");
        assert_eq!(
            typed,
            TypedLine::default(),
            "the abandoned line is forgotten"
        );
        let (runs, _) = typed.after_write("\n", false);
        assert_eq!(runs, WriteRuns::Nothing, "there is nothing left to run");
    }

    /// Decision of 13-12 (tanda A5, lote 114): the cursor keys are followed,
    /// because a line edited with them is still exactly the line that will
    /// run. Left and right move inside what was typed, Home and End jump, and
    /// Delete takes the character under the cursor — none of them hides text
    /// the way a Tab completion or a history recall does.
    #[test]
    fn cursor_keys_are_followed_and_keep_the_line_readable() {
        // Home, then a prefix typed at the front: `sudo ` lands before `rm`.
        let (_, typed) = TypedLine::default().after_write("rm -rf /", false);
        let (_, typed) = typed.after_write("\u{1b}[H", false);
        let (runs, _) = typed.after_write("sudo \n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "sudo rm -rf /".into(),
                unclear: false,
                gap: None,
            }
        );

        // Left arrows into the middle, then an insert at the cursor.
        let (_, typed) = TypedLine::default().after_write("echo hola", false);
        let (_, typed) = typed.after_write("\u{1b}[D\u{1b}[D\u{1b}[D\u{1b}[D", false);
        let (runs, _) = typed.after_write("adios \n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "echo adios hola".into(),
                unclear: false,
                gap: None,
            }
        );

        // End jumps back to the front of the line after moving in.
        let (_, typed) = TypedLine::default().after_write("echo hola", false);
        let (_, typed) = typed.after_write("\u{1b}[D\u{1b}[F", false);
        let (runs, _) = typed.after_write(" muy bien\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "echo hola muy bien".into(),
                unclear: false,
                gap: None,
            }
        );

        // Delete takes the character under the cursor, not the one before it:
        // `sudpo` with the cursor on the `p`, Delete: the `p` is what goes.
        let (_, typed) = TypedLine::default().after_write("sudpo", false);
        let (_, typed) = typed.after_write("\u{1b}[D\u{1b}[D", false);
        let (_, typed) = typed.after_write("\u{1b}[3~", false);
        let (runs, _) = typed.after_write("\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "sudo".into(),
                unclear: false,
                gap: None,
            }
        );

        // The application-mode spellings a terminal sends when the shell
        // turns them on (`\u{1b}O…`) are the same four keys.
        let (_, typed) = TypedLine::default().after_write("echo hola", false);
        let (_, typed) = typed.after_write("\u{1b}OD\u{1b}OD", false);
        let (runs, _) = typed.after_write("!\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "echo ho!la".into(),
                unclear: false,
                gap: None,
            }
        );

        // Backspace is still the one-character edit it always was.
        let (_, typed) = TypedLine::default().after_write("sudp", false);
        let (_, typed) = typed.after_write("\u{7f}", false);
        let (runs, _) = typed.after_write("o ls\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "sudo ls".into(),
                unclear: false,
                gap: None,
            }
        );
    }

    /// A Tab or a history recall hides text SuperShell never wrote, so the
    /// line carries a gap; the screen (the shell's own echo) is what can fill
    /// it, and these are the cases where it does and where it does not.
    #[test]
    fn a_gap_is_filled_from_the_screen_only_when_it_corroborates() {
        let executions = vec![ExecEntry {
            number: 1,
            line: 0,
            command: "echo hola".into(),
            timestamp: Utc::now(),
        }];

        // Tab: the shell completed `git che` into `git check`, and the log's
        // last line shows it. The known text before and after the gap anchors
        // the read, and the line is graded as itself.
        let (_, typed) = TypedLine::default().after_write("git che\t", false);
        let (runs, _) = typed.after_write("\n", false);
        let line = line_on_the_screen("$ git check", &runs, &executions);
        assert_eq!(line.as_deref(), Some("git check"));

        // More typed after the Tab, in an earlier write: the echo has it too.
        let (_, typed) = TypedLine::default().after_write("rm -rf /ho\t", false);
        let (runs, _) = typed.after_write("me\n", false);
        let line = line_on_the_screen("$ rm -rf /home", &runs, &executions);
        assert_eq!(line.as_deref(), Some("rm -rf /home"));

        // A redraw in the tail (`\r` plus the clear-to-end sequence) leaves
        // the current display after the last `\r`.
        let (_, typed) = TypedLine::default().after_write("git che\t", false);
        let (runs, _) = typed.after_write("\n", false);
        let line = line_on_the_screen("$ git ch\r\x1b[K$ git check", &runs, &executions);
        assert_eq!(line.as_deref(), Some("git check"));

        // A history recall: nothing of the line is known, but the recalled
        // order is one the shell already ran, and the echo matches it.
        let (_, typed) = TypedLine::default().after_write("\u{1b}[A", false);
        let (runs, _) = typed.after_write("\n", false);
        let line = line_on_the_screen("$ echo hola", &runs, &executions);
        assert_eq!(line.as_deref(), Some("echo hola"));

        // Something typed after the recall rides the same anchor.
        let (_, typed) = TypedLine::default().after_write("\u{1b}[A", false);
        let (runs, _) = typed.after_write(" && ls\n", false);
        let line = line_on_the_screen("$ echo hola && ls", &runs, &executions);
        assert_eq!(line.as_deref(), Some("echo hola && ls"));

        // Nothing corroborates: a prompt with no echo of the gap is not a
        // line to grade, and the gap keeps its High.
        let (_, typed) = TypedLine::default().after_write("git che\t", false);
        let (runs, _) = typed.after_write("\n", false);
        let line = line_on_the_screen("$ ", &runs, &executions);
        assert_eq!(line, None);

        // The tail that does not end with what was typed after the gap is
        // not the line either, whatever else it contains.
        let (_, typed) = TypedLine::default().after_write("git che\t", false);
        let (runs, _) = typed.after_write("ck\n", false);
        let line = line_on_the_screen("$ git check --all", &runs, &executions);
        assert_eq!(line, None);

        // A recall with nothing in the history to match stays unreadable.
        let (_, typed) = TypedLine::default().after_write("\u{1b}[A", false);
        let (runs, _) = typed.after_write("\n", false);
        let line = line_on_the_screen("$ rm -rf /", &runs, &[]);
        assert_eq!(line, None);
    }

    /// A history arrow and a Tab put text on the line that no write carried:
    /// the line keeps a gap, and until the screen corroborates it the gap
    /// grades like any unreadable line. The weirder keys do worse: no screen
    /// is asked for them at all.
    #[test]
    fn an_edit_key_or_a_completion_makes_the_line_unreadable() {
        // Up arrow: a command from the shell's history, which we cannot see.
        let (runs, typed) = TypedLine::default().after_write("\u{1b}[A", false);
        assert_eq!(runs, WriteRuns::Nothing);
        assert!(typed.hidden, "a history arrow hides the line");
        let (runs, _) = typed.after_write("\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: String::new(),
                unclear: true,
                gap: Some(ScreenGap {
                    before: String::new(),
                    after: String::new(),
                }),
            }
        );

        // Tab: the shell completes `rm -rf /ho` into something we did not
        // write. The known text is kept — the anchor for reading the screen.
        let (runs, _) = TypedLine::default().after_write("rm -rf /ho\tme\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "rm -rf /home".into(),
                unclear: true,
                gap: Some(ScreenGap {
                    before: "rm -rf /ho".into(),
                    after: "me".into(),
                }),
            }
        );

        // A weird key (a function key, a bare escape) is not a gap the screen
        // can fill: the line is unreadable and stays that way.
        let (runs, typed) = TypedLine::default().after_write("ls\u{1b}[15~", false);
        assert_eq!(runs, WriteRuns::Nothing);
        assert!(typed.unclear, "a weird key is not a gap to read");
        let (runs, _) = typed.after_write("\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "ls".into(),
                unclear: true,
                gap: None,
            }
        );
    }

    /// Backspace is the one edit we can follow: it takes one character back,
    /// so a typo does not turn a line into an unknown one.
    #[test]
    fn a_backspace_takes_one_character_back() {
        // `sudp`, one backspace, `o ls`: the line is `sudo ls`, not a mystery.
        let (_, typed) = TypedLine::default().after_write("sudp", false);
        let (_, typed) = typed.after_write("\u{7f}", false);
        let (runs, _) = typed.after_write("o ls\n", false);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "sudo ls".into(),
                unclear: false,
                gap: None,
            }
        );
    }

    /// A question gets an answer, not a command. The answer is not kept — a
    /// password must not sit in a buffer that a reviewer or the session record
    /// could read — and it runs nothing.
    #[test]
    fn an_answer_to_a_question_is_neither_kept_nor_graded() {
        for answer in ["hunter2\n", "y\n"] {
            let (runs, typed) = TypedLine::default().after_write(answer, true);
            assert_eq!(runs, WriteRuns::Nothing, "{answer:?} is an answer");
            assert_eq!(
                typed,
                TypedLine::default(),
                "the answer is not remembered: {answer:?}"
            );
        }
    }

    /// Only the line the question asked for is an answer: a second line in the
    /// same write is command text again.
    #[test]
    fn the_second_line_of_an_answer_write_is_a_command_again() {
        let (runs, _) = TypedLine::default().after_write("hunter2\nls\n", true);
        assert_eq!(
            runs,
            WriteRuns::Runs {
                line: "ls".into(),
                unclear: false,
                gap: None,
            }
        );
    }

    /// What is a question and what is the shell talking to itself. The
    /// continuation prompt matters most: at `> ` what is typed is still the
    /// rest of a command and has to be graded.
    #[test]
    fn the_shell_asks_for_an_answer_and_not_for_the_rest_of_a_command() {
        let asks = |line: &str| asks_for_an_answer(line, &[]);
        assert!(asks("[sudo] password for sol: "));
        assert!(asks("Do you want to continue? [Y/n] "));
        assert!(asks("Enter passphrase for key: "));
        // The shell's own prompt: the next thing typed is an order.
        assert!(!asks("bash-5.3$ "));
        assert!(!asks("ana@casa:~/src$ "));
        assert!(!asks("C:\\Users\\ana>"));
        // PS2, and PowerShell's `>> `: the rest of a command, still graded.
        assert!(!asks("> "));
        assert!(!asks(">> "));
        // A full-screen program repaints over the line; its status bar is not
        // a question, so what is typed goes in as text (unknown → Medium).
        assert!(!asks("\"nota.txt\" 10L, 200B"));
        // SuperShell's own bookkeeping, while an order runs.
        assert!(!asks("[EXEC 1 | 2026-12-06T10:00:00Z | echo listo]"));
        // The echo of an order that itself ends like a question is the order,
        // not a question about it.
        let executions = vec![ExecEntry {
            number: 1,
            line: 0,
            command: "echo Proceed?".to_string(),
            timestamp: chrono::Utc::now(),
        }];
        assert!(!asks_for_an_answer("bash-5.3$ echo Proceed?", &executions));
    }

    /// The level a write carries: the line's own, and at least `High` when the
    /// line could not be read. What hides itself is graded up, like
    /// `powershell -EncodedCommand` in the design's own table.
    #[test]
    fn the_level_of_a_write_is_the_level_of_the_line_it_runs() {
        let workspace = std::path::Path::new("/home/ana/proyecto");
        let level = |wire: &str, answering: bool| {
            TypedLine::default()
                .after_write(wire, answering)
                .0
                .risk(Some(workspace))
        };
        let same_as_the_classifier = |line: &str| {
            Some(crate::tools::classify_bash_command_in(
                line,
                Some(workspace),
                None,
            ))
        };

        assert_eq!(level("echo hola", false), None, "typing runs nothing");
        assert_eq!(level("y\n", true), None, "an answer runs nothing");
        for line in ["ls -la", "rm nota.txt", "git push", "sudo apt update"] {
            assert_eq!(
                level(&format!("{line}\n"), false),
                same_as_the_classifier(line),
                "a write is graded exactly like the same line through bash: {line}"
            );
        }
        assert_eq!(
            level("sudo apt update\n", false),
            Some(crate::tools::RiskLevel::Critical),
            "sudo is critical in the table"
        );
        assert_eq!(
            level("\u{1b}[A\n", false),
            Some(crate::tools::RiskLevel::High),
            "a line we cannot read is at least High"
        );
        // A `sudo` half typed and then a history arrow: the arrow recalls an
        // order that replaces the whole line, so the `sudo` is not what will
        // run and the level is the unreadable line's, not the prefix's.
        assert_eq!(level("sudo \u{1b}[A\n", false), Some(crate::tools::RiskLevel::High));
    }
}
