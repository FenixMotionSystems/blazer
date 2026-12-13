//! `/tools`: the switches, in one panel.
//!
//! `computer-use`, the browser, the connectors, the thinking block and the
//! commit co-author used to be four loose orders and a setting buried in the
//! environment. They are one row each here, and the subcommands that already
//! existed keep working (`/tools thinking` is `/thinking`).

use super::*;
use std::path::Path;

/// The panel itself: which row is highlighted. What each row says is read live
/// from the app, so a switch can never show a stale state.
#[derive(Clone)]
pub struct ToolsModal {
    pub selected: usize,
}

/// One switch, as the panel shows it.
#[derive(Clone)]
pub struct ToolsSwitch {
    /// The family spelling and the row it toggles.
    pub id: &'static str,
    /// Fluent key of the label.
    pub label_key: &'static str,
    pub on: bool,
}

impl App {
    /// The switches in panel order, with the state they have right now.
    pub(super) fn tools_switches(&self) -> Vec<ToolsSwitch> {
        let extras_on = blazer_common::connectors::ConnectorsConfig::home_path()
            .map(|path| {
                blazer_common::connectors::ConnectorsConfig::load_from(&path).is_enabled("youtube")
            })
            .unwrap_or(false);
        // The two doors are the session in front's, never the program's: the
        // panel reads the panel you are looking at (lote 110).
        let session_tools = self.session_tools_setting();
        vec![
            ToolsSwitch {
                id: "computer-use",
                label_key: "tools-label-computer-use",
                on: session_tools.computer_use,
            },
            ToolsSwitch {
                id: "browser",
                label_key: "tools-label-browser",
                on: session_tools.browser,
            },
            ToolsSwitch {
                id: "script",
                label_key: "tools-label-script",
                on: session_tools.run_script,
            },
            ToolsSwitch {
                id: "extras",
                label_key: "tools-label-extras",
                on: extras_on,
            },
            ToolsSwitch {
                id: "thinking",
                label_key: "tools-label-thinking",
                on: self
                    .active_session()
                    .map(|session| session.show_thinking)
                    .unwrap_or(false),
            },
            ToolsSwitch {
                id: "coauthor",
                label_key: "tools-label-coauthor",
                on: self.active_session().map(|s| s.coauthor).unwrap_or(true),
            },
        ]
    }

    pub(super) fn open_tools_modal(&mut self) {
        self.modal = Some(AppModal::Tools(ToolsModal { selected: 0 }));
        self.modal_scroll = 0;
    }

    pub(super) fn move_tools_selection(&mut self, delta: isize) -> bool {
        let last = self.tools_switches().len().saturating_sub(1);
        let Some(AppModal::Tools(modal)) = self.modal.as_mut() else {
            return false;
        };
        let next = (modal.selected as isize + delta).clamp(0, last as isize);
        modal.selected = next as usize;
        true
    }

    pub(super) fn cancel_tools_modal(&mut self) -> bool {
        if matches!(self.modal, Some(AppModal::Tools(_))) {
            self.modal = None;
            self.modal_rendered_area = None;
            self.modal_scroll = 0;
            return true;
        }
        false
    }

    /// Enter: flip the highlighted switch. Returns what to say, empty when the
    /// panel is not the open modal.
    pub(super) fn toggle_tools_switch(&mut self) -> String {
        let Some(AppModal::Tools(modal)) = self.modal.as_ref() else {
            return String::new();
        };
        let switches = self.tools_switches();
        let Some(switch) = switches.get(modal.selected) else {
            return String::new();
        };
        let sessions_dir = self.session_store_dir();
        self.toggle_tool_switch_in(&sessions_dir, switch.id, !switch.on)
    }

