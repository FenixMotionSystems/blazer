//! Desktop notices: the TUI tells the person when it needs them or is done,
//! but only when the session the news is about is not in front of them.
//!
//! The rule (15-11): an agent that finishes or needs something tells
//! whoever drives it, through that one's channel. Someone looking at the TUI
//! sees it live; someone who is not gets a system notice. (A Claude session
//! driving Blazer through MCP gets the stop as `agent_wait`'s result.)
//!
//! The handler only queues a notice; the run loop delivers it between frames,
//! so nothing here writes to the terminal in the middle of a draw.
//!
//! And a notice already out there is taken back the moment it stops being
//! true (03-12). «Blazer · Espera tu permiso para bash» sat in the
//! notification centre the whole afternoon of a permission answered in the
//! first minute. Now a permission or a question that was answered (from the
//! TUI, from the web or from the remote control), a turn that went on, and the
//! window coming back to the session the notice was about, all take it back;
//! and a notice that went stale while it waited for its frame is never shown
//! at all.
//!
//! Taking one back needs the desktop's receipt, a [`NoticeHandle`]. Linux has
//! `org.freedesktop.Notifications` (`Notify` answers with an id,
//! `CloseNotification` takes it back); Windows has a toast with a tag and a
//! group, and `History.Remove` for the Action Center's copy; macOS's
//! `osascript` gives nothing back, so a notice shown there is never taken back
//! (see `MacNotifier`).
//!
//! And no notice is sticky (04-12). A permission used to be shown with
//! `critical` urgency, which in GNOME means «stay on screen until somebody
//! closes you»: the card of a permission answered in the first minute was
//! still there hours later. Every notice is now `normal` and carries a
//! deadline of its own ([`NOTICE_TIMEOUT_MS`]); taking it back early is the
//! other half, and happens when the news stops being true.
//!
//! And one switch silences all of it, on every surface ([`enabled`] and
//! [`enabled_at`]): `BLAZER_NOTIFY=off` for one run and `[notify] desktop =
//! false` in the client config for good, read by this TUI and by the agent host
//! alike (04-12).

use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

/// What happened, in the words the notice shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DesktopNotice {
    pub title: String,
    pub body: String,
    /// Waiting on the person (a permission or a question), not just news.
    ///
    /// It never makes a notice louder on the desktop: every notice is normal
    /// and expires on its own (04-12). kitty reads it as the urgency of the
    /// line it draws and then drops (`u=2`), and the tests read it as the mark
    /// of an ask.
    pub urgent: bool,
}

/// What a notice is about, in a form that lets us tell when it stops being
/// true. The words in the notice cannot answer that question; the session's
/// state can.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    /// A tool waits for the person's yes. The tool's name pins WHICH ask this
    /// is: a second ask is not the first one.
    Permission { tool_name: String },
    /// The agent asked something with options.
    Question,
    /// The turn finished its answer.
    TurnDone,
    /// The turn stopped with an error.
    Error,
}

impl NoticeKind {
    /// Which family of news this is. A session holds one live notice per
    /// family: a second ask replaces the first instead of stacking, because a
    /// tray with five «Espera tu permiso» for one session says nothing.
    fn family(&self) -> &'static str {
        match self {
            NoticeKind::Permission { .. } => "permission",
            NoticeKind::Question => "question",
            NoticeKind::TurnDone => "turn-done",
            NoticeKind::Error => "error",
        }
    }

    fn same_family(&self, other: &NoticeKind) -> bool {
        self.family() == other.family()
    }
}

/// Where a notification server's answer lands once the child that asked for
/// it has printed the id. `0` means «not yet»: ids start at 1.
pub(crate) type IdSlot = Arc<AtomicU32>;

/// The desktop's receipt for a notice, and the way to hand it back.
///
/// One arm per desktop: only the one this build targets is ever built, which
/// is why the unused arm is allowed to be dead here.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) enum NoticeHandle {
    /// `org.freedesktop.Notifications`: the id `Notify` answered with, shared
    /// with the thread that collects it.
    NotificationId(IdSlot),
    /// A Windows toast's tag. Its group and app id are this app's constants.
    ToastTag(String),
}

impl std::fmt::Display for NoticeHandle {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoticeHandle::NotificationId(id) => write!(out, "d-bus {}", id.load(Ordering::SeqCst)),
            NoticeHandle::ToastTag(tag) => write!(out, "toast {tag}"),
        }
    }
}

/// A notice waiting for the next frame, and what it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueuedNotice {
    pub session_id: String,
    pub kind: NoticeKind,
    pub notice: DesktopNotice,
}

/// A notice the desktop is holding, and how to take it back.
#[derive(Clone, Debug)]
pub(crate) struct PublishedNotice {
    pub session_id: String,
    pub kind: NoticeKind,
    pub handle: NoticeHandle,
}

/// The desktop's notifier, as far as the TUI needs it: show something, and be
/// able to take it back later.
///
/// It is a trait so the suite can hold a fake one and see exactly when a
/// notice is shown and when it is withdrawn, without a desktop anywhere near
/// the test (the real ones are `#[cfg]`-ed per platform, below).
pub(crate) trait DesktopNotifier: Send {
    /// Show it. `None` when the desktop kept nothing that can be taken back —
    /// macOS's `osascript`, or a door closed by the machine barrier — and then
    /// there is nothing to register.
    fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle>;

    /// Take it back. Called once per handle; a no-op for a desktop that cannot
    /// be told (see `MacNotifier`).
    fn close(&mut self, handle: &NoticeHandle);
}

/// The desktop's own notifier for this build. One definition per platform, so
/// exactly one of them is compiled.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn system_notifier() -> Box<dyn DesktopNotifier> {
    Box::new(LinuxNotifier)
}

#[cfg(target_os = "macos")]
pub(crate) fn system_notifier() -> Box<dyn DesktopNotifier> {
    Box::new(MacNotifier)
}

