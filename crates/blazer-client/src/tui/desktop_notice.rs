//! Desktop notices: the TUI tells the person when it needs them or is done,
//! but only when the session the news is about is not in front of them.
//!
//! Javiju's rule (15-11): an agent that finishes or needs something tells
//! whoever drives it, through that one's channel. Someone looking at the TUI
//! sees it live; someone who is not gets a system notice. (A Claude session
//! driving Blazer through MCP gets the stop as `agent_wait`'s result.)
//!
//! The handler only queues a notice; the run loop delivers it between frames,
//! so nothing here writes to the terminal in the middle of a draw.

use std::io::Write;

/// What happened, in the words the notice shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DesktopNotice {
    pub title: String,
    pub body: String,
    /// Waiting on the person (a permission or a question), not just news.
    pub urgent: bool,
}

/// `BLAZER_NOTIFY=off` (or `0`, `no`, `false`) turns notices off.
pub(crate) fn enabled() -> bool {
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

/// Show the notice. Best effort: a notice that cannot be shown is not an
/// error worth interrupting anyone for.
pub(crate) fn deliver(notice: &DesktopNotice) {
    if in_kitty() {
        let mut out = std::io::stdout();
        let _ = out.write_all(kitty_sequence(notice).as_bytes());
        let _ = out.flush();
        return;
    }
    deliver_native(notice);
}

/// The same notice, through the desktop's own notifier only — never through
/// the terminal.
///
/// The host (MCP, `blazer agents`) owns its stdout: it carries JSON-RPC lines
/// or a report. Writing an OSC sequence there would put terminal escapes in
/// the middle of the protocol, so a child agent's notice goes to notify-send
/// (or osascript) and nowhere else.
pub(crate) fn deliver_native(notice: &DesktopNotice) {
    // A test build never rings the person's desktop notifier. The suite once
    // put real notices on the screen (01-12); the door records the request and
    // stops. See `crate::tui::machine_guard`.
    if crate::tui::machine_guard::barred() {
        crate::tui::machine_guard::stopped(crate::tui::machine_guard::MachineExit::Notice {
            title: notice.title.clone(),
            body: notice.body.clone(),
        });
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display notification {:?} with title {:?}",
            escape_safe(&notice.body),
            escape_safe(&notice.title)
        );
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let urgency = if notice.urgent { "critical" } else { "normal" };
        let _ = std::process::Command::new("notify-send")
            .args(["-a", "Blazer", "-u", urgency, &notice.title, &notice.body])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    #[cfg(not(any(unix, target_os = "macos")))]
    {
        let _ = notice;
    }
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
    pub(super) fn queue_desktop_notice(&mut self, session_id: &str, body: String, urgent: bool) {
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
        self.pending_desktop_notices.push(DesktopNotice { title, body, urgent });
    }

    /// Show what was queued. Called by the run loop between frames.
    pub(super) fn deliver_desktop_notices(&mut self) {
        for notice in std::mem::take(&mut self.pending_desktop_notices) {
            deliver(&notice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::App;
    use blazer_core::AgentMessage;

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
            },
        );
    }

    #[test]
    fn a_permission_while_away_queues_an_urgent_notice() {
        let (mut app, sid) = unfocused_app();
        permission_request(&mut app, &sid);
        let notice = app.pending_desktop_notices.first().expect("a notice");
        assert!(notice.urgent);
        assert!(notice.body.contains("bash"), "{notice:?}");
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
        let notice = app.pending_desktop_notices.last().expect("a notice");
        assert!(!notice.urgent);
    }

    #[test]
    fn a_background_sessions_permission_queues_a_notice_even_when_the_window_has_focus() {
        let (mut app, _active, background) = app_with_background_session();
        permission_request(&mut app, &background);
        let notice = app.pending_desktop_notices.first().expect("a notice");
        assert!(notice.urgent);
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
        app.handle_session_agent_message(
            &sid,
            AgentMessage::AskUserQuestion {
                question: "¿Borro la rama vieja?".into(),
                options: vec!["sí".into(), "no".into()],
                allow_freeform: false,
            },
        );
        let notice = app.pending_desktop_notices.first().expect("a notice");
        assert!(notice.urgent);
        assert!(notice.body.contains("¿Borro la rama vieja?"), "{notice:?}");
    }

    fn turn_complete() -> AgentMessage {
        AgentMessage::ResponseComplete {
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
        app.handle_session_agent_message(&sid, AgentMessage::ResponseChunk("Listo: tests en verde.\nDetalles…".into()));
        app.handle_session_agent_message(&sid, turn_complete());
        let notice = app.pending_desktop_notices.last().expect("a notice");
        assert!(!notice.urgent);
        assert!(notice.body.contains("Listo: tests en verde."), "{notice:?}");
    }

    #[test]
    fn a_swarm_members_turn_end_is_not_news_but_its_permission_is() {
        let (mut app, sid) = unfocused_app();
        app.sessions.get_mut(&sid).unwrap().is_subagent = true;
        app.handle_session_agent_message(&sid, turn_complete());
        assert!(app.pending_desktop_notices.is_empty(), "a member finishing is noise");
        permission_request(&mut app, &sid);
        assert_eq!(app.pending_desktop_notices.len(), 1, "a member waiting blocks work");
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
    /// and no notifier may run.
    #[test]
    fn a_test_build_never_rings_the_desktop_notifier() {
        let sentinels = crate::tui::machine_guard_tests::Sentinels::install();
        blazer_common::machine_guard::forget_attempts();
        let notice = DesktopNotice {
            title: "Blazer".into(),
            body: "Listo: tests en verde.".into(),
            urgent: true,
        };

        deliver_native(&notice);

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
}
