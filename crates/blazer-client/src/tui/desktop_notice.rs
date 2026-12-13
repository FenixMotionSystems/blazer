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
//! group, and `RemoveGroupedTagWithId` for the Action Center's copy; macOS has
//! a `NSUserNotification` named by an identifier, which the centre takes back
//! too (see `MacNotifier` for why that one and not the modern API).
//!
//! Every one of those is spoken in this process (lote 169). It used to be a
//! child per notice — `gdbus` on Linux, `powershell` on Windows, `osascript` on
//! macOS — which cost a process to show and another to take back, and left
//! macOS with nothing to take back at all.
//!
//! And no notice is sticky (04-12). A permission used to be shown with
//! `critical` urgency, which in GNOME means «stay on screen until somebody
//! closes you»: the card of a permission answered in the first minute was
//! still there hours later. Every notice is now `normal` and carries a
//! deadline of its own ([`NOTICE_TIMEOUT_MS`]); taking it back early is the
//! other half, and happens when the news stops being true.
//!
//! And one switch decides for all of it, on every surface ([`enabled`] and
//! [`enabled_at`]): `BLAZER_NOTIFY=off` closes it for one run, and `[notify]
//! desktop` in the client config opens it for good, read by this TUI and by the
//! agent host alike (04-12). **Off from the factory** since lote 219 (decision
//! 6.4): a notice is something the person asks for. Under the master switch sit
//! the three boxes of that decision — [`NotifySwitches::coder`],
//! [`NotifySwitches::long_tasks`] with its threshold, and
//! [`NotifySwitches::permissions`] — and [`NotifySwitches::announces`] is the
//! one place that answers «is this one news?».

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

/// Where a notification server's answer lands once the thread that asked for
/// it has the id. `0` means «not yet»: ids start at 1.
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
    /// macOS: the identifier the delivered `NSUserNotification` was named
    /// with, which is how the one to withdraw is found in the centre again.
    UserNotificationId(String),
}

impl std::fmt::Display for NoticeHandle {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoticeHandle::NotificationId(id) => write!(out, "d-bus {}", id.load(Ordering::SeqCst)),
            NoticeHandle::ToastTag(tag) => write!(out, "toast {tag}"),
            NoticeHandle::UserNotificationId(id) => write!(out, "notification {id}"),
        }
    }
}

/// A notice waiting for the next frame, and what it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueuedNotice {
    pub session_id: String,
    pub kind: NoticeKind,
    pub notice: DesktopNotice,
    /// Not before this instant: a permission or a question waits out its grace
    /// period first, and an ask answered in the meantime is thrown away unsent
    /// (`desktop_notice_still_applies`), which is the «se retira al contestar»
    /// of the decision done the cheap way.
    pub not_before: std::time::Instant,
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
    /// Show it. `None` when there is nothing to show it with — no session bus
    /// to speak to — or when the machine barrier closed the door, and then
    /// there is nothing to register.
    fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle>;

    /// Take it back. Called once per handle.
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
/// `[notify] desktop` in the config this client reads for good. It used to be
/// that the variable silenced everything and the file silenced only the agents
/// a host ran, so a person who turned them off in the config kept getting the
/// TUI's.
///
/// **Absent is off** since lote 219 (decision 6.4). The file used to mean on
/// unless it said otherwise, so every installation was announcing turns nobody
/// had asked about, which is the «coñazo» the decision refuses.
pub(crate) fn enabled() -> bool {
    switches().desktop
}

pub(crate) fn enabled_at(config_path: Option<&std::path::Path>) -> bool {
    switches_at(config_path).desktop
}

/// The whole switch: the master, the three categories under it and the
/// threshold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NotifySwitches {
    pub desktop: bool,
    pub coder: bool,
    pub long_tasks: bool,
    pub permissions: bool,
    pub long_task_seconds: u32,
}

/// A turn of this many seconds or more is a long one (lote 211, decision 6.4).
pub(crate) const DEFAULT_LONG_TASK_SECONDS: u32 = 60;

/// How long a permission or a question waits with nobody in front of it before
/// it is worth a notice. A constant, not a preference: two clocks is one too
/// many, and this one is the same as the server's (`push::ASK_GRACE`).
pub(crate) const ASK_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

impl Default for NotifySwitches {
    fn default() -> Self {
        Self {
            desktop: false,
            coder: true,
            long_tasks: true,
            permissions: true,
            long_task_seconds: DEFAULT_LONG_TASK_SECONDS,
        }
    }
}