#[cfg(windows)]
pub(crate) fn system_notifier() -> Box<dyn DesktopNotifier> {
    Box::new(WindowsNotifier)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn system_notifier() -> Box<dyn DesktopNotifier> {
    Box::new(SilentNotifier)
}

/// Whether notices may be shown at all: the one switch, read by every surface
/// that can put one on the desktop (04-12).
///
/// Two doors, either one closes it: `BLAZER_NOTIFY=off` for one run, and
/// `[notify] desktop = false` in the config this client reads for good. It used
/// to be that the variable silenced everything and the file silenced only the
/// agents a host ran, so a person who turned them off in the config kept
/// getting the TUI's.
pub(crate) fn enabled() -> bool {
    enabled_at(super::config_paths::find_client_config_path().as_deref())
}

/// The same switch against one explicit config file: the TUI asks about the one
/// its own cwd finds, a host about the one that governs the agent's workspace,
/// and a test about the file it just wrote.
pub(crate) fn enabled_at(config_path: Option<&std::path::Path>) -> bool {
    env_allows() && config_allows(config_path)
}

/// `BLAZER_NOTIFY=off` (or `0`, `no`, `false`) turns notices off.
fn env_allows() -> bool {
    !matches!(
        std::env::var("BLAZER_NOTIFY")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "off" | "0" | "no" | "false"
    )
}

/// `[notify] desktop` from that file. Absent, unreadable or unparseable means
/// on: a preference file that cannot be read must not take the notices away.
fn config_allows(config_path: Option<&std::path::Path>) -> bool {
    config_path
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| toml::from_str::<super::models::BlazerClientToml>(&text).ok())
        .and_then(|config| config.notify)
        .and_then(|notify| notify.desktop)
        .unwrap_or(true)
}

/// The first line of `text`, short enough for a notice.
pub(crate) fn summary_line(text: &str, max_chars: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    if line.chars().count() <= max_chars {
        line
    } else {
        let cut: String = line.chars().take(max_chars).collect();
        format!("{}…", cut.trim_end())
    }
}

