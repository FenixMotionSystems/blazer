//! A command's own process group, and stopping the whole tree instead of only
//! its shell.
//!
//! `cargo test` is a shell that starts cargo, which starts rustc, which starts
//! the test binaries. Killing the shell leaves every one of those alive: they
//! keep all the cores busy and the next command competes with them, with nobody
//! left to report it. So every command a tool runs starts in a group of its own,
//! and stopping it signals the group — politely first, then not.
//!
//! The shape follows OpenCode's spawner (`cross-spawn-spawner.ts`): a new group
//! per command on Unix, `taskkill /T` on Windows, SIGTERM and a short grace
//! before SIGKILL, and a set of live groups so that exiting without stopping
//! them does not orphan them.

use std::process::{ExitStatus, Output};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use tokio::process::{Child, Command};

/// How long a stopped tree has to leave on its own between the polite signal
/// and the final one. OpenCode uses three seconds.
pub const STOP_GRACE: Duration = Duration::from_secs(3);

#[cfg(target_os = "windows")]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// A console process that gets its own group can be signalled on its own; on
/// Windows `taskkill /T` follows the parent/child relation either way.
#[cfg(target_os = "windows")]
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Groups whose command has not been reaped yet. A process that exits without
/// stopping them (crash, second Ctrl+C, shutdown deadline) would otherwise leave
/// them behind with nothing pointing at them.
fn live() -> &'static Mutex<std::collections::HashSet<u32>> {
    static LIVE: OnceLock<Mutex<std::collections::HashSet<u32>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

fn register(pid: u32) {
    live().lock().unwrap_or_else(|e| e.into_inner()).insert(pid);
}

fn unregister(pid: u32) {
    live()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&pid);
}