impl NotifySwitches {
    /// Whether this kind of news is announced at all.
    ///
    /// A permission or a question is its own category because one parked ask
    /// blocks the whole turn; a finished turn is only news when it took long
    /// enough, which is how «el chat normal no avisa nunca» is kept. `member`
    /// is the notice about an agent that runs for you while you are elsewhere —
    /// a sub-agent, a swarm member — and it belongs to the Coder box: it is
    /// agent work, not a conversation.
    pub(crate) fn announces(&self, kind: &NoticeKind, long_enough: bool, member: bool) -> bool {
        if !self.desktop {
            return false;
        }
        if member {
            return self.coder;
        }
        match kind {
            NoticeKind::Permission { .. } | NoticeKind::Question => self.permissions,
            NoticeKind::TurnDone | NoticeKind::Error => self.long_tasks && long_enough,
        }
    }

    /// Whether a turn that took `took` is one of the long ones.
    pub(crate) fn is_long(&self, took: std::time::Duration) -> bool {
        took >= std::time::Duration::from_secs(self.long_task_seconds as u64)
    }
}

/// The switch as this process reads it: the environment's door first, then the
/// file this client's cwd finds.
pub(crate) fn switches() -> NotifySwitches {
    switches_at(super::config_paths::find_client_config_path().as_deref())
}

/// The same against one explicit config file: the TUI asks about the one its
/// own cwd finds, a host about the one that governs the agent's workspace, and
/// a test about the file it just wrote.
pub(crate) fn switches_at(config_path: Option<&std::path::Path>) -> NotifySwitches {
    if !env_allows() {
        return NotifySwitches::default();
    }
    let settings = config_path
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| toml::from_str::<super::models::BlazerClientToml>(&text).ok())
        .and_then(|config| config.notify)
        .unwrap_or_default();
    let defaults = NotifySwitches::default();
    NotifySwitches {
        desktop: settings.desktop.unwrap_or(defaults.desktop),
        coder: settings.coder.unwrap_or(defaults.coder),
        long_tasks: settings.long_tasks.unwrap_or(defaults.long_tasks),
        permissions: settings.permissions.unwrap_or(defaults.permissions),
        long_task_seconds: settings
            .long_task_seconds
            .filter(|seconds| *seconds > 0)
            .unwrap_or(defaults.long_task_seconds),
    }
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

/// A tag of its own per notice, so two asks of one session cannot be mistaken
/// for each other when the old one is taken back.
///
/// The process id is in there because two Blazer windows are two processes with
/// counters of their own, and both may be showing a notice at the same time.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn notice_sequence(prefix: &str) -> String {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{sequence}", std::process::id())
}

// ---------------------------------------------------------------------------
// Linux: the desktop's notification server, over D-Bus
// ---------------------------------------------------------------------------

/// Linux (and any other unix): `org.freedesktop.Notifications`, spoken over
/// the session bus.
///
/// `Notify` answers with the id that `CloseNotification` needs, and the answer
/// is a round trip to the desktop. It is collected on a thread of its own and
/// dropped in a slot (03-12): a desktop that takes half a second to answer must
/// not stall a frame. A `close` that arrives before the id does waits for it on
/// another thread and closes then, so an already-stale notice cannot survive.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) struct LinuxNotifier;