/// Text safe inside a terminal escape sequence: no control characters, so
/// the payload can never end the sequence early or start another one.
fn escape_safe(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// kitty's own notification protocol (OSC 99). The terminal shows it, and a
/// click brings its window to the front. `o=unfocused`: kitty itself drops it
/// when the window has focus after all.
pub(crate) fn kitty_sequence(notice: &DesktopNotice) -> String {
    let urgency = if notice.urgent { 2 } else { 1 };
    format!(
        "\x1b]99;i=blazer:d=0:o=unfocused:u={urgency};{}\x1b\\\x1b]99;i=blazer:d=1:p=body;{}\x1b\\",
        escape_safe(&notice.title),
        escape_safe(&notice.body),
    )
}

/// Whether this TUI runs inside kitty.
fn in_kitty() -> bool {
    std::env::var_os("KITTY_WINDOW_ID").is_some()
        || std::env::var("TERM").is_ok_and(|term| term.contains("kitty"))
}

/// Whether the terminal itself shows the notices. kitty draws them and, with
/// `d=0`, drops them on its own: there is no tray copy to take back, so
/// nothing is registered for them. A test build never writes terminal escapes
/// either — its notices go through the (fake) notifier.
fn terminal_shows_notices() -> bool {
    in_kitty() && !crate::tui::machine_guard::barred()
}

/// Close the door a test build must not walk through, and record that
/// something asked for it. See `crate::tui::machine_guard`.
fn barred(notice: &DesktopNotice) -> bool {
    if crate::tui::machine_guard::barred() {
        crate::tui::machine_guard::stopped(crate::tui::machine_guard::MachineExit::Notice {
            title: notice.title.clone(),
            body: notice.body.clone(),
        });
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Linux: the desktop's notification server, over D-Bus
// ---------------------------------------------------------------------------

/// Linux (and any other unix): `org.freedesktop.Notifications`.
///
/// `Notify` answers with the id that `CloseNotification` needs, and the answer
/// comes from a child process. It is collected on a thread of its own and
/// dropped in a slot (03-12): a desktop that takes half a second to answer must
/// not stall a frame, and the TUI must not read a child's output while it is
/// drawing. A `close` that arrives before the id does waits for it on another
/// thread and closes then, so an already-stale notice cannot survive.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) struct LinuxNotifier;

#[cfg(all(unix, not(target_os = "macos")))]
impl DesktopNotifier for LinuxNotifier {
    fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle> {
        if barred(notice) {
            return None;
        }
        let slot: IdSlot = Arc::new(AtomicU32::new(0));
        let mut child = spawn_show(notice)?;
        let landed = slot.clone();
        std::thread::spawn(move || {
            if let Some(id) = read_printed_id(&mut child) {
                landed.store(id, Ordering::SeqCst);
            }
            let _ = child.wait();
        });
        Some(NoticeHandle::NotificationId(slot))
    }

    fn close(&mut self, handle: &NoticeHandle) {
        let NoticeHandle::NotificationId(slot) = handle else {
            return;
        };
        let slot = slot.clone();
        let known = slot.load(Ordering::SeqCst);
        if known != 0 {
            spawn_close(known);
            return;
        }
        std::thread::spawn(move || {
            // ~3 s, then give up: a notice with no id was never shown.
            for _ in 0..150 {
                let id = slot.load(Ordering::SeqCst);
                if id != 0 {
                    spawn_close(id);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
    }
}

/// Whether a program is on `PATH`. Cheaper and quieter than asking a child.
#[cfg(all(unix, not(target_os = "macos")))]
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let candidate = dir.join(program);
            candidate.is_file()
        })
    })
}

/// How long a notice claims the screen before the desktop puts it away.
///
/// Every notice says this, on every path (04-12). A notice is a nudge: what it
/// announces has its own place (the session, the web chat, the agent's
/// report), and a card that stays until it is closed is one the person has to
/// clean up by hand.
const NOTICE_TIMEOUT_MS: u32 = 10_000;

/// The urgency every notice asks the desktop's notification server for.
///
/// `critical` is what makes GNOME keep a notice on screen until it is closed:
/// nobody asked for a modal, and a permission answered in the first minute
/// must not leave a card behind all afternoon (04-12).
const NOTICE_URGENCY: &str = "normal";
/// The same, as the freedesktop hint's byte (`1` = normal, `2` = critical).
const NOTICE_URGENCY_HINT: u8 = 1;

/// The `notify-send` command line that shows `notice`, as `(program, args)`.
///
/// `-p` is not optional: its answer is the id `CloseNotification` needs, and
/// every notice here is taken back the moment it stops being true. The same
/// line serves the TUI (`spawn_show`, which reads that id) and the agent host
/// with no screen (the same notifier), so the two cannot disagree about how
/// loud, how long, or for how long a notice stays.
#[cfg(all(unix, not(target_os = "macos")))]
fn notify_send_command(notice: &DesktopNotice) -> (&'static str, Vec<String>) {
    let args = vec![
        "-a".to_string(),
        "Blazer".to_string(),
        "-p".to_string(),
        "-u".to_string(),
        NOTICE_URGENCY.to_string(),
        "-t".to_string(),
        NOTICE_TIMEOUT_MS.to_string(),
        notice.title.clone(),
        notice.body.clone(),
    ];
    ("notify-send", args)
}

/// The `gdbus` command line that shows `notice` and prints the id as its
/// answer. Preferred when it is on `PATH`, because the id comes back in the
/// method reply instead of in a `-p` flag.
#[cfg(all(unix, not(target_os = "macos")))]
fn gdbus_show_command(notice: &DesktopNotice) -> (&'static str, Vec<String>) {
    let hints = format!("{{'urgency': <byte {NOTICE_URGENCY_HINT}>}}");
    let args = vec![
        "call".to_string(),
        "--session".to_string(),
        "--dest".to_string(),
        "org.freedesktop.Notifications".to_string(),
        "--object-path".to_string(),
        "/org/freedesktop/Notifications".to_string(),
        "--method".to_string(),
        "org.freedesktop.Notifications.Notify".to_string(),
        "Blazer".to_string(),
        "0".to_string(),
        String::new(),
        notice.title.clone(),
        notice.body.clone(),
        "[]".to_string(),
        hints,
        NOTICE_TIMEOUT_MS.to_string(),
    ];
    ("gdbus", args)
}

/// Start the notice. `gdbus` when it is there (the answer is the id), and the
/// old `notify-send` otherwise, now asking it to print the id (`-p`).
#[cfg(all(unix, not(target_os = "macos")))]
fn spawn_show(notice: &DesktopNotice) -> Option<std::process::Child> {
    let (program, args) = if on_path("gdbus") {
        gdbus_show_command(notice)
    } else {
        notify_send_command(notice)
    };
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
}

/// The first run of digits the child printed: `(uint32 12,)` from `gdbus`,
/// `12` from `notify-send -p`. Nothing printed — an old `notify-send`, a
/// desktop that will not answer — means no id, and then the notice cannot be
/// taken back.
#[cfg(all(unix, not(target_os = "macos")))]
fn read_printed_id(child: &mut std::process::Child) -> Option<u32> {
    use std::io::Read;
    let mut printed = String::new();
    child.stdout.take()?.read_to_string(&mut printed).ok()?;
    let digits: String = printed
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok().filter(|id| *id != 0)
}

/// Ask the notification server to drop notice `id`.
#[cfg(all(unix, not(target_os = "macos")))]
fn spawn_close(id: u32) {
    let id_arg = id.to_string();
    let mut command = if on_path("gdbus") {
        let mut command = std::process::Command::new("gdbus");
        command.args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.Notifications",
            "--object-path",
            "/org/freedesktop/Notifications",
            "--method",
            "org.freedesktop.Notifications.CloseNotification",
            id_arg.as_str(),
        ]);
        command
    } else if on_path("dbus-send") {
        let mut command = std::process::Command::new("dbus-send");
        let id_arg = format!("uint32:{id_arg}");
        command.args([
            "--session",
            "--type=method_call",
            "--dest=org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications.CloseNotification",
            id_arg.as_str(),
        ]);
        command
    } else {
        return;
    };
    if let Ok(mut child) = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        // Reaped off the loop: leaving it running is fine, leaving a zombie
        // behind in a TUI that lives all day is not.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

// ---------------------------------------------------------------------------
// Windows: a toast with a tag and a group, and the Action Center's history
// ---------------------------------------------------------------------------

/// Windows: a toast in the Action Center.
///
/// The toast carries a tag and a group, which is what `History.Remove` needs to
/// take it out of the Action Center by name (03-12) — a bare toast has no such
/// handle and would stay for ever, which is the bug this file is about. WinRT
/// has no dependency-free entry point in this tree, so the toast is asked for
/// through the PowerShell that ships with Windows: the script is fixed and the
/// words travel in the environment, so no quote in a permission can rewrite it.
///
/// It asks for no `scenario` and no `duration`: a plain `ToastGeneric` is a
/// banner Windows takes away by itself (`long` would keep it ~25 s on screen),
/// and nothing here makes it a reminder (04-12). Its copy in the Action Center
/// is what the handle above exists to remove.
///
/// **None of this can be compiled or run on Linux**, which is the machine this
/// code was written on: the WinRT activation, the AppUserModelID (`Blazer.TUI`)
/// an unpackaged program needs before Windows will show its toasts, and the
/// removal from the history. Windows compiles it twice over — the release job
/// builds the binary there, and `.github/workflows/windows-tests.yml` runs the
/// suites — so the compiler has seen it. What has never been seen is a toast on
/// a real desktop, which is not something a runner has. See the report.
#[cfg(windows)]
pub(crate) struct WindowsNotifier;

#[cfg(windows)]
const TOAST_GROUP: &str = "blazer-tui";
#[cfg(windows)]
const TOAST_APP_ID: &str = "Blazer.TUI";

#[cfg(windows)]
impl DesktopNotifier for WindowsNotifier {
    fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle> {
        if barred(notice) {
            return None;
        }
        let tag = toast_tag();
        let script = format!(
            "$ErrorActionPreference='Stop';\
             [Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]>$null;\
             [Windows.Data.Xml.Dom.XmlDocument,Windows.Data.Xml.Dom,ContentType=WindowsRuntime]>$null;\
             $x=New-Object Windows.Data.Xml.Dom.XmlDocument;\
             $x.LoadXml(\"<toast><visual><binding template='ToastGeneric'><text>$([System.Security.SecurityElement]::Escape($env:BLAZER_TOAST_TITLE))</text><text>$([System.Security.SecurityElement]::Escape($env:BLAZER_TOAST_BODY))</text></binding></visual></toast>\");\
             $t=[Windows.UI.Notifications.ToastNotification]::new($x);\
             $t.Tag=$env:BLAZER_TOAST_TAG;$t.Group='{TOAST_GROUP}';\
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{TOAST_APP_ID}').Show($t)"
        );
        spawn_powershell(
            &script,
            &[
                ("BLAZER_TOAST_TITLE", &notice.title),
                ("BLAZER_TOAST_BODY", &notice.body),
                ("BLAZER_TOAST_TAG", &tag),
            ],
        );
        Some(NoticeHandle::ToastTag(tag))
    }

    fn close(&mut self, handle: &NoticeHandle) {
        let NoticeHandle::ToastTag(tag) = handle else {
            return;
        };
        let script = format!(
            "$ErrorActionPreference='Stop';\
             [Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]>$null;\
             [Windows.UI.Notifications.ToastNotificationManager]::History.Remove($env:BLAZER_TOAST_TAG,'{TOAST_GROUP}','{TOAST_APP_ID}')"
        );
        spawn_powershell(&script, &[("BLAZER_TOAST_TAG", tag)]);
    }
}

/// A tag of its own per notice, so two asks of one session cannot be mistaken
/// for each other when the old one is taken out of the history.
#[cfg(windows)]
fn toast_tag() -> String {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("blazer-{}-{sequence}", std::process::id())
}

/// How the toast's PowerShell is started: its arguments and its creation flags.
///
/// A console child shares the console of the TUI that starts it, so the old
/// `-WindowStyle Hidden` hid *that* console — Windows Terminal answered by
/// minimising itself, once to show the toast and once more to take it back
/// (10-12). `CREATE_NO_WINDOW` gives the child a console of its own that is
/// never shown, which is what the rest of the tree does for its own children
/// (`process_tree.rs`, `user_hooks.rs`), and the child asks nothing of a window.
#[cfg_attr(not(windows), allow(dead_code))]
fn powershell_launch(script: &str) -> (Vec<String>, u32) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let args = ["-NoProfile", "-NonInteractive", "-Command", script]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    (args, CREATE_NO_WINDOW)
}