/// `cmd` runs in a group of its own, so its children can be signalled together
/// and never reach the TUI's own group.
pub fn configure(cmd: &mut Command) {
    #[cfg(unix)]
    {
        // A command must not keep the interface's controlling terminal. On
        // 2026-11-15 a `sudo true` in a headless agent found the TUI's tty,
        // painted its 2FA prompt over the screen and waited forever. A new
        // session has no controlling terminal, so `/dev/tty` fails at once
        // ("No such device or address") and the tool reports that error
        // instead of hanging.
        //
        // `setsid` also makes the child its own process-group leader, which is
        // what `stop()` needs to signal the whole tree. Do not call
        // `process_group`/`setpgid` before it: a group leader may not become a
        // session leader (`EPERM`), and the child would stay on the terminal.
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` takes no arguments and is async-signal-safe, which
        // is the whole contract of `pre_exec`.
        unsafe {
            cmd.as_std_mut().pre_exec(|| {
                if libc::setsid() == -1 {
                    // Do not report failure: a test harness or a container may
                    // already have detached this process. stdin is null either
                    // way, so a password prompt still cannot reach a screen.
                }
                Ok(())
            });
        }
    }
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}

#[derive(Clone, Copy)]
enum Kill {
    /// Ask the tree to leave; a shell or a compiler will.
    Term,
    /// The grace is over: nothing it is holding is still needed.
    Kill,
}

#[cfg(unix)]
fn signal_group(pid: u32, how: Kill) {
    if let Ok(pid) = i32::try_from(pid) {
        let signal = match how {
            Kill::Term => libc::SIGTERM,
            Kill::Kill => libc::SIGKILL,
        };
        // SAFETY: `kill` takes no pointers. The negative pid names the group
        // this command started, which holds only its own tree.
        unsafe {
            libc::kill(-pid, signal);
        }
    }
}

/// A shell behind a PTY runs job control: its foreground job is in a group of
/// its own, so the group alone is not the tree. The session is.
#[cfg(unix)]
pub fn signal_session(pid: u32, polite: bool) {
    let how = if polite { Kill::Term } else { Kill::Kill };
    signal_group(pid, how);
    #[cfg(target_os = "linux")]
    for member in session_members(pid) {
        let signal = match how {
            Kill::Term => libc::SIGTERM,
            Kill::Kill => libc::SIGKILL,
        };
        // SAFETY: as above, no pointers involved.
        unsafe {
            libc::kill(member, signal);
        }
    }
}

/// Every process whose session id is `sid`, read from `/proc`.
#[cfg(target_os = "linux")]
fn session_members(sid: u32) -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let Ok(sid) = i32::try_from(sid) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            // Fields after the (possibly parenthesised) command name:
            // state ppid pgrp session …
            let after_name = stat.rfind(')')? + 1;
            let mut fields = stat[after_name..].split_whitespace();
            let _state = fields.next()?;
            let _ppid = fields.next()?;
            let _pgrp = fields.next()?;
            let session: i32 = fields.next()?.parse().ok()?;
            (session == sid).then_some(pid)
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn taskkill(pid: u32, how: Kill) {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("taskkill");
    cmd.arg("/PID").arg(pid.to_string()).arg("/T");
    if matches!(how, Kill::Kill) {
        cmd.arg("/F");
    }
    cmd.creation_flags(CREATE_NO_WINDOW);
    let _ = cmd.output();
}

#[cfg(target_os = "windows")]
fn signal_group(pid: u32, how: Kill) {
    // A Windows console process has no polite signal to receive: `taskkill`
    // without `/F` can only close a GUI window and fails on a console process,
    // so waiting out the grace would add three seconds to every stop and still
    // end in `/F`. Both stages go straight to the forced tree kill.
    let _ = how;
    taskkill(pid, Kill::Kill);
}

#[cfg(target_os = "windows")]
pub fn signal_session(pid: u32, polite: bool) {
    signal_group(pid, if polite { Kill::Term } else { Kill::Kill });
}

/// Every command Blazer starts belongs to one Job Object with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so Windows takes the whole tree down
/// when this process goes — however it goes.
///
/// On Unix the process hears the terminal's hangup and stops the commands
/// itself ([`QuitSignals`]). On Windows, closing the window sends
/// CTRL_CLOSE_EVENT and then kills the process a few seconds later: a listener
/// can use that grace to ask nicely, but nothing survives a crash or Task
/// Manager. A job does: when its last handle closes — which happens when the
/// process dies, whatever killed it — Windows terminates every process still
/// in it.
#[cfg(target_os = "windows")]
mod job {
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    /// The job, created on first use. `None` means the system refused to make
    /// one: commands then run exactly as they did before, which is no worse.
    fn handle() -> Option<HANDLE> {
        static JOB: OnceLock<Option<usize>> = OnceLock::new();
        JOB.get_or_init(|| {
            // SAFETY: no pointers to our memory are handed over; the limits
            // struct is only read by the call.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if set == 0 {
                    let _ = CloseHandle(job);
                    return None;
                }
                // Deliberately never closed: the handle has to outlive every
                // process in the job, and closing it is what ends the job.
                Some(job as usize)
            }
        })
        .map(|handle| handle as HANDLE)
    }

    /// Put `pid` in the job. A child that starts its own children before this
    /// call could put one outside the job; the window is the few instructions
    /// between `spawn` and here.
    pub fn assign(pid: u32) {
        let Some(job) = handle() else { return };
        // SAFETY: handles are plain values; the process handle is closed below
        // and the job handle is the one kept alive on purpose.
        unsafe {
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, FALSE, pid);
            if process.is_null() {
                return;
            }
            let _ = AssignProcessToJobObject(job, process);
            let _ = CloseHandle(process);
        }
    }
}

fn signal_tree(pid: u32, how: Kill) {
    signal_group(pid, how);
}

/// Whether anything is still alive in this process group (zombies excluded).
#[cfg(unix)]
fn group_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: `kill` takes no pointers. Signal 0 only asks whether the group
    // exists.
    unsafe { libc::kill(-pid, 0) == 0 }
}

#[cfg(not(unix))]
fn group_alive(_pid: u32) -> bool {
    false
}

/// A running command with the group it owns.
///
/// Dropping it without waiting kills what is left of the group: a caller that
/// returns early (timeout, cancellation, an error path) cannot leak a build.
pub struct ChildTree {
    child: Child,
    pid: Option<u32>,
}

impl ChildTree {
    /// Spawn `cmd` in a group of its own.
    pub fn spawn(mut cmd: Command) -> std::io::Result<Self> {
        configure(&mut cmd);
        let child = cmd.spawn()?;
        let pid = child.id();
        if let Some(pid) = pid {
            register(pid);
            // Windows: the job takes this process, and everything it starts,
            // down with Blazer however Blazer dies. See `job`.
            #[cfg(target_os = "windows")]
            job::assign(pid);
        }
        Ok(Self { child, pid })
    }

    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    pub async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        let status = self.child.wait().await;
        self.forget();
        status
    }

    pub async fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait();
        if matches!(status, Ok(Some(_))) {
            self.forget();
        }
        status
    }

    pub async fn wait_with_output(&mut self) -> std::io::Result<Output> {
        let stdout = self.child.stdout.take();
        let stderr = self.child.stderr.take();
        let (status, stdout, stderr) =
            tokio::try_join!(self.child.wait(), read_all(stdout), read_all(stderr))?;
        self.forget();
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }

    /// Stop the tree: the polite signal to every process in the group, a short
    /// grace for them to leave, then the final one for whatever is still there.
    pub async fn stop(&mut self) {
        let Some(pid) = self.pid else {
            let _ = self.child.wait().await;
            return;
        };
        signal_tree(pid, Kill::Term);
        let left = tokio::time::timeout(STOP_GRACE, self.child.wait()).await;
        // The group goes even when its leader already left: a grandchild that
        // ignored the polite signal is exactly what this is for.
        signal_tree(pid, Kill::Kill);
        if left.is_err() {
            let _ = self.child.wait().await;
        }
        // SIGKILL is delivery, not disappearance: a killed grandchild can
        // still answer `kill -0` for a moment until its new parent reaps it.
        // Give the group a short, bounded window so callers that ask "is it
        // gone?" right after stopping get a truthful yes.
        let deadline = std::time::Instant::now() + Duration::from_millis(1_000);
        while std::time::Instant::now() < deadline && group_alive(pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.forget();
    }

    fn forget(&mut self) {
        if let Some(pid) = self.pid.take() {
            unregister(pid);
        }
    }
}

impl Drop for ChildTree {
    fn drop(&mut self) {
        if let Some(pid) = self.pid.take() {
            signal_tree(pid, Kill::Kill);
            unregister(pid);
        }
    }
}

/// Most bytes one stream may hold in memory, however much the command prints.
///
/// `read_to_end` on a pipe grew with the output: a command that prints two
/// gigabytes was two gigabytes in the TUI's heap before anything cut it to the
/// model's 50 KiB. The head is kept small because a command says what it is
/// doing in the first lines, the tail is where it says how it ended.
const MAX_STREAM_BYTES: usize = 1024 * 1024;
const STREAM_HEAD_BYTES: usize = MAX_STREAM_BYTES / 4;

/// Collects a stream without ever holding more than [`MAX_STREAM_BYTES`],
/// counting what it throws away.
#[derive(Default)]
struct CappedStream {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    dropped: usize,
}

impl CappedStream {
    fn push(&mut self, mut chunk: &[u8]) {
        let room = STREAM_HEAD_BYTES.saturating_sub(self.head.len());
        if room > 0 {
            let take = room.min(chunk.len());
            self.head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
        }
        if chunk.is_empty() {
            return;
        }
        // Whole chunks, not byte by byte: a command printing gigabytes took
        // seconds just to be thrown away one byte at a time.
        let tail_cap = MAX_STREAM_BYTES - STREAM_HEAD_BYTES;
        if chunk.len() >= tail_cap {
            self.dropped += self.tail.len() + chunk.len() - tail_cap;
            self.tail.clear();
            self.tail.extend(&chunk[chunk.len() - tail_cap..]);
            return;
        }
        let overflow = (self.tail.len() + chunk.len()).saturating_sub(tail_cap);
        self.tail.drain(..overflow);
        self.dropped += overflow;
        self.tail.extend(chunk);
    }

    fn finish(self) -> Vec<u8> {
        if self.dropped == 0 {
            let mut out = self.head;
            out.extend(self.tail);
            return out;
        }
        let mut out = self.head;
        out.extend_from_slice(
            format!(
                "\n\n...[{dropped} bytes discarded: the command printed more than {} KiB. \
                 Run it with a filter (grep, tail, a log file) to see the rest.]...\n\n",
                MAX_STREAM_BYTES / 1024,
                dropped = self.dropped
            )
            .as_bytes(),
        );
        out.extend(self.tail);
        out
    }
}

async fn read_all<R>(reader: Option<R>) -> std::io::Result<Vec<u8>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut out = CappedStream::default();
    if let Some(mut reader) = reader {
        let mut chunk = [0u8; 8192];
        loop {
            let read = reader.read(&mut chunk).await?;
            if read == 0 {
                break;
            }
            out.push(&chunk[..read]);
        }
    }
    Ok(out.finish())
}

/// `SIGKILL` the group with `pid`. For callers that only kept the pid — the
/// background-task registry does not own the child handle.
pub fn kill_pid(pid: u32) {
    signal_tree(pid, Kill::Kill);
}

#[cfg(all(test, unix))]
pub(crate) fn pid_alive(pid: u32) -> bool {
    // A zombie still answers `kill(pid, 0)`; /proc tells them apart.
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        if let Some(after) = stat.rfind(')') {
            let state = stat[after + 1..].split_whitespace().next();
            if state == Some("Z") {
                return false;
            }
        }
    }
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// The ways a process is told to leave from outside: its terminal window was
/// closed (SIGHUP) or somebody asked it to stop (SIGTERM, which is also what
/// `docker stop` sends).
///
/// Both end the process on the spot by default, before `stop_all` can run. That
/// was survivable while commands lived in the caller's group — the terminal's
/// hangup reached them too. In groups of their own they are out of its reach,
/// so the process has to hear the signal itself and stop them before leaving.
///
/// Listening replaces the default action from that moment on: whoever listens
/// is responsible for exiting once `received` resolves.
pub struct QuitSignals {
    #[cfg(unix)]
    hangup: Option<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    terminate: Option<tokio::signal::unix::Signal>,
    /// Windows has neither: closing the console window sends
    /// CTRL_CLOSE_EVENT, which `ctrl_close` reports. The Job Object is what
    /// takes the commands down with the process (see `job`); this only lets us
    /// ask them nicely in the few seconds Windows grants before it kills us.
    #[cfg(windows)]
    close: Option<tokio::signal::windows::CtrlClose>,
}

impl QuitSignals {
    pub fn listen() -> Self {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Self {
                hangup: signal(SignalKind::hangup()).ok(),
                terminate: signal(SignalKind::terminate()).ok(),
            }
        }
        #[cfg(windows)]
        {
            Self {
                close: tokio::signal::windows::ctrl_close().ok(),
            }
        }
        #[cfg(all(not(unix), not(windows)))]
        Self {}
    }

    /// Resolves when the process has been asked to leave. Never resolves where
    /// there is nothing to listen to.
    pub async fn received(&mut self) {
        #[cfg(unix)]
        {
            async fn next(signal: &mut Option<tokio::signal::unix::Signal>) {
                match signal {
                    Some(signal) => {
                        signal.recv().await;
                    }
                    None => std::future::pending().await,
                }
            }
            tokio::select! {
                _ = next(&mut self.hangup) => {}
                _ = next(&mut self.terminate) => {}
            }
        }
        #[cfg(windows)]
        match self.close.as_mut() {
            Some(close) => {
                close.recv().await;
            }
            None => std::future::pending().await,
        }
        #[cfg(all(not(unix), not(windows)))]
        std::future::pending::<()>().await;
    }
}

/// Stop every command still running: politely first, then not. Called when the
/// client or the server goes away — a background task the model started on
/// purpose is not followable any more once Blazer is gone, and a build left
/// behind keeps the machine busy for hours (logs stay in `~/.blazer/tmp`).
pub async fn stop_all() {
    let pids: Vec<u32> = live()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .copied()
        .collect();
    if pids.is_empty() {
        return;
    }
    for pid in &pids {
        signal_tree(*pid, Kill::Term);
    }
    let deadline = tokio::time::Instant::now() + STOP_GRACE;
    while tokio::time::Instant::now() < deadline {
        if live().lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let leftover: Vec<u32> = live()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .copied()
        .collect();
    for pid in leftover {
        signal_tree(pid, Kill::Kill);
        unregister(pid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Closing the terminal window is a SIGHUP. Commands used to share the
    /// TUI's group and died with it; in groups of their own they would outlive
    /// the window unless the process hears the signal and stops them.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_closed_terminal_is_heard_as_a_request_to_quit() {
        let mut quit = QuitSignals::listen();
        // SAFETY: no pointers. The listener above replaced the default action,
        // so the signal no longer ends this process.
        unsafe {
            libc::kill(libc::getpid(), libc::SIGHUP);
        }
        tokio::time::timeout(Duration::from_secs(2), quit.received())
            .await
            .expect("a hangup must be reported, not ignored");
    }

    /// Whatever the chunk sizes, every byte is either kept or counted as
    /// dropped, and what is kept is the true start and the true end.
    #[test]
    fn the_capped_stream_keeps_the_ends_and_counts_the_rest() {
        let total: Vec<u8> = (0..3 * MAX_STREAM_BYTES + 777)
            .map(|i| (i % 251) as u8)
            .collect();
        let mut stream = CappedStream::default();
        let mut at = 0;
        for size in [10, 300_000, 1, MAX_STREAM_BYTES, 5, 2_000_000].iter().cycle() {
            if at >= total.len() {
                break;
            }
            let end = (at + size).min(total.len());
            stream.push(&total[at..end]);
            at = end;
        }
        let tail_cap = MAX_STREAM_BYTES - STREAM_HEAD_BYTES;
        assert_eq!(stream.head, total[..STREAM_HEAD_BYTES]);
        assert_eq!(
            stream.tail.iter().copied().collect::<Vec<_>>(),
            total[total.len() - tail_cap..]
        );
        assert_eq!(
            stream.head.len() + stream.tail.len() + stream.dropped,
            total.len()
        );
    }

    /// A command that prints megabytes must not become megabytes of heap before
    /// the 50 KiB cut: the stream is capped as it arrives. On 2026-11-13 a
    /// 107 MB `bash` result went through here whole.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_prints_a_lot_is_read_capped() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "head -c 3000000 /dev/zero | tr '\\0' 'x'; echo FINAL"]);
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        let mut tree = ChildTree::spawn(cmd).unwrap();
        let output = tree.wait_with_output().await.unwrap();
        assert!(
            output.stdout.len() <= MAX_STREAM_BYTES + 1024,
            "{} bytes were read into memory",
            output.stdout.len()
        );
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.contains("bytes discarded"),
            "the cut says what it dropped"
        );
        assert!(
            text.trim_end().ends_with("FINAL"),
            "the end of the output is what survives"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_tree_takes_its_grandchild_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("tree.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\n\
             sh -c 'sleep 300 & echo $! > \"$1/grand.pid\"; wait' sh \"$1\" &\n\
             echo $! > \"$1/child.pid\"\n\
             wait\n",
        )
        .unwrap();
        let mut cmd = Command::new("sh");
        cmd.arg(&script).arg(dir.path());
        let mut tree = ChildTree::spawn(cmd).unwrap();
        // Both pids exist before anything is stopped.
        let mut child_pid = None;
        let mut grand_pid = None;
        for _ in 0..100 {
            child_pid = std::fs::read_to_string(dir.path().join("child.pid"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok());
            grand_pid = std::fs::read_to_string(dir.path().join("grand.pid"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok());
            if child_pid.is_some() && grand_pid.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (child_pid, grand_pid) = (child_pid.unwrap(), grand_pid.unwrap());
        assert!(pid_alive(child_pid) && pid_alive(grand_pid));

        tree.stop().await;

        assert!(!pid_alive(child_pid), "the child outlived the stop");
        assert!(!pid_alive(grand_pid), "the grandchild outlived the stop");
    }
}