#[cfg(all(unix, not(target_os = "macos")))]
impl DesktopNotifier for LinuxNotifier {
    fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle> {
        if barred(notice) {
            return None;
        }
        if !session_bus_present() {
            return None;
        }
        let call = notify_call(notice);
        let slot: IdSlot = Arc::new(AtomicU32::new(0));
        let landed = slot.clone();
        std::thread::spawn(move || {
            if let Some(id) = notify(&call) {
                landed.store(id, Ordering::SeqCst);
            }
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
            std::thread::spawn(move || close_notification(known));
            return;
        }
        std::thread::spawn(move || {
            // ~3 s, then give up: a notice with no id was never shown.
            for _ in 0..150 {
                let id = slot.load(Ordering::SeqCst);
                if id != 0 {
                    close_notification(id);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
    }
}

/// How long the notification server is asked to keep a notice on screen.
///
/// Every notice asks for this (04-12). A notice is a nudge: what it announces
/// has its own place (the session, the web chat, the agent's report), and a
/// card that stays until it is closed is one the person has to clean up by
/// hand.
#[cfg(all(unix, not(target_os = "macos")))]
const NOTICE_TIMEOUT_MS: u32 = 10_000;

/// The urgency every notice asks the desktop's notification server for, as the
/// freedesktop hint's byte (`1` = normal, `2` = critical).
///
/// `critical` is what makes GNOME keep a notice on screen until it is closed:
/// nobody asked for a modal, and a permission answered in the first minute
/// must not leave a card behind all afternoon (04-12).
#[cfg(all(unix, not(target_os = "macos")))]
const NOTICE_URGENCY_HINT: u8 = 1;

/// The bus name, path and interface of the desktop's notification server, as
/// the freedesktop specification spells them.
#[cfg(all(unix, not(target_os = "macos")))]
const NOTIFICATION_DEST: &str = "org.freedesktop.Notifications";
#[cfg(all(unix, not(target_os = "macos")))]
const NOTIFICATION_PATH: &str = "/org/freedesktop/Notifications";
#[cfg(all(unix, not(target_os = "macos")))]
const NOTIFICATION_INTERFACE: &str = "org.freedesktop.Notifications";

/// What `Notify` is asked, as plain data.
///
/// The call itself is a round trip over the bus and cannot be read without a
/// desktop; this can. It is also the one description both the TUI and a host
/// with no screen show through (the same notifier), so the two cannot disagree
/// about how loud a notice is or how long it stays.
#[cfg(all(unix, not(target_os = "macos")))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct NotifyCall {
    app_name: &'static str,
    replaces_id: u32,
    app_icon: &'static str,
    summary: String,
    body: String,
    actions: Vec<String>,
    urgency: u8,
    expire_timeout: i32,
}

/// The `Notify` call that shows `notice`.
///
/// `replaces_id` is 0: a notice is never redrawn in place. The old one is taken
/// back and a new one shown with an id of its own, so a notice that went stale
/// between two frames cannot come back to life.
#[cfg(all(unix, not(target_os = "macos")))]
fn notify_call(notice: &DesktopNotice) -> NotifyCall {
    NotifyCall {
        app_name: "Blazer",
        replaces_id: 0,
        app_icon: "",
        summary: notice.title.clone(),
        body: notice.body.clone(),
        actions: Vec::new(),
        urgency: NOTICE_URGENCY_HINT,
        expire_timeout: NOTICE_TIMEOUT_MS as i32,
    }
}

/// Whether this session has a message bus, read the way a client looks for one:
/// an address in `DBUS_SESSION_BUS_ADDRESS`, or the socket the runtime
/// directory holds.
///
/// Asked before anything is queued, because a notice with no bus behind it is
/// not a notice and there is nothing to take back: with none, `show` answers
/// `None` and the TUI registers no handle at all. It never fails and never
/// makes a sound.
#[cfg(all(unix, not(target_os = "macos")))]
fn bus_present(address: Option<&std::ffi::OsStr>, runtime_dir: Option<&std::ffi::OsStr>) -> bool {
    if address.is_some_and(|value| !value.is_empty()) {
        return true;
    }
    runtime_dir.is_some_and(|dir| std::path::Path::new(dir).join("bus").exists())
}

/// The same question against this process's own environment.
#[cfg(all(unix, not(target_os = "macos")))]
fn session_bus_present() -> bool {
    bus_present(
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS").as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
    )
}

/// Show `call` and answer with the id the desktop gave it.
///
/// The connection lives for one call and is dropped at the end, the way a
/// notification client does it: a session shows a handful of notices, and a
/// connection kept across them is one more thing to go stale when the desktop
/// restarts. Anything that goes wrong — no bus after all, a server that does
/// not answer, a call that hits its timeout — is no id, and then nothing is
/// left to take back.
#[cfg(all(unix, not(target_os = "macos")))]
fn notify(call: &NotifyCall) -> Option<u32> {
    use zbus::zvariant::Value;
    let connection = zbus::blocking::Connection::session().ok()?;
    let mut hints: std::collections::HashMap<&str, Value<'static>> =
        std::collections::HashMap::new();
    hints.insert("urgency", Value::U8(call.urgency));
    let reply = connection
        .call_method(
            Some(NOTIFICATION_DEST),
            NOTIFICATION_PATH,
            Some(NOTIFICATION_INTERFACE),
            "Notify",
            &(
                call.app_name,
                call.replaces_id,
                call.app_icon,
                call.summary.as_str(),
                call.body.as_str(),
                &call.actions,
                &hints,
                call.expire_timeout,
            ),
        )
        .ok()?;
    let id: u32 = reply.body().deserialize().ok()?;
    (id != 0).then_some(id)
}

/// Ask the notification server to drop notice `id`.
#[cfg(all(unix, not(target_os = "macos")))]
fn close_notification(id: u32) {
    let Ok(connection) = zbus::blocking::Connection::session() else {
        return;
    };
    let _ = connection.call_method(
        Some(NOTIFICATION_DEST),
        NOTIFICATION_PATH,
        Some(NOTIFICATION_INTERFACE),
        "CloseNotification",
        &(id,),
    );
}

// ---------------------------------------------------------------------------
// Windows: a toast with a tag and a group, and the Action Center's history
// ---------------------------------------------------------------------------

/// Windows: a toast in the Action Center, through WinRT itself.
///
/// The toast carries a tag and a group, which is what
/// `History.RemoveGroupedTagWithId` needs to take it out of the Action Center by
/// name (03-12) — a bare toast has no such handle and would stay for ever,
/// which is the bug this file is about. The AppUserModelID is `Blazer.TUI`, the
/// one an unpackaged program has to name so Windows knows whose toast it is.
///
/// It asks for no `scenario` and no `duration`: a plain `ToastGeneric` is a
/// banner Windows takes away by itself (`long` would keep it ~25 s on screen),
/// and nothing here makes it a reminder (04-12). Its copy in the Action Center
/// is what the handle above exists to remove.
///
/// **None of this can be run on Linux**, which is the machine this code was
/// written on: the WinRT activation and the toast on a real desktop. It does
/// compile for `x86_64-pc-windows-msvc`, which is what CI and the release job
/// do with it; what has never been seen is the toast on screen. See the report.
#[cfg(windows)]
pub(crate) struct WindowsNotifier;

#[cfg(windows)]
const TOAST_GROUP: &str = "blazer-tui";
#[cfg_attr(not(windows), allow(dead_code))]
const TOAST_APP_ID: &str = "Blazer.TUI";
/// The name Windows puts on Blazer's toasts.
#[cfg_attr(not(windows), allow(dead_code))]
const TOAST_DISPLAY_NAME: &str = "Blazer";

/// Where Windows looks up who an app id belongs to, under `HKEY_CURRENT_USER`.
///
/// A program with no installer and no Start-menu shortcut has an app id nobody
/// registered, and Windows drops its toasts without a word: that is why the
/// notices never showed on Windows (10-12). Writing the id here, with a display
/// name, is how an unpackaged app gets its toasts shown; it needs no admin.
#[cfg_attr(not(windows), allow(dead_code))]
fn toast_identity_key(app_id: &str) -> String {
    format!(r"Software\Classes\AppUserModelId\{app_id}")
}

/// Register Blazer's app id once per process, before the first toast. A
/// failure is silent: the toast is then dropped, as it was before.
#[cfg(windows)]
fn register_toast_identity() {
    use std::sync::Once;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let path = HSTRING::from(toast_identity_key(TOAST_APP_ID));
        let mut key = HKEY::default();
        // SAFETY: plain Win32 calls with owned, NUL-terminated strings and a
        // key handle that is closed below.
        unsafe {
            let created = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &path,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            );
            if created != ERROR_SUCCESS {
                return;
            }
            let name: Vec<u16> = TOAST_DISPLAY_NAME
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let bytes = std::slice::from_raw_parts(name.as_ptr().cast::<u8>(), name.len() * 2);
            let _ = RegSetValueExW(
                key,
                &HSTRING::from("DisplayName"),
                None,
                REG_SZ,
                Some(bytes),
            );
            let _ = RegCloseKey(key);
        }
    });
}

#[cfg(windows)]
impl DesktopNotifier for WindowsNotifier {
    fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle> {
        if barred(notice) {
            return None;
        }
        let tag = notice_sequence("blazer");
        let xml = toast_xml(&notice.title, &notice.body);
        // Showing is a round trip to the shell's notification service, and the
        // frame that asks for it must not wait. The tag is ours, so the handle
        // is known before the toast exists.
        let shown = tag.clone();
        std::thread::spawn(move || show_toast(&shown, &xml));
        Some(NoticeHandle::ToastTag(tag))
    }

