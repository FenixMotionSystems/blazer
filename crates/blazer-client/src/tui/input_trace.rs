//! Opt-in raw input event dump, enabled with `BLAZER_INPUT_TRACE=1`.
//!
//! Three terminal bugs (Ctrl+C in WezTerm, Ctrl+Enter and image paste in the
//! VS Code terminal) cannot be diagnosed by guessing. This module records what
//! crossterm actually delivered, before `normalize_altgr` and `paste_burst`
//! rewrite it. With the variable unset there is no file and no per-event env
//! lookup: the caller holds an `Option` and checks it once per event.

use crossterm::event::{
    Event, KeyEvent, KeyEventState, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use std::fs::File;
use std::io::Write;
use std::path::Path;

/// Formats one crossterm event as a log line. Pure so the format is fixed by
/// tests without touching the filesystem; `at` is passed in for the same
/// reason.
pub fn format_event(at: &str, event: &Event) -> String {
    let body = match event {
        Event::Key(key) => format_key(key),
        Event::Mouse(mouse) => format_mouse(mouse),
        // Never the text itself: a paste can carry passwords or API keys.
        Event::Paste(text) => format!(
            "Paste len={} newlines={}",
            text.chars().count(),
            text.contains('\n') || text.contains('\r')
        ),
        Event::Resize(columns, rows) => format!("Resize columns={columns} rows={rows}"),
        Event::FocusGained => "Focus gained".to_string(),
        Event::FocusLost => "Focus lost".to_string(),
    };
    format!("{at} {body}")
}

/// First line of the dump. `kitty_keyboard` is the result of actually pushing
/// the enhancement flags at startup: a key that never arrives as CSI-u is
/// often explained by this being `off`.
pub fn format_header(at: &str, term: &str, term_program: &str, os: &str, kitty: bool) -> String {
    format!(
        "# {at} TERM={term} TERM_PROGRAM={term_program} os={os} kitty_keyboard={}",
        if kitty { "on" } else { "off" }
    )
}

/// Writer for the opt-in dump. Holding this is the only per-event cost when
/// tracing is on; when it is off the caller has `None` and writes nothing.
pub struct InputTrace {
    file: File,
}

impl InputTrace {
    /// Opens `~/.blazer/input-trace.log` when `BLAZER_INPUT_TRACE=1` (same
    /// values as `BLAZER_RENDER_TRACE`). `kitty_keyboard` is whether the
    /// enhanced protocol was actually pushed at startup. Without the variable
    /// this returns before touching the filesystem.
    pub fn from_env(kitty_keyboard: bool) -> Option<Self> {
        if !matches!(
            std::env::var("BLAZER_INPUT_TRACE").as_deref(),
            Ok("1" | "true")
        ) {
            return None;
        }
        let path = dirs::home_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join(".blazer")
            .join("input-trace.log");
        Self::open(&path, kitty_keyboard).ok()
    }

    fn open(path: &Path, kitty_keyboard: bool) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Fresh file per run: the dump is read from one reproduction, and
        // appending would mix in older terminals and confuse the header.
        let mut file = File::create(path)?;
        writeln!(
            file,
            "{}",
            format_header(
                &now_timestamp(),
                &env_or_unset("TERM"),
                &env_or_unset("TERM_PROGRAM"),
                std::env::consts::OS,
                kitty_keyboard,
            )
        )?;
        Ok(Self { file })
    }

    /// Appends one line. Write errors are ignored on purpose: a diagnostic
    /// must never take down the TUI.
    pub fn record(&mut self, event: &Event) {
        let _ = writeln!(self.file, "{}", format_event(&now_timestamp(), event));
    }
}

fn env_or_unset(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| "unset".to_string())
}

fn now_timestamp() -> String {
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string()
}

fn format_key(key: &KeyEvent) -> String {
    format!(
        "Key code={:?} modifiers={} kind={:?} state={}",
        key.code,
        format_modifiers(key.modifiers),
        key.kind,
        format_state(key.state)
    )
}