    /// Flip (or set) one switch. `sessions_dir` is a parameter so a test can
    /// point the co-author's stored answer at a temporary directory.
    pub(super) fn toggle_tool_switch_in(
        &mut self,
        sessions_dir: &Path,
        id: &str,
        on: bool,
    ) -> String {
        match id {
            "computer-use" => {
                self.set_session_tools_field(|switches| switches.computer_use = on);
                let key = if on {
                    "cmd-computer-use-enabled"
                } else {
                    "cmd-computer-use-disabled"
                };
                crate::tui::i18n::t_simple(&self.lang, key).to_string()
            }
            "browser" => {
                self.set_session_tools_field(|switches| switches.browser = on);
                let key = if on {
                    "cmd-browser-enabled"
                } else {
                    "cmd-browser-disabled"
                };
                crate::tui::i18n::t_simple(&self.lang, key).to_string()
            }
            "script" => {
                self.set_session_tools_field(|switches| switches.run_script = on);
                let key = if on {
                    "cmd-script-enabled"
                } else {
                    "cmd-script-disabled"
                };
                crate::tui::i18n::t_simple(&self.lang, key).to_string()
            }
            "extras" => {
                let action = if on { "on" } else { "off" };
                self.extras_command(&format!("youtube {action}"))
            }
            "thinking" => {
                let key = if let Some(session) = self.active_session_mut() {
                    session.show_thinking = on;
                    Some(if on {
                        "cmd-thinking-on"
                    } else {
                        "cmd-thinking-off"
                    })
                } else {
                    None
                };
                key.map(|key| crate::tui::i18n::t_simple(&self.lang, key).to_string())
                    .unwrap_or_default()
            }
            "coauthor" => self.set_coauthor_in(sessions_dir, on),
            _ => String::new(),
        }
    }

    /// This session's two doors, as the panel, the builder and the `/tools`
    /// subcommands read them. No session in front means both shut: there is
    /// nobody to open them for.
    pub(super) fn session_tools_setting(&self) -> blazer_core::tools::SessionTools {        self.active_session()
            .map(|session| session.session_tools)
            .unwrap_or(blazer_core::tools::SessionTools::CLOSED)
    }

    /// This conversation's browser window, handed to every agent built for it
    /// so the browser outlives the message (decision of 11-12, question 24.4).
    /// A slot of its own when no session is in front: the agent then owns it
    /// and it dies with the turn, as before.
    pub(super) fn session_browser_slot(&self) -> blazer_core::tools::BrowserSlot {
        self.active_session()
            .map(|session| std::sync::Arc::clone(&session.browser_session))
            .unwrap_or_default()
    }

    /// Flip one of this session's doors. Nothing is saved: the value dies with
    /// the panel (lote 110).
    fn set_session_tools_field(
        &mut self,
        change: impl FnOnce(&mut blazer_core::tools::SessionTools),
    ) {
        if let Some(session) = self.active_session_mut() {
            change(&mut session.session_tools);
        }
    }

    /// The co-author answer this session has on disk, or the default (on).
    pub(super) fn stored_coauthor(sessions_dir: &Path, session_id: &str) -> bool {
        blazer_core::load_session_coauthor_in_dir(sessions_dir, session_id).unwrap_or(true)
    }

    /// Set the commit co-author switch for the session in front, and save it
    /// with it: the transcript is where a session keeps what it was left on.
    pub(super) fn set_coauthor_in(&mut self, sessions_dir: &Path, on: bool) -> String {
        let session_id = self.active_disk_session_id();
        if let Some(session) = self.active_session_mut() {
            session.coauthor = on;
        }
        if let Some(session_id) = session_id {
            if let Ok(mut store) =
                blazer_core::SessionStore::new_in_dir(sessions_dir, &session_id)
            {
                let _ = store.append_coauthor(on);
            }
        }
        let key = if on {
            "coauthor-on"
        } else {
            "coauthor-off"
        };
        crate::tui::i18n::t_simple(&self.lang, key).to_string()
    }

    /// What the agent builder gets: the session's own answer, so one process
    /// running several agents honours each one.
    pub(super) fn coauthor_setting(&self) -> Option<bool> {
        self.active_session().map(|session| session.coauthor)
    }