    fn close(&mut self, handle: &NoticeHandle) {
        let NoticeHandle::ToastTag(tag) = handle else {
            return;
        };
        let gone = tag.clone();
        std::thread::spawn(move || withdraw_toast(&gone));
    }
}

/// The toast's XML, with the words escaped rather than interpolated.
///
/// One `text` line for the title and one for the body, inside the
/// `ToastGeneric` binding. It is built here, out of the module that shows it, so
/// the escaping can be read and tested on a machine that has no toast to show.
#[cfg_attr(not(windows), allow(dead_code))]
fn toast_xml(title: &str, body: &str) -> String {
    let title = xml_escape(title);
    let body = xml_escape(body);
    format!("<toast><visual><binding template=\"ToastGeneric\"><text>{title}</text><text>{body}</text></binding></visual></toast>")
}

/// `text` as XML character data.
///
/// The five characters that would end the string early become entities, and the
/// control characters XML 1.0 cannot carry even escaped become spaces. A
/// permission can hold any of them — `rm -rf x < /dev/null` is a command, not
/// markup — and an unescaped one would either break `LoadXml` or add elements
/// of its own to the document.
#[cfg_attr(not(windows), allow(dead_code))]
fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            c if c.is_control() && !matches!(c, '\t' | '\n' | '\r') => escaped.push(' '),
            c => escaped.push(c),
        }
    }
    escaped
}

/// Show the toast `tag` names, from the document `xml`, as `Blazer.TUI`.
#[cfg(windows)]
fn show_toast(tag: &str, xml: &str) {
    use windows::core::HSTRING;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

    register_toast_identity();
    let Ok(document) = XmlDocument::new() else {
        return;
    };
    if document.LoadXml(&HSTRING::from(xml)).is_err() {
        return;
    }
    let Ok(toast) = ToastNotification::CreateToastNotification(&document) else {
        return;
    };
    if toast.SetTag(&HSTRING::from(tag)).is_err()
        || toast.SetGroup(&HSTRING::from(TOAST_GROUP)).is_err()
    {
        return;
    }
    if let Ok(notifier) =
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(TOAST_APP_ID))
    {
        let _ = notifier.Show(&toast);
    }
}