/// Spelled out instead of `Debug` for `bitflags` so the line reads
/// `modifiers=CONTROL|SHIFT` and not an implementation detail.
fn format_modifiers(modifiers: KeyModifiers) -> String {
    let mut names = Vec::new();
    for (flag, name) in [
        (KeyModifiers::SHIFT, "SHIFT"),
        (KeyModifiers::CONTROL, "CONTROL"),
        (KeyModifiers::ALT, "ALT"),
        (KeyModifiers::SUPER, "SUPER"),
        (KeyModifiers::HYPER, "HYPER"),
        (KeyModifiers::META, "META"),
    ] {
        if modifiers.contains(flag) {
            names.push(name);
        }
    }
    if names.is_empty() {
        "NONE".to_string()
    } else {
        names.join("|")
    }
}

fn format_mouse(mouse: &MouseEvent) -> String {
    let (kind, button) = match mouse.kind {
        MouseEventKind::Down(button) => ("Down", button_name(button)),
        MouseEventKind::Up(button) => ("Up", button_name(button)),
        MouseEventKind::Drag(button) => ("Drag", button_name(button)),
        MouseEventKind::Moved => ("Moved", "-"),
        MouseEventKind::ScrollUp => ("ScrollUp", "-"),
        MouseEventKind::ScrollDown => ("ScrollDown", "-"),
        MouseEventKind::ScrollLeft => ("ScrollLeft", "-"),
        MouseEventKind::ScrollRight => ("ScrollRight", "-"),
    };
    format!(
        "Mouse kind={kind} button={button} column={} row={}",
        mouse.column, mouse.row
    )
}

fn button_name(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "Left",
        MouseButton::Right => "Right",
        MouseButton::Middle => "Middle",
    }
}

fn format_state(state: KeyEventState) -> String {
    let mut names = Vec::new();
    for (flag, name) in [
        (KeyEventState::KEYPAD, "KEYPAD"),
        (KeyEventState::CAPS_LOCK, "CAPS_LOCK"),
        (KeyEventState::NUM_LOCK, "NUM_LOCK"),
    ] {
        if state.contains(flag) {
            names.push(name);
        }
    }
    if names.is_empty() {
        "NONE".to_string()
    } else {
        names.join("|")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    #[test]
    fn a_key_with_modifiers_reports_code_modifiers_kind_and_state() {
        let event = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(
            format_event("2026-11-11 10:00:00.123", &event),
            "2026-11-11 10:00:00.123 Key code=Char('c') \
             modifiers=CONTROL kind=Press state=NONE"
        );
    }

    #[test]
    fn a_mouse_drag_reports_kind_button_and_position() {
        let event = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 12,
            row: 7,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            format_event("2026-11-11 10:00:00.123", &event),
            "2026-11-11 10:00:00.123 Mouse kind=Drag button=Left column=12 row=7"
        );
    }

    #[test]
    fn a_paste_reports_only_its_length_and_newlines() {
        // A paste can carry a password or an API key, so the text must never
        // reach the log.
        let event = Event::Paste("secret\nvalue".to_string());
        let line = format_event("2026-11-11 10:00:00.123", &event);
        assert_eq!(line, "2026-11-11 10:00:00.123 Paste len=12 newlines=true");
        assert!(!line.contains("secret"));
        assert!(!line.contains("value"));
    }

    #[test]
    fn the_header_names_the_terminal_the_os_and_whether_kitty_was_enabled() {
        assert_eq!(
            format_header(
                "2026-11-11 10:00:00.123",
                "xterm-kitty",
                "WezTerm",
                "linux",
                true
            ),
            "# 2026-11-11 10:00:00.123 TERM=xterm-kitty TERM_PROGRAM=WezTerm \
             os=linux kitty_keyboard=on"
        );
        assert!(
            format_header("t", "xterm", "unset", "windows", false).ends_with("kitty_keyboard=off")
        );
    }

    /// The real path is `~/.blazer/input-trace.log`; tests get a TempDir so
    /// they never touch the user's data.
    #[test]
    fn the_writer_starts_with_the_header_and_never_writes_the_paste_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input-trace.log");
        let mut trace = InputTrace::open(&path, true).unwrap();
        trace.record(&Event::Paste("secreto\nlinea".to_string()));

        let text = std::fs::read_to_string(&path).unwrap();
        let first = text.lines().next().unwrap();
        assert!(first.starts_with('#'));
        assert!(first.contains("kitty_keyboard=on"));
        assert!(text.contains("Paste len=13 newlines=true"));
        assert!(!text.contains("secreto"));
    }
}