    /// `/tools browser choose [id]`: the selector the decision of 11-12 (27.1)
    /// asked for. With no id it lists what detection found and which one is
    /// remembered; with an id it saves that choice in the client config, where
    /// the next run finds it. A browser whose driver is missing can still be
    /// chosen — the person may be about to install it — but the answer says
    /// what is missing instead of promising a window.
    pub(super) fn browser_selector_message(&self, wanted: Option<&str>) -> String {
        let rows = blazer_core::tools::browser::detected_browser_rows();
        let chosen = Self::browser_choice();
        if rows.is_empty() {
            return crate::tr!(self, "browser-choose-none").to_string();
        }
        match wanted {
            None => {
                let list = browser_rows_summary(&self.lang, &rows, chosen.as_deref());
                if rows.len() == 1 {
                    let only = crate::tr!(
                        self,
                        "browser-choose-one",
                        name = rows[0].display_name
                    )
                    .to_string();
                    return format!("{only}\n\n{list}");
                }
                crate::tr!(self, "browser-choose-list", list = list).to_string()
            }
            Some(wanted) => {
                let id = blazer_core::tools::browser::normalize_browser_id(wanted);
                let Some(row) = rows.iter().find(|row| row.id == id) else {
                    let list = browser_rows_summary(&self.lang, &rows, chosen.as_deref());
                    return crate::tr!(self, "browser-choose-unknown", id = id, list = list)
                        .to_string();
                };
                match Self::set_browser_choice(Some(row.id)) {
                    Ok(_) if row.usable() => crate::tr!(
                        self,
                        "browser-choose-saved",
                        name = row.display_name,
                        id = row.id
                    )
                    .to_string(),
                    Ok(path) => {
                        let driver = blazer_core::tools::browser::driver_name(row.id);
                        crate::tr!(
                            self,
                            "browser-choose-saved-missing-driver",
                            name = row.display_name,
                            id = row.id,
                            driver = driver,
                            path = path
                        )
                        .to_string()
                    }
                    Err(error) => {
                        crate::tr!(self, "browser-choose-save-failed", error = error).to_string()
                    }
                }
            }
        }
    }
}