/// Take the toast `tag` names out of the Action Center, banner and all.
#[cfg(windows)]
fn withdraw_toast(tag: &str) {
    use windows::core::HSTRING;
    use windows::UI::Notifications::ToastNotificationManager;

    if let Ok(history) = ToastNotificationManager::History() {
        let _ = history.RemoveGroupedTagWithId(
            &HSTRING::from(tag),
            &HSTRING::from(TOAST_GROUP),
            &HSTRING::from(TOAST_APP_ID),
        );
    }
}

// ---------------------------------------------------------------------------
// macOS: NSUserNotification, which does keep the notice to take it back
// ---------------------------------------------------------------------------

/// macOS: a `NSUserNotification`, delivered by `NSUserNotificationCenter`.
///
/// `UNUserNotificationCenter` is the modern API and the wrong one here: it
/// reads the running program's bundle, and the first message to it from a
/// binary with no bundle — which is what `cargo run` and an installed `blazer`
/// are — aborts the process instead of posting anything. `NSUserNotification`
/// is deprecated since 10.14 and still delivers for a binary with no bundle,
/// naming the notice after the terminal that started Blazer. That is the
/// trade: a deprecated API that works beats a current one that cannot.
///
/// Withdrawing works here too, which `osascript` never allowed: the notice is
/// delivered with an identifier of its own, and the centre hands back what it
/// holds so the one with that identifier can be taken out (03-12). What is out
/// of reach is the copy the person has already seen — a banner that macOS has
/// put in Notification Center is the person's own setting for Blazer, not ours
/// to override.
#[cfg(target_os = "macos")]
pub(crate) struct MacNotifier;

#[cfg(target_os = "macos")]
impl DesktopNotifier for MacNotifier {
    fn show(&mut self, notice: &DesktopNotice) -> Option<NoticeHandle> {
        if barred(notice) {
            return None;
        }
        let identifier = notice_sequence("blazer");
        deliver_notification(&identifier, notice);
        Some(NoticeHandle::UserNotificationId(identifier))
    }

    fn close(&mut self, handle: &NoticeHandle) {
        let NoticeHandle::UserNotificationId(identifier) = handle else {
            return;
        };
        withdraw_notification(identifier);
    }
}

/// Hand `notice` to the centre under `identifier`.
///
/// Delivering is a message to a framework object in this process, not a round
/// trip to another program: it neither blocks a frame nor needs a thread of its
/// own, unlike the bus calls and the toast.
///
/// `allow(deprecated)` on the pair below is the trade the struct documents:
/// every one of these calls is deprecated, and the modern replacement is the
/// one that cannot run without a bundle.
#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn deliver_notification(identifier: &str, notice: &DesktopNotice) {
    use objc2_foundation::{NSString, NSUserNotification, NSUserNotificationCenter};

    let notification = NSUserNotification::new();
    notification.setIdentifier(Some(&NSString::from_str(identifier)));
    notification.setTitle(Some(&NSString::from_str(&notice.title)));
    notification.setInformativeText(Some(&NSString::from_str(&notice.body)));
    NSUserNotificationCenter::defaultUserNotificationCenter().deliverNotification(&notification);
}