#[cfg(windows)]
fn spawn_powershell(script: &str, environment: &[(&str, &str)]) {
    use std::os::windows::process::CommandExt;
    let (args, flags) = powershell_launch(script);
    let mut command = std::process::Command::new("powershell");
    command
        .args(&args)
        .creation_flags(flags)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    for (key, value) in environment {
        command.env(key, value);
    }
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

// ---------------------------------------------------------------------------
// macOS: osascript, which keeps nothing to take back
// ---------------------------------------------------------------------------

/// macOS: `osascript`'s `display notification`.
///
/// It has no id and no history API behind it, so there is nothing to take
/// back: a notice shown here stays in Notification Center until the person
/// clears it (03-12). That is a limit of the tool, not of the rules above, and
/// it is why `show` returns no handle.
///
/// Nothing to change for 04-12 either: `display notification` takes no
/// urgency and no timeout, and macOS shows it as a banner that leaves by
/// itself. Whether it then stays in Notification Center is the person's own
/// setting for Blazer, not ours to override.
#[cfg(target_os = "macos")]
pub(crate) struct MacNotifier;

#[cfg(target_os = "macos")]
impl DesktopNotifier for MacNotifier {
    fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle> {
        if barred(notice) {
            return None;
        }
        let script = format!(
            "display notification {:?} with title {:?}",
            escape_safe(&notice.body),
            escape_safe(&notice.title)
        );
        if let Ok(mut child) = std::process::Command::new("osascript")
            .args(["-e", &script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        None
    }

    fn close(&mut self, _handle: &NoticeHandle) {}
}

/// Any other desktop: nothing to show, nothing to take back.
#[cfg(not(any(unix, windows)))]
pub(crate) struct SilentNotifier;

#[cfg(not(any(unix, windows)))]
impl DesktopNotifier for SilentNotifier {
    fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle> {
        if barred(notice) {
            return None;
        }
        None
    }

    fn close(&mut self, _handle: &NoticeHandle) {}
}

impl crate::tui::App {
    /// Queue a notice about `session_id` if the person is not looking at that
    /// session. `body` says what happened; the title names the swarm member
    /// when it is one, so «needs a permission» says whose.
    ///
    /// Not looking means either the window lost focus, or the window has
    /// focus but shows a different session: a background session's turn end
    /// would otherwise sit unseen until the person switches back. Only the
    /// session that is both on screen and focused stays silent.
    pub(super) fn queue_desktop_notice(
        &mut self,
        session_id: &str,
        kind: NoticeKind,
        body: String,
        urgent: bool,
    ) {
        if !enabled() {
            return;
        }
        if self.terminal_focused && self.active_session_id.as_deref() == Some(session_id) {
            return;
        }
        let member = self
            .sessions
            .get(session_id)
            .filter(|session| session.is_subagent)
            .and_then(|session| session.sub_agent_name.clone());
        let title = match member {
            Some(name) => format!(
                "Blazer · {}",
                blazer_core::subagent_name::display_name(&name)
            ),
            None => "Blazer".to_string(),
        };
        self.pending_desktop_notices.push(QueuedNotice {
            session_id: session_id.to_string(),
            kind,
            notice: DesktopNotice { title, body, urgent },
        });
    }

    /// Show what was queued, and skip what stopped being true while it waited
    /// for a frame: «if the window is back in front, it is not shown».
    pub(super) fn deliver_desktop_notices(&mut self) {
        for queued in std::mem::take(&mut self.pending_desktop_notices) {
            if !self.desktop_notice_still_applies(&queued.session_id, &queued.kind) {
                continue;
            }
            // One notice per family and session: the older one goes first, so
            // nothing piles up in the tray.
            self.withdraw_desktop_notices(&queued.session_id, &queued.kind);
            if terminal_shows_notices() {
                // kitty draws it and drops it by itself (`d=0`): no tray copy,
                // so there is no handle to keep.
                let mut out = std::io::stdout();
                let _ = out.write_all(kitty_sequence(&queued.notice).as_bytes());
                let _ = out.flush();
                continue;
            }
            let Some(handle) = self.desktop_notifier.show(&queued.notice) else {
                continue;
            };
            self.published_desktop_notices.push(PublishedNotice {
                session_id: queued.session_id,
                kind: queued.kind,
                handle,
            });
        }
    }

    /// Take back every notice that has stopped being true. Idempotent: it runs
    /// on every frame, and a notice leaves the registry when it is closed, so
    /// nothing is closed twice.
    pub(super) fn reconcile_desktop_notices(&mut self) {
        if self.published_desktop_notices.is_empty() {
            return;
        }
        let mut keep = Vec::with_capacity(self.published_desktop_notices.len());
        let mut withdraw = Vec::new();
        for published in std::mem::take(&mut self.published_desktop_notices) {
            if self.desktop_notice_still_applies(&published.session_id, &published.kind) {
                keep.push(published);
            } else {
                withdraw.push(published.handle);
            }
        }
        self.published_desktop_notices = keep;
        for handle in withdraw {
            self.desktop_notifier.close(&handle);
        }
    }

    /// Between frames: take back what is no longer true, then show what is new.
    pub(super) fn sync_desktop_notices(&mut self) {
        self.reconcile_desktop_notices();
        self.deliver_desktop_notices();
    }

    /// Take back the live notices of `kind`'s family for `session_id`.
    fn withdraw_desktop_notices(&mut self, session_id: &str, kind: &NoticeKind) {
        if self.published_desktop_notices.is_empty() {
            return;
        }
        let mut keep = Vec::with_capacity(self.published_desktop_notices.len());
        let mut withdraw = Vec::new();
        for published in std::mem::take(&mut self.published_desktop_notices) {
            if published.session_id == session_id && published.kind.same_family(kind) {
                withdraw.push(published.handle);
            } else {
                keep.push(published);
            }
        }
        self.published_desktop_notices = keep;
        for handle in withdraw {
            self.desktop_notifier.close(&handle);
        }
    }

    /// Whether the notice still says something true; `false` means take it back
    /// (or never show it).
    ///
    /// The rules are read from the session's own state, so an answer given in
    /// the TUI, in the web chat or through the remote control all take the
    /// notice back without any of those paths knowing a notice exists:
    ///
    /// - a permission's ask left `pending_approvals` (answered, denied,
    ///   cancelled, or replaced by another ask),
    /// - a question's ask left `pending_user_question` (answered or cancelled),
    /// - the turn the news was about is over and no new one has begun,
    /// - the window is back in front of that session, so what it announced is
    ///   on screen anyway.
    pub(super) fn desktop_notice_still_applies(
        &self,
        session_id: &str,
        kind: &NoticeKind,
    ) -> bool {
        let Some(session) = self.sessions.get(session_id) else {
            // The panel is gone: nothing is waiting there any more.
            return false;
        };
        if self.terminal_focused && self.active_session_id.as_deref() == Some(session_id) {
            return false;
        }
        match kind {
            NoticeKind::Permission { tool_name } => session
                .pending_approvals
                .iter()
                .any(|pending| pending.tool_name == *tool_name),
            NoticeKind::Question => session.pending_user_question.is_some(),
            NoticeKind::TurnDone | NoticeKind::Error => !turn_in_flight(session),
        }
    }
}

/// Whether a turn is under way in this session, which makes «done» and «it
/// stopped with an error» old news.
///
/// A stream left behind by the turn that failed is that turn's remains — the
/// `Error` arm keeps it to paint the red line — and not a new turn, so it does
/// not count as one.
fn turn_in_flight(session: &crate::tui::session_state::TuiSessionState) -> bool {
    session.is_agent_running
        || session.sub_agent_turn_active
        || session.streaming_response.as_ref().is_some_and(|stream| {
            stream.last_error.is_none()
                && (!stream.content.trim().is_empty() || !stream.thinking.trim().is_empty())
        })
}

#[cfg(test)]
mod powershell_launch_tests {
    use super::*;

    /// The toast's PowerShell must not touch the TUI's own window (10-12).
    /// A console child shares the terminal's console, so `-WindowStyle Hidden`
    /// hid that console — and Windows Terminal minimised itself, once to show
    /// the toast and once more to take it back. The child gets a console of its
    /// own that nobody sees (`CREATE_NO_WINDOW`), and asks nothing of a window.
    #[test]
    fn the_toasts_powershell_gets_its_own_hidden_console() {
        let (args, flags) = powershell_launch("$null");
        assert!(
            !args.iter().any(|a| a.eq_ignore_ascii_case("-WindowStyle")),
            "no window style: the only console it could act on is the TUI's: {args:?}"
        );
        assert_eq!(flags & 0x0800_0000, 0x0800_0000, "CREATE_NO_WINDOW");
        assert_eq!(args.last().map(String::as_str), Some("$null"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::App;
    use blazer_core::AgentMessage;
    use std::sync::Mutex;

    fn unfocused_app() -> (App, String) {
        let mut app = App::default();
        app.terminal_focused = false;
        let sid = app.active_session_id.clone().expect("default session");
        (app, sid)
    }

    fn permission_request(app: &mut App, sid: &str) {
        app.handle_session_agent_message(
            sid,
            AgentMessage::ToolRequest {
                tool_id: "t-1".into(),
                tool_name: "bash".into(),
                args: serde_json::json!({"command": "cargo publish"}),
                requires_approval: true,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        );
    }

    /// A notifier that remembers what it was asked and what it was told to
    /// take back. Nothing real may run: a fake `show` never touches a desktop.
    #[derive(Clone, Default)]
    struct FakeNotifier {
        shown: Arc<Mutex<Vec<DesktopNotice>>>,
        closed: Arc<Mutex<Vec<String>>>,
        next_id: Arc<AtomicU32>,
    }

    impl FakeNotifier {
        fn shown(&self) -> Vec<DesktopNotice> {
            self.shown.lock().unwrap().clone()
        }

        fn closed(&self) -> Vec<String> {
            self.closed.lock().unwrap().clone()
        }
    }

    impl DesktopNotifier for FakeNotifier {
        fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle> {
            self.shown.lock().unwrap().push(notice.clone());
            let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            Some(NoticeHandle::NotificationId(Arc::new(AtomicU32::new(
                id,
            ))))
        }

        fn close(&mut self, handle: &NoticeHandle) {
            self.closed.lock().unwrap().push(handle.to_string());
        }
    }

    /// An app whose window is in the background, holding a fake notifier.
    fn harness() -> (App, FakeNotifier, String) {
        let (mut app, sid) = unfocused_app();
        let fake = FakeNotifier::default();
        app.desktop_notifier = Box::new(fake.clone());
        (app, fake, sid)
    }

    fn pending_approvals(app: &mut App, sid: &str) -> usize {
        app.sessions
            .get(sid)
            .map(|session| session.pending_approvals.len())
            .unwrap_or(0)
    }

    #[test]
    fn a_permission_while_away_queues_an_urgent_notice() {
        let (mut app, sid) = unfocused_app();
        permission_request(&mut app, &sid);
        let queued = app.pending_desktop_notices.first().expect("a notice");
        assert!(queued.notice.urgent);
        assert!(queued.notice.body.contains("bash"), "{queued:?}");
        assert_eq!(queued.session_id, sid);
        assert_eq!(
            queued.kind,
            NoticeKind::Permission {
                tool_name: "bash".into()
            }
        );
    }

    /// One switch for every surface (04-12): `[notify] desktop = false` in the
    /// config this client reads and `BLAZER_NOTIFY=off`. The TUI used to read
    /// only the variable, so the file that silences a host agent left the TUI
    /// ringing the desktop anyway.
    ///
    /// The path is the thread-local test override, not the real lookup: the
    /// person's own config must never decide whether this passes.
    #[test]
    fn the_client_config_switch_silences_the_tui_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[notify]\ndesktop = false\n").unwrap();
        let _guard = crate::tui::config_paths::test_override::override_client_config_path(path);

        let (mut app, sid) = unfocused_app();
        permission_request(&mut app, &sid);

        assert!(
            app.pending_desktop_notices.is_empty(),
            "the switch has to be obeyed: {:?}",
            app.pending_desktop_notices
        );
    }

    #[test]
    fn nothing_is_queued_while_the_window_has_focus() {
        let (mut app, sid) = unfocused_app();
        app.terminal_focused = true;
        permission_request(&mut app, &sid);
        assert!(app.pending_desktop_notices.is_empty());
    }

    /// A session that is not the one on screen is a background session even
    /// when the window has focus: its turn end would otherwise sit unseen
    /// until the person switches back.
    fn app_with_background_session() -> (App, String, String) {
        let (mut app, active) = unfocused_app();
        app.terminal_focused = true;
        let background = "bg-1".to_string();
        app.sessions.insert(
            background.clone(),
            crate::tui::session_state::TuiSessionState::new(background.clone()),
        );
        (app, active, background)
    }

    #[test]
    fn a_background_sessions_turn_end_queues_a_notice_even_when_the_window_has_focus() {
        let (mut app, _active, background) = app_with_background_session();
        app.handle_session_agent_message(&background, turn_complete());
        let queued = app.pending_desktop_notices.last().expect("a notice");
        assert!(!queued.notice.urgent);
        assert_eq!(queued.kind, NoticeKind::TurnDone);
    }

    #[test]
    fn a_background_sessions_permission_queues_a_notice_even_when_the_window_has_focus() {
        let (mut app, _active, background) = app_with_background_session();
        permission_request(&mut app, &background);
        let queued = app.pending_desktop_notices.first().expect("a notice");
        assert!(queued.notice.urgent);
    }

    #[test]
    fn a_background_session_still_queues_when_the_window_has_no_focus() {
        let (mut app, _active, background) = app_with_background_session();
        app.terminal_focused = false;
        app.handle_session_agent_message(&background, turn_complete());
        assert!(
            !app.pending_desktop_notices.is_empty(),
            "unfocused, as today"
        );
    }

    #[test]
    fn a_question_while_away_queues_an_urgent_notice() {
        let (mut app, sid) = unfocused_app();
        ask_question(&mut app, &sid);
        let queued = app.pending_desktop_notices.first().expect("a notice");
        assert!(queued.notice.urgent);
        assert!(
            queued.notice.body.contains("¿Borro la rama vieja?"),
            "{queued:?}"
        );
        assert_eq!(queued.kind, NoticeKind::Question);
    }

    fn ask_question(app: &mut App, sid: &str) {
        app.handle_session_agent_message(
            sid,
            AgentMessage::AskUserQuestion {
                question: "¿Borro la rama vieja?".into(),
                options: vec!["sí".into(), "no".into()],
                allow_freeform: false,
            },
        );
    }

    fn turn_complete() -> AgentMessage {
        AgentMessage::ResponseComplete {
            estimated_prompt_tokens: 0,
            tokens_used: 1200,
            duration_ms: 5_000,
            estimated_context_tokens: 0,
            max_context_tokens: 0,
            compaction_trigger_tokens: 0,
            last_input_tokens: 1000,
            last_output_tokens: 200,
            turn_input_tokens: 1000,
            turn_output_tokens: 200,
            turn_cached_input_tokens: None,
            turn_cache_write_input_tokens: None,
            finish_reason: Some("stop".into()),
        }
    }

    #[test]
    fn the_end_of_a_turn_while_away_queues_a_notice_with_its_answer() {
        let (mut app, sid) = unfocused_app();
        app.handle_session_agent_message(
            &sid,
            AgentMessage::ResponseChunk("Listo: tests en verde.\nDetalles…".into()),
        );
        app.handle_session_agent_message(&sid, turn_complete());
        let queued = app.pending_desktop_notices.last().expect("a notice");
        assert!(!queued.notice.urgent);
        assert!(
            queued.notice.body.contains("Listo: tests en verde."),
            "{queued:?}"
        );
    }

    #[test]
    fn a_swarm_members_turn_end_is_not_news_but_its_permission_is() {
        let (mut app, sid) = unfocused_app();
        app.sessions.get_mut(&sid).unwrap().is_subagent = true;
        app.handle_session_agent_message(&sid, turn_complete());
        assert!(
            app.pending_desktop_notices.is_empty(),
            "a member finishing is noise"
        );
        permission_request(&mut app, &sid);
        assert_eq!(
            app.pending_desktop_notices.len(),
            1,
            "a member waiting blocks work"
        );
    }

    #[test]
    fn the_kitty_sequence_cannot_be_broken_by_the_text() {
        let notice = DesktopNotice {
            title: "Blazer".into(),
            body: "rm -rf x\x1b]99;evil\x07".into(),
            urgent: true,
        };
        let sequence = kitty_sequence(&notice);
        // Exactly the two sequences the protocol needs, each ended once.
        assert_eq!(sequence.matches("\x1b]99;").count(), 2);
        assert_eq!(sequence.matches("\x1b\\").count(), 2);
        assert!(!sequence.contains('\x07'));
        assert!(sequence.contains("u=2"));
    }

    /// Before the barrier, a notice queued off-screen went to `notify-send`
    /// (or `osascript`) in the test process itself. It must stop at the door,
    /// and no notifier may run. The door is the one the product's own
    /// notifier walks through, including the one a host with no screen uses.
    #[test]
    fn a_test_build_never_rings_the_desktop_notifier() {
        let sentinels = crate::tui::machine_guard_tests::Sentinels::install();
        blazer_common::machine_guard::forget_attempts();
        let notice = DesktopNotice {
            title: "Blazer".into(),
            body: "Listo: tests en verde.".into(),
            urgent: true,
        };

        let _ = system_notifier().show(&notice);

        let asked = blazer_common::machine_guard::attempts();
        assert!(
            asked.contains(&crate::tui::machine_guard::MachineExit::Notice {
                title: "Blazer".into(),
                body: "Listo: tests en verde.".into(),
            }),
            "{asked:?}"
        );
        assert!(
            sentinels.ran().is_empty(),
            "no notifier may run: {:?}",
            sentinels.ran()
        );
    }

    #[test]
    fn a_summary_is_the_first_real_line_cut_short() {
        assert_eq!(summary_line("\n  hola mundo  \nmás", 50), "hola mundo");
        assert_eq!(summary_line("abcdefghij", 4), "abcd…");
    }

    // -----------------------------------------------------------------
    // 04-12: no notice is sticky
    // -----------------------------------------------------------------

    /// The value that follows `flag`, for reading a command line back.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        let at = args.iter().position(|arg| arg == flag)?;
        args.get(at + 1).map(String::as_str)
    }

    /// A permission is the loudest thing a notice says, and it used to say it
    /// with `-u critical`: in GNOME that stays on screen until the person
    /// closes it, so a permission answered in the first minute left a card
    /// behind all afternoon (04-12). No notice is a modal: normal urgency, and
    /// a deadline of its own, on every path.
    ///
    /// The builders read here are the ones this notifier hands to the desktop,
    /// and the TUI and the host with no screen both show through it, so this
    /// test speaks for both.
    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn no_notice_asks_the_desktop_to_keep_it() {
        let urgent = DesktopNotice {
            title: "Blazer · agente-1".into(),
            body: "Espera tu permiso para skill_write".into(),
            urgent: true,
        };

        let (program, args) = notify_send_command(&urgent);
        assert_eq!(program, "notify-send");
        assert_eq!(
            value_after(&args, "-u"),
            Some("normal"),
            "urgency: {args:?}"
        );
        assert_eq!(
            value_after(&args, "-t"),
            Some("10000"),
            "an expiry of its own: {args:?}"
        );
        assert!(
            args.iter().any(|arg| arg == "-p"),
            "the id is what lets it be taken back: {args:?}"
        );

        let (program, args) = gdbus_show_command(&urgent);
        assert_eq!(program, "gdbus");
        assert!(
            args.iter().any(|arg| arg == "{'urgency': <byte 1>}"),
            "normal urgency: {args:?}"
        );
        assert_eq!(
            args.last().map(String::as_str),
            Some("10000"),
            "expire_timeout, never -1: {args:?}"
        );

        // A turn that ended was already quiet; it stays quiet, and now also
        // time-limited — and it is taken back too, so its id is asked for.
        let news = DesktopNotice {
            urgent: false,
            ..urgent.clone()
        };
        let (_, args) = notify_send_command(&news);
        assert_eq!(value_after(&args, "-t"), Some("10000"), "{args:?}");
        assert!(
            args.iter().any(|arg| arg == "-p"),
            "every notice is taken back, so every notice asks for its id: {args:?}"
        );
    }

    // -----------------------------------------------------------------
    // 03-12: a notice that stopped being true is taken back
    // -----------------------------------------------------------------

    /// A permission shown while away and answered — from the TUI, the web or
    /// the remote control: the ask leaves `pending_approvals`, and the notice
    /// goes with it.
    #[test]
    fn an_answered_permission_withdraws_its_notice() {
        let (mut app, fake, sid) = harness();
        permission_request(&mut app, &sid);
        app.sync_desktop_notices();
        assert_eq!(fake.shown().len(), 1, "the ask was shown");

        // Answered, wherever it was answered: the card is gone.
        app.sessions
            .get_mut(&sid)
            .unwrap()
            .pending_approvals
            .clear();
        app.sync_desktop_notices();

        assert_eq!(fake.closed(), vec!["d-bus 1".to_string()], "taken back");
        assert!(app.published_desktop_notices.is_empty());
    }

    /// Cancelling the turn empties the asks too; same state, same withdrawal.
    #[test]
    fn a_cancelled_permission_withdraws_its_notice() {
        let (mut app, fake, sid) = harness();
        permission_request(&mut app, &sid);
        app.sync_desktop_notices();
        assert_eq!(fake.shown().len(), 1);

        {
            let session = app.sessions.get_mut(&sid).unwrap();
            session.pending_approvals.clear();
            session.is_agent_running = false;
        }
        app.sync_desktop_notices();

        assert_eq!(fake.closed().len(), 1);
    }

    #[test]
    fn an_answered_question_withdraws_its_notice() {
        let (mut app, fake, sid) = harness();
        ask_question(&mut app, &sid);
        app.sync_desktop_notices();
        assert_eq!(fake.shown().len(), 1);

        app.sessions.get_mut(&sid).unwrap().pending_user_question = None;
        app.sync_desktop_notices();

        assert_eq!(fake.closed().len(), 1, "the question is gone");
        assert!(app.published_desktop_notices.is_empty());
    }

    /// The turn ended, the person came back to work elsewhere, and a new turn
    /// started (or a queued message woke the agent): «Ha terminado» is old news.
    #[test]
    fn a_turn_that_goes_on_withdraws_the_turn_end_notice() {
        let (mut app, fake, sid) = harness();
        app.handle_session_agent_message(&sid, AgentMessage::ResponseChunk("Listo.".into()));
        app.handle_session_agent_message(&sid, turn_complete());
        app.sync_desktop_notices();
        assert_eq!(fake.shown().len(), 1);
        assert!(!fake.shown()[0].urgent);

        app.sessions.get_mut(&sid).unwrap().is_agent_running = true;
        app.sync_desktop_notices();

        assert_eq!(fake.closed().len(), 1, "the turn goes on");
    }

    /// A chunk arriving after the turn ended is the same thing seen from the
    /// other side: the session is writing again.
    #[test]
    fn a_chunk_after_the_turn_end_withdraws_the_turn_end_notice() {
        let (mut app, fake, sid) = harness();
        app.handle_session_agent_message(&sid, AgentMessage::ResponseChunk("Listo.".into()));
        app.handle_session_agent_message(&sid, turn_complete());
        app.sync_desktop_notices();
        assert_eq!(fake.shown().len(), 1);

        app.handle_session_agent_message(&sid, AgentMessage::ResponseChunk("Otra cosa.".into()));
        app.sync_desktop_notices();

        assert_eq!(fake.closed().len(), 1, "the turn goes on");
    }

    /// The window comes back to the session the notice was about, so what it
    /// announced is on screen. Only that session's notices go.
    #[test]
    fn focus_withdraws_the_notices_of_the_session_in_front_and_no_other() {
        let (mut app, fake, active) = harness();
        let background = "bg-1".to_string();
        app.sessions.insert(
            background.clone(),
            crate::tui::session_state::TuiSessionState::new(background.clone()),
        );
        permission_request(&mut app, &background);
        permission_request(&mut app, &active);
        app.sync_desktop_notices();
        assert_eq!(fake.shown().len(), 2, "one ask each");

        // FocusGained: the window is back, showing `active`.
        app.terminal_focused = true;
        app.active_session_id = Some(active);
        app.sync_desktop_notices();

        assert_eq!(fake.closed().len(), 1, "only the one in front");
        assert_eq!(app.published_desktop_notices.len(), 1);
        assert_eq!(app.published_desktop_notices[0].session_id, background);
    }

    /// Queued for a frame, answered before it: it is not shown at all.
    #[test]
    fn a_queued_notice_that_no_longer_applies_is_never_shown() {
        let (mut app, fake, sid) = harness();
        permission_request(&mut app, &sid);
        assert_eq!(app.pending_desktop_notices.len(), 1, "queued");

        app.sessions
            .get_mut(&sid)
            .unwrap()
            .pending_approvals
            .clear();
        app.sync_desktop_notices();

        assert!(fake.shown().is_empty(), "a stale notice is not shown");
        assert!(fake.closed().is_empty(), "and nothing had to be closed");
    }

    /// The same reason to go quiet: the window is back in front before the
    /// queued notice got its frame.
    #[test]
    fn a_queued_notice_the_window_came_back_for_is_never_shown() {
        let (mut app, fake, sid) = harness();
        permission_request(&mut app, &sid);
        app.terminal_focused = true;
        app.sync_desktop_notices();

        assert!(fake.shown().is_empty());
        assert!(app.pending_desktop_notices.is_empty(), "the queue is spent");
    }

    /// Two asks from one session: one live notice, never a pile.
    #[test]
    fn two_permissions_of_one_session_do_not_leave_two_notices() {
        let (mut app, fake, sid) = harness();
        permission_request(&mut app, &sid);
        app.sync_desktop_notices();
        assert_eq!(fake.shown().len(), 1);

        permission_request(&mut app, &sid);
        app.sync_desktop_notices();

        assert_eq!(fake.shown().len(), 2, "the second ask was shown");
        assert_eq!(fake.closed(), vec!["d-bus 1".to_string()], "the first went");
        assert_eq!(app.published_desktop_notices.len(), 1);
    }

    /// Two asks answered one after the other: the second notice is one ask
    /// behind, so it goes too, and nothing is left behind in the tray.
    #[test]
    fn the_second_permission_of_a_session_is_withdrawn_when_it_is_answered() {
        let (mut app, fake, sid) = harness();
        permission_request(&mut app, &sid);
        app.sync_desktop_notices();
        permission_request(&mut app, &sid);
        app.sync_desktop_notices();
        assert_eq!(pending_approvals(&mut app, &sid), 2);

        app.sessions.get_mut(&sid).unwrap().pending_approvals.clear();
        app.sync_desktop_notices();

        assert_eq!(fake.closed().len(), 2);
        assert!(app.published_desktop_notices.is_empty());
    }

    /// Running the reconciliation twice closes a notice once.
    #[test]
    fn reconciling_twice_takes_a_notice_back_once() {
        let (mut app, fake, sid) = harness();
        permission_request(&mut app, &sid);
        app.sync_desktop_notices();
        app.sessions
            .get_mut(&sid)
            .unwrap()
            .pending_approvals
            .clear();

        app.reconcile_desktop_notices();
        app.reconcile_desktop_notices();

        assert_eq!(fake.closed().len(), 1);
    }

    /// A session that went away takes its notices with it.
    #[test]
    fn a_notice_for_a_session_that_is_gone_is_withdrawn() {
        let (mut app, fake, sid) = harness();
        permission_request(&mut app, &sid);
        app.sync_desktop_notices();
        assert_eq!(fake.shown().len(), 1);

        app.sessions.remove(&sid);
        app.sync_desktop_notices();

        assert_eq!(fake.closed().len(), 1);
    }
}