/// One line per detected browser, as the selector lists them: the transport
/// each one would use, and whether it is the remembered one or what it is
/// missing. Pure on purpose — a test can hand it rows built by hand and read
/// the text a person would.
fn browser_rows_summary(
    lang: &unic_langid::LanguageIdentifier,
    rows: &[blazer_core::tools::browser::DetectedBrowser],
    chosen: Option<&str>,
) -> String {
    use crate::tui::i18n::t;
    rows.iter()
        .map(|row| {
            let transport = blazer_core::tools::browser::transport_label(row.protocol);
            let key = if Some(row.id) == chosen {
                if row.usable() {
                    "browser-row-chosen"
                } else {
                    "browser-row-chosen-missing-driver"
                }
            } else if !row.usable() {
                "browser-row-missing-driver"
            } else {
                "browser-row-ready"
            };
            let driver = blazer_core::tools::browser::driver_name(row.id);
            t(
                lang,
                key,
                &[
                    ("name", &row.display_name),
                    ("id", &row.id),
                    ("transport", &transport),
                    ("driver", &driver),
                ],
            )
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::MessageRole;

    fn app_with_a_session(id: &str) -> App {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        if let Some(session) = app.active_session_mut() {
            session.id = id.to_string();
            session.session = Some(SessionIndexEntry {
                id: id.to_string(),
                title: Some("una sesión".to_string()),
                preview: None,
                project_dir: None,
                agent_slug: None,
                model: None,
                provider_id: None,
                parent_session_id: None,
                origin: None,
                created_at: String::new(),
                last_updated: String::new(),
            });
        }
        app
    }

    fn last_message(app: &App) -> String {
        app.active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default()
    }

    /// On by default, and the answer travels to the agent builder.
    #[test]
    fn the_coauthor_switch_is_on_by_default() {
        let app = App::default();
        assert_eq!(
            app.coauthor_setting(),
            Some(true),
            "a session that never said signs as Blazer"
        );
    }

    /// Decision of 11-12, question 24.4: the browser window is the
    /// conversation's. Every message of one conversation hands the builder the
    /// same slot — that is what keeps the browser open between messages — and
    /// another conversation gets another one. Closing the conversation drops
    /// the slot, and with it whatever the agent left open.
    #[test]
    fn the_browser_window_is_the_conversations_not_the_messages() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = app_with_a_session("con-navegador");

        let first = app.session_browser_slot();
        let again = app.session_browser_slot();
        assert!(
            std::sync::Arc::ptr_eq(&first, &again),
            "the next message of this conversation finds the same window"
        );

        // `/new` leaves another conversation, with a window of its own.
        app.new_session();
        let other = app.session_browser_slot();
        assert!(
            !std::sync::Arc::ptr_eq(&first, &other),
            "two conversations do not share a browser"
        );

        // Closing the conversation takes the window with it: nothing else
        // holds the slot, so the browser it was driving is dropped here.
        let closed = app.active_session_id.clone().expect("a session in front");
        app.sessions.remove(&closed);
        assert_eq!(
            std::sync::Arc::strong_count(&other),
            1,
            "the closed conversation's window has no other owner"
        );
    }

    /// Switched off, it stays off when the session is reopened: the transcript
    /// is where the session keeps it.
    #[test]
    fn the_coauthor_switch_is_saved_with_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_session("con-coautor");

        let message = app.set_coauthor_in(dir.path(), false);
        assert!(!message.trim().is_empty());
        assert_eq!(app.coauthor_setting(), Some(false));
        assert!(!App::stored_coauthor(dir.path(), "con-coautor"));

        app.set_coauthor_in(dir.path(), true);
        assert!(App::stored_coauthor(dir.path(), "con-coautor"));
        assert_eq!(app.coauthor_setting(), Some(true));
    }

    /// A session that never touched the switch keeps the default, even though
    /// the transcript says nothing about it.
    #[test]
    fn a_session_that_never_said_keeps_the_default() {
        let dir = tempfile::tempdir().unwrap();
        assert!(App::stored_coauthor(dir.path(), "sin-opinion"));
    }

    /// `/tools` opens the panel, and Enter flips the highlighted switch.
    #[test]
    fn the_panel_lists_the_switches_and_flips_them() {
        let home = crate::tui::test_env::HomeGuard::new();
        let mut app = app_with_a_session("panel");
        app.handle_command("/tools");
        assert!(matches!(app.modal, Some(AppModal::Tools(_))));

        let ids: Vec<&str> = app
            .tools_switches()
            .iter()
            .map(|switch| switch.id)
            .collect();
        assert_eq!(
            ids,
            vec![
                "computer-use",
                "browser",
                "script",
                "extras",
                "thinking",
                "coauthor"
            ]
        );

        let before = app.active_session().unwrap().show_thinking;
        app.move_tools_selection(4);
        let message = app.toggle_tools_switch();
        assert!(!message.trim().is_empty());
        assert_eq!(app.active_session().unwrap().show_thinking, !before);

        app.move_tools_selection(2);
        assert!(app.active_session().unwrap().coauthor);
        app.toggle_tools_switch();
        assert!(!app.active_session().unwrap().coauthor, "turned off");
        assert!(!App::stored_coauthor(&App::local_sessions_dir(), "panel"));
        app.toggle_tools_switch();
        assert!(app.active_session().unwrap().coauthor, "and on again");
        assert!(App::stored_coauthor(&App::local_sessions_dir(), "panel"));

        let _ = home;
    }

    /// The subcommands keep working, and `/tools` alone is never a message.
    #[test]
    fn the_family_spellings_reach_the_switches() {
        let home = crate::tui::test_env::HomeGuard::new();
        let mut app = app_with_a_session("familia");
        app.handle_command("/tools thinking");
        assert!(!app.active_session().unwrap().show_thinking);
        app.handle_command("/tools coauthor off");
        assert!(!app.active_session().unwrap().coauthor);
        app.handle_command("/tools");
        assert!(matches!(app.modal, Some(AppModal::Tools(_))));
        let _ = home;
    }

    /// The panel is a screen, so Esc closes it and nothing else changes.
    #[test]
    fn esc_closes_the_panel() {
        let mut app = App::default();
        app.open_tools_modal();
        assert!(app.cancel_tools_modal());
        assert!(app.modal.is_none());
        assert!(!app.cancel_tools_modal(), "nothing to cancel");
    }

    /// Lote 110 — the browser switch belongs to the session in front. Turning
    /// it on in one conversation must not turn it on in the next one.
    #[test]
    fn the_browser_switch_belongs_to_the_session_it_was_flipped_in() {
        let home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_session("una");
        app.toggle_tool_switch_in(dir.path(), "browser", true);
        assert!(
            app.tools_switches()[1].on,
            "the panel reads the session's own value"
        );

        app.new_session();
        assert!(
            !app.tools_switches()[1].on,
            "a new session is born with the browser off, not with its neighbour's answer"
        );
        let _ = home;
    }

    /// `/computer-use` is the same switch, and it is forgotten with the session
    /// it was flipped in.
    #[test]
    fn the_computer_use_switch_is_forgotten_with_the_session() {
        let home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_session("una");
        app.toggle_tool_switch_in(dir.path(), "computer-use", true);
        assert!(app.tools_switches()[0].on);

        app.start_new_session(None);
        assert!(
            !app.tools_switches()[0].on,
            "nothing is saved, so the next session starts with computer use off"
        );
        let _ = home;
    }

    #[test]
    fn a_message_is_not_created_by_the_panel() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let before = app
            .active_session()
            .map(|session| {
                session
                    .messages
                    .iter()
                    .filter(|message| matches!(message.role, MessageRole::User))
                    .count()
            })
            .unwrap_or(0);
        app.handle_command("/tools");
        let after = app
            .active_session()
            .map(|session| {
                session
                    .messages
                    .iter()
                    .filter(|message| matches!(message.role, MessageRole::User))
                    .count()
            })
            .unwrap_or(0);
        assert_eq!(before, after, "the panel never reaches the model");
        assert!(last_message(&app).trim().is_empty() || after == before);
    }

    /// Two rows for the selector tests: a Chromium that can start right away
    /// and a Firefox whose geckodriver is missing.
    fn browser_rows_fixture() -> Vec<blazer_core::tools::browser::DetectedBrowser> {
        vec![
            blazer_core::tools::browser::DetectedBrowser {
                id: "chromium",
                display_name: "Chromium",
                protocol: blazer_core::tools::browser::BrowserProtocol::Cdp,
                executable: Some("/usr/bin/chromium".into()),
                driver: None,
            },
            blazer_core::tools::browser::DetectedBrowser {
                id: "firefox",
                display_name: "Firefox",
                protocol: blazer_core::tools::browser::BrowserProtocol::Bidi,
                executable: Some("/usr/bin/firefox".into()),
                driver: None,
            },
        ]
    }

    /// The selector's list says which one is remembered, which is ready and
    /// what each one would drive with — the three things a person needs to
    /// choose without guessing.
    #[test]
    fn the_selector_list_marks_the_choice_the_readiness_and_the_driver() {
        let rows = browser_rows_fixture();
        let summary = browser_rows_summary(&crate::tui::i18n::lang_es(), &rows, Some("firefox"));
        assert!(summary.contains("Firefox (firefox)"), "{summary}");
        assert!(summary.contains("elegido"), "{summary}");
        assert!(summary.contains("WebDriver BiDi"), "{summary}");
        assert!(summary.contains("falta geckodriver"), "{summary}");
        assert!(summary.contains("Chromium (chromium)"), "{summary}");
        assert!(summary.contains("CDP"), "{summary}");
        assert!(!summary.contains("Chromium (chromium) — CDP · elegido"), "{summary}");

        let summary = browser_rows_summary(&crate::tui::i18n::lang_en(), &rows, None);
        assert!(summary.contains("ready"), "{summary}");
        assert!(summary.contains("missing geckodriver"), "{summary}");
    }

    /// The choice is written where the next run reads it, and a hand-written
    /// spelling of a browser still resolves to the row detection reports.
    #[test]
    fn the_browser_choice_round_trips_through_the_client_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "").expect("the fixture");
        let _guard = crate::tui::config_paths::test_override::override_client_config_path(path);

        assert_eq!(App::browser_choice(), None, "nobody has chosen yet");
        let written = App::set_browser_choice(Some("Google-Chrome")).expect("saved");
        assert!(written.ends_with("blazer-client.toml"), "{written}");
        assert_eq!(
            App::browser_choice().as_deref(),
            Some("chrome"),
            "the alias resolves to the row detection reports"
        );
    }
}