/// Take the notice `identifier` names out of Notification Center, if it is
/// still there. The centre matches by identifier, so the object is looked up
/// rather than kept: a `NSUserNotification` is not `Send`, and a handle that
/// crossed a thread holding one would not compile.
#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn withdraw_notification(identifier: &str) {
    use objc2_foundation::NSUserNotificationCenter;

    let center = NSUserNotificationCenter::defaultUserNotificationCenter();
    for delivered in center.deliveredNotifications().to_vec() {
        let named = delivered
            .identifier()
            .is_some_and(|name| name.to_string() == identifier);
        if named {
            center.removeDeliveredNotification(&delivered);
        }
    }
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
        long_enough: bool,
    ) {
        let switches = self.notify_switches();
        if !switches.desktop {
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
        if !switches.announces(&kind, long_enough, member.is_some()) {
            return;
        }
        let title = match member {
            Some(name) => format!(
                "Blazer · {}",
                blazer_core::subagent_name::display_name(&name)
            ),
            None => "Blazer".to_string(),
        };
        // An ask waits out its grace period before it is worth a notice; a
        // turn that ended is news at once.
        let not_before = match kind {
            NoticeKind::Permission { .. } | NoticeKind::Question => {
                std::time::Instant::now() + self.desktop_notice_grace
            }
            NoticeKind::TurnDone | NoticeKind::Error => std::time::Instant::now(),
        };
        self.pending_desktop_notices.push(QueuedNotice {
            session_id: session_id.to_string(),
            kind,
            notice: DesktopNotice {
                title,
                body,
                urgent,
            },
            not_before,
        });
    }

    /// The switch in force here. In server mode it is the server's, because the
    /// preference travels between devices (decision 6.4) and the TUI is one of
    /// them; in direct mode it is the file's. A server answer that has not
    /// arrived yet is not a yes: the notices stay off until it says otherwise.
    pub(super) fn notify_switches(&self) -> NotifySwitches {
        match self.server_notify_switches {
            Some(switches) => switches,
            None if self.resolved_connection_mode_snapshot() == "server" => NotifySwitches::default(),
            None => switches(),
        }
    }

    /// Show what was queued, and skip what stopped being true while it waited
    /// for a frame: «if the window is back in front, it is not shown».
    pub(super) fn deliver_desktop_notices(&mut self) {
        for queued in std::mem::take(&mut self.pending_desktop_notices) {
            // Its grace period has not run out: it waits for another frame, and
            // the re-check below happens then.
            if std::time::Instant::now() < queued.not_before {
                self.pending_desktop_notices.push(queued);
                continue;
            }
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
    pub(super) fn desktop_notice_still_applies(&self, session_id: &str, kind: &NoticeKind) -> bool {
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
mod transport_tests {
    use super::*;

    /// The toast's words are XML character data, not markup.
    ///
    /// A permission's arguments reach the notice, and `rm -rf x < /dev/null` is
    /// a command: interpolated as it came, it would either make `LoadXml` fail
    /// or add elements of its own to the document. Every character that can
    /// end the string early is escaped, and the two lines keep their own
    /// `text`.
    #[test]
    fn the_toast_escapes_its_words() {
        let xml = toast_xml("Blazer · agente-1", "rm -rf x < /dev/null & «sí»");
        assert!(
            xml.contains("<text>rm -rf x &lt; /dev/null &amp; «sí»</text>"),
            "{xml}"
        );
        assert!(
            xml.contains("<text>Blazer · agente-1</text>"),
            "the title is its own line: {xml}"
        );
        assert!(
            !xml.contains("< /dev/null"),
            "the body opened no markup of its own: {xml}"
        );
        // The document itself is the only markup left.
        assert_eq!(xml.matches("<text>").count(), 2, "{xml}");
        assert_eq!(xml.matches("</text>").count(), 2, "{xml}");
    }

    /// The quotes are escaped too, in both flavours: a body is not an
    /// attribute, but `&quot;` costs nothing and keeps one escape for every
    /// place a notice could reach.
    #[test]
    fn the_toast_escapes_quotes_and_cannot_grow_elements() {
        let xml = toast_xml("dijo \"hola\"", "x</text><text>evil</text><text>y");
        assert!(xml.contains("&quot;hola&quot;"), "{xml}");
        assert_eq!(
            xml.matches("<text>").count(),
            2,
            "two lines, never more: {xml}"
        );
        assert_eq!(xml.matches("</text>").count(), 2, "{xml}");
        assert!(xml_escape("it's") == "it&apos;s");
    }

    /// XML 1.0 cannot carry most control characters even escaped, so they
    /// become spaces instead of an invalid document.
    #[test]
    fn the_toast_drops_the_characters_xml_cannot_carry() {
        let escaped = xml_escape("a\u{1b}[31mred\u{7}b");
        assert!(
            !escaped.chars().any(char::is_control),
            "no control characters left: {escaped:?}"
        );
        assert_eq!(escaped, "a [31mred b");
    }

    /// Each desktop's receipt says which one it is, so a log line — and a test —
    /// can tell a d-bus id from a toast tag from a macOS identifier.
    #[test]
    fn a_handle_names_the_desktop_it_came_from() {
        let slot = Arc::new(AtomicU32::new(7));
        assert_eq!(NoticeHandle::NotificationId(slot).to_string(), "d-bus 7");
        assert_eq!(
            NoticeHandle::ToastTag("blazer-1-2".into()).to_string(),
            "toast blazer-1-2"
        );
        assert_eq!(
            NoticeHandle::UserNotificationId("blazer-1-3".into()).to_string(),
            "notification blazer-1-3"
        );
    }

    /// Two notices never share a tag, and the process id is part of it: two
    /// Blazer windows are two processes with counters of their own.
    #[test]
    fn every_notice_gets_its_own_tag() {
        let first = notice_sequence("blazer");
        let second = notice_sequence("blazer");
        assert_ne!(first, second);
        let own = format!("blazer-{}-", std::process::id());
        assert!(first.starts_with(&own), "{first}");
        assert!(second.starts_with(&own), "{second}");
    }

    /// A notice on a real desktop: it goes out, the notification server gives
    /// it an id, and `CloseNotification` takes it back.
    ///
    /// `#[ignore]`, because it needs a session bus and a person looking at the
    /// screen. Run by hand with
    /// `cargo test -p blazer-client --bin blazer a_real_notice -- --ignored`.
    ///
    /// It calls `notify` rather than `show` on purpose: `barred` is true in
    /// every test build, and this is the one test that was asked to go out.
    /// What it cannot check is the banner itself — D-Bus answers a
    /// `CloseNotification` with silence — so the sleep is for the eyes, and the
    /// id is the proof that the desktop took the notice.
    #[test]
    #[ignore = "needs a session bus and someone looking at the screen"]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn a_real_notice_goes_out_and_is_taken_back() {
        if !session_bus_present() {
            eprintln!("no session bus: nothing to show");
            return;
        }
        let notice = DesktopNotice {
            title: "Blazer · prueba del lote 169".into(),
            body: "Este aviso se retira solo en cinco segundos".into(),
            urgent: false,
        };
        let id = notify(&notify_call(&notice)).expect("the desktop took the notice and gave an id");
        assert!(id != 0, "ids start at 1");
        std::thread::sleep(std::time::Duration::from_secs(5));
        close_notification(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows only shows the toasts of an app id registered under the user's
    /// classes, with a name to put on them.
    #[test]
    fn the_windows_app_id_is_registered_where_windows_looks() {
        assert_eq!(
            toast_identity_key(TOAST_APP_ID),
            r"Software\Classes\AppUserModelId\Blazer.TUI"
        );
        assert_eq!(TOAST_DISPLAY_NAME, "Blazer");
    }
    use crate::tui::App;
    use blazer_core::AgentMessage;
    use std::sync::Mutex;

    /// A window that is not in front, with the notices switched ON and the
    /// grace period shortened to nothing.
    ///
    /// Off is the factory's answer since lote 219 (decision 6.4), so every test
    /// that expects a notice has to ask for one, exactly like a person would.
    fn unfocused_app() -> (App, String) {
        notice_switched_on();
        let mut app = App::default();
        app.terminal_focused = false;
        app.desktop_notice_grace = std::time::Duration::ZERO;
        let sid = app.active_session_id.clone().expect("default session");
        (app, sid)
    }

    /// The config this test's process reads, with the notices switched on and
    /// the three boxes at their factory answer.
    ///
    /// The thread-local override is the only way in: the person's own file must
    /// never decide whether a test passes. The guard and the folder are leaked
    /// on purpose — they have to outlive the test that asked for them, and a
    /// temp folder at the end of a run costs nothing.
    fn notice_switched_on() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[notify]\ndesktop = true\n").expect("config");
        std::mem::forget(
            crate::tui::config_paths::test_override::override_client_config_path(path),
        );
        std::mem::forget(dir);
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
            Some(NoticeHandle::NotificationId(Arc::new(AtomicU32::new(id))))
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
    /// person's own config must never decide whether this passes. Since lote
    /// 219 the same file is where a yes comes from: absent is off (6.4).
    #[test]
    fn the_client_config_switch_silences_the_tui_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blazer-client.toml");
        // No `[notify]` table at all: off, because nobody said yes.
        std::fs::write(&path, "[ui]\nlang = \"en\"\n").unwrap();
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path.clone());
        let mut app = App::default();
        app.terminal_focused = false;
        app.desktop_notice_grace = std::time::Duration::ZERO;
        let sid = app.active_session_id.clone().unwrap();
        permission_request(&mut app, &sid);
        assert!(
            app.pending_desktop_notices.is_empty(),
            "absent is off: {:?}",
            app.pending_desktop_notices
        );

        // And an explicit false is false.
        std::fs::write(&path, "[notify]\ndesktop = false\n").unwrap();
        permission_request(&mut app, &sid);
        assert!(
            app.pending_desktop_notices.is_empty(),
            "the switch has to be obeyed: {:?}",
            app.pending_desktop_notices
        );
    }

    /// The chat normal no avisa nunca: a turn that took two seconds is not
    /// news, however much the person asked to be told about long ones
    /// (decision 6.4, lote 219).
    #[test]
    fn a_short_turn_is_not_news() {
        let (mut app, sid) = unfocused_app();
        let mut short = turn_complete();
        if let AgentMessage::ResponseComplete { duration_ms, .. } = &mut short {
            *duration_ms = 5_000;
        }
        app.handle_session_agent_message(&sid, short);
        assert!(
            app.pending_desktop_notices.is_empty(),
            "five seconds is not a long task: {:?}",
            app.pending_desktop_notices
        );
    }

    /// Each box covers its own category. A turn end needs «tareas largas», a
    /// permission needs «permisos y preguntas», and the work of an agent that
    /// runs while you are elsewhere needs the Coder box.
    #[test]
    fn the_three_boxes_decide_what_is_announced() {
        let (mut app, sid) = unfocused_app();
        let mut switches = app.notify_switches();
        switches.long_tasks = false;
        app.server_notify_switches = Some(switches);
        app.handle_session_agent_message(&sid, turn_complete());
        assert!(
            app.pending_desktop_notices.is_empty(),
            "the long-tasks box is off: {:?}",
            app.pending_desktop_notices
        );

        let (mut app, sid) = unfocused_app();
        let mut switches = app.notify_switches();
        switches.permissions = false;
        app.server_notify_switches = Some(switches);
        permission_request(&mut app, &sid);
        assert!(
            app.pending_desktop_notices.is_empty(),
            "the permissions box is off: {:?}",
            app.pending_desktop_notices
        );

        let (mut app, sid) = unfocused_app();
        let mut switches = app.notify_switches();
        switches.coder = false;
        app.server_notify_switches = Some(switches);
        if let Some(session) = app.sessions.get_mut(&sid) {
            session.is_subagent = true;
            session.sub_agent_name = Some("revisor".to_string());
        }
        permission_request(&mut app, &sid);
        assert!(
            app.pending_desktop_notices.is_empty(),
            "the Coder box is off and a member's notice is agent work: {:?}",
            app.pending_desktop_notices
        );
    }

    /// An ask waits fifteen seconds with nobody in front of it: queued at once,
    /// shown only when the grace has run out, and thrown away if it was
    /// answered in the meantime (`desktop_notice_still_applies`).
    #[test]
    fn an_ask_waits_out_its_grace_before_it_is_shown() {
        let (mut app, sid) = unfocused_app();
        app.desktop_notice_grace = std::time::Duration::from_secs(15);
        let notifier = FakeNotifier::default();
        app.desktop_notifier = Box::new(notifier.clone());
        permission_request(&mut app, &sid);

        app.deliver_desktop_notices();
        assert!(notifier.shown().is_empty(), "the grace has not run out");
        assert_eq!(app.pending_desktop_notices.len(), 1, "it waits, not lost");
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
                rich: None,
                position: None,
            },
        );
    }

    /// A turn that took longer than the threshold: since lote 219 a finished
    /// turn is news only when it was one of the long ones (decision 6.4).
    fn turn_complete() -> AgentMessage {
        AgentMessage::ResponseComplete {
            estimated_prompt_tokens: 0,
            tokens_used: 1200,
            duration_ms: 61_000,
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

    /// A permission is the loudest thing a notice says, and it used to say it
    /// with `critical`: in GNOME that stays on screen until the person closes
    /// it, so a permission answered in the first minute left a card behind all
    /// afternoon (04-12). No notice is a modal: normal urgency and a deadline
    /// of its own.
    ///
    /// The call read here is the one this notifier hands to the desktop, and the
    /// TUI and the host with no screen both show through it, so this test
    /// speaks for both.
    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn no_notice_asks_the_desktop_to_keep_it() {
        let urgent = DesktopNotice {
            title: "Blazer · agente-1".into(),
            body: "Espera tu permiso para skill_write".into(),
            urgent: true,
        };

        let call = notify_call(&urgent);
        assert_eq!(call.app_name, "Blazer");
        assert_eq!(
            call.replaces_id, 0,
            "a notice is never redrawn in place: the old one goes and a new one comes"
        );
        assert_eq!(call.urgency, 1, "normal, never critical");
        assert_eq!(
            call.expire_timeout, 10_000,
            "an expiry of its own, never -1"
        );
        assert_eq!(call.summary, "Blazer · agente-1");
        assert_eq!(call.body, "Espera tu permiso para skill_write");
        assert!(call.actions.is_empty(), "no buttons to press");

        // A turn that ended was already quiet, and stays quiet: `urgent` is
        // what kitty reads and what tells the tests an ask from news, never
        // what the desktop is told.
        let news = DesktopNotice {
            urgent: false,
            ..urgent
        };
        let call = notify_call(&news);
        assert_eq!(call.urgency, 1);
        assert_eq!(call.expire_timeout, 10_000);
    }

    /// No session bus means no notice and no error: the desktop is not there to
    /// show one, and there is nothing to take back.
    ///
    /// The bus is looked for the way a client looks for it, and the answer is
    /// read here from a pair of paths rather than from this machine's own
    /// environment, so the test says the same on a desktop and on a runner.
    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn a_session_with_no_bus_shows_nothing() {
        use std::ffi::OsStr;

        assert!(!bus_present(None, None), "nothing to speak to");
        assert!(
            bus_present(Some(OsStr::new("unix:path=/run/user/1000/bus")), None),
            "an address says where the bus is"
        );
        assert!(
            !bus_present(Some(OsStr::new("")), None),
            "an empty address is not an address"
        );

        let without = tempfile::tempdir().unwrap();
        assert!(
            !bus_present(None, Some(without.path().as_os_str())),
            "no socket in that runtime directory"
        );

        let with = tempfile::tempdir().unwrap();
        std::fs::write(with.path().join("bus"), b"").unwrap();
        assert!(
            bus_present(Some(OsStr::new("")), Some(with.path().as_os_str())),
            "the runtime directory holds the socket"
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

        app.sessions
            .get_mut(&sid)
            .unwrap()
            .pending_approvals
            .clear();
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
