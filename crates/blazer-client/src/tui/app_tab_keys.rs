//! Tab, Shift+Tab and Ctrl+Tab, in the order the keys are answered.
//!
//! Three keys that used to do two things, and the order is the whole point
//! (07-12). A list or a form with the focus takes Tab as «next» and Shift+Tab
//! as «previous», exactly as before — that is why every picker, every form and
//! every filter box is asked first. What changed is the tail:
//!
//! - **Shift+Tab with nothing else answering rotates the session's mode**:
//!   `ask → edit → auto → yolo → plan → ask…`, the wheel Claude Code, Codex and
//!   the rest of the harnesses use. `yolo` is inside it. It takes the same path
//!   `/mode` takes, so a running turn hears about it and the session keeps the
//!   mode on disk.
//! - **The sub-agent panels moved to Ctrl+Tab**, and `Alt+→` / `Alt+←` do the
//!   same because many terminals never deliver Ctrl+Tab (Windows Terminal uses
//!   it for its own tabs). What it does is what Shift+Tab did: walk the panels,
//!   and open them full screen.
//! - **Tab between panels is unchanged**, and so is `Alt+0…9`.
//!
//! Extracted from the run loop so the order can be tested: a modal, a picker or
//! a filter box has to keep the key before the mode wheel sees it.

use crate::tui::utils::COMMANDS;
use crate::tui::App;

impl App {
    /// Answers Tab, Shift+Tab and Ctrl+Tab. `true` when one of them took the
    /// key, so the run loop moves on to the next event.
    pub(crate) fn handle_tab_key(&mut self, shift_tab: bool, ctrl_tab: bool) -> bool {
        // Ctrl+Tab is the sub-agents' key now, backwards. It is answered first
        // and answers nothing else: many terminals keep it for their own tabs,
        // and one that does deliver it must not reach a picker as «next».
        if ctrl_tab {
            return self.modal.is_none() && self.cycle_sub_agent_panels(true);
        }
        // Tab picks the highlighted @ row, the way it does in every other
        // harness (12-11: it did nothing and the popup stayed open). The popup
        // is a list with the focus, so backwards walks it.
        if self.mention_popup_selected.is_some() {
            if shift_tab {
                let mentions = self.filtered_mentions();
                if !mentions.is_empty() {
                    let cur = self.mention_popup_selected.unwrap_or(0);
                    self.mention_popup_selected = Some(if cur == 0 {
                        mentions.len() - 1
                    } else {
                        cur - 1
                    });
                }
                return true;
            }
            self.accept_mention();
            return true;
        }
        // Cycle agent form fields if AgentNew modal is open.
        if self.provider_custom_cycle_field(shift_tab) {
            return true;
        }
        if self.agent_new_cycle_field(shift_tab) {
            return true;
        }
        if self.sync_cycle_category() {
            return true;
        }
        if self.sync_toggle_list_focus() {
            return true;
        }
        // Tab opens the help detail — Enter was taken by the launcher
        // (2026-10-02).
        if self.open_help_detail() {
            return true;
        }
        // Toggle show/hide API key when in api_key_step
        if self.toggle_api_key_visibility() {
            return true;
        }
        let step = if shift_tab { -1 } else { 1 };
        if self.move_model_picker_selection(step) {
            return true;
        }
        if self.move_effort_picker_selection(step) {
            return true;
        }
        if self.move_provider_picker_selection(step) {
            return true;
        }
        if self.move_session_picker_selection(step) {
            return true;
        }
        if self.move_rewind_picker_selection(step) {
            return true;
        }
        if self.move_tools_selection(step) {
            return true;
        }
        if self.move_mcp_picker_selection(step) {
            return true;
        }
        // The `/` menu is a list too. Tab completes the highlighted order into
        // the box (keeping its arguments editable), and Shift+Tab walks it
        // backwards — before 07-12 it completed the order by accident, because
        // this block never asked which way the key was going.
        if let Some(sel) = self.command_menu_selected {
            let filtered = self.filtered_commands();
            if shift_tab {
                if !filtered.is_empty() {
                    self.command_menu_selected = Some(if sel == 0 {
                        filtered.len() - 1
                    } else {
                        sel - 1
                    });
                }
                return true;
            }
            if let Some(&cmd_idx) = filtered.get(sel) {
                let cmd_name = COMMANDS[cmd_idx].name;
                let spelling = self.command_menu_spelling(cmd_name);
                if let Some(s) = self.active_session_mut() {
                    s.input = format!("{spelling} ");
                    s.input_cursor = s.input.len();
                }
                self.command_menu_selected = None;
            }
            return true;
        }
        // Nothing else wanted it: the composer has the key.
        if shift_tab {
            // A modal that answered nothing keeps the key, and so does a denial
            // being written: the mode changes when the person is typing in the
            // box, never behind a dialog.
            if self.modal.is_some() || self.deny_input.is_some() {
                return false;
            }
            self.cycle_session_mode();
            return true;
        }
        // Tab without a modifier still walks the sub-agent panels.
        self.cycle_sub_agent_panels(false)
    }
}

#[cfg(test)]
mod tab_key_tests {
    use crate::tui::modals::{AppModal, ModelPickerModal};
    use crate::tui::session_state::TuiSessionState;
    use crate::tui::App;

    fn session_mode(app: &App) -> String {
        app.active_session()
            .map(|s| s.mode.clone())
            .unwrap_or_default()
    }

    fn model_picker(selected: usize) -> AppModal {
        AppModal::ModelPicker(ModelPickerModal {
            title: "Modelos".into(),
            subtitle: String::new(),
            all_models: vec!["a".into(), "b".into(), "c".into()],
            model_labels: vec![None; 3],
            model_capabilities: vec![Vec::new(); 3],
            kind: blazer_common::llm::ModelKind::Chat,
            model_kinds: vec![None; 3],
            show_all: false,
            filtered_indices: vec![0, 1, 2],
            filter: String::new(),
            regex_error: None,
            selected,
            scroll: 0,
            target: crate::tui::modals::PickerTarget::Active,
            effort: None,
        })
    }

    /// The rule the encargo keeps: inside a modal, Shift+Tab still moves
    /// backwards, and the mode does not change behind the dialog (07-12).
    #[test]
    fn shift_tab_in_a_picker_moves_the_highlight_and_leaves_the_mode_alone() {
        let mut app = App::default();
        app.sessions
            .insert("s".into(), TuiSessionState::new("s".into()));
        app.active_session_id = Some("s".into());
        app.modal = Some(model_picker(2));
        let before = session_mode(&app);

        assert!(app.handle_tab_key(true, false));

        match app.modal.as_ref() {
            Some(AppModal::ModelPicker(m)) => {
                assert_eq!(m.selected, 1, "Shift+Tab must go back one row");
            }
            _ => panic!("the picker was closed by a key it does not own"),
        }
        assert_eq!(session_mode(&app), before, "a modal keeps the mode");
    }

    /// A picker that does not answer still keeps the key: no mode change behind
    /// any dialog.
    #[test]
    fn a_modal_that_answers_nothing_still_blocks_the_wheel() {
        let mut app = App::default();
        app.sessions
            .insert("s".into(), TuiSessionState::new("s".into()));
        app.active_session_id = Some("s".into());
        app.modal = Some(AppModal::ImagePreview("shot.png".into()));
        let before = session_mode(&app);

        app.handle_tab_key(true, false);

        assert_eq!(session_mode(&app), before, "the mode moved behind a modal");
    }

    /// With nothing in the way, Shift+Tab is the mode's key. A conversation
    /// that has just started is `auto`, so the wheel turns from there.
    #[test]
    fn shift_tab_with_nothing_in_the_way_turns_the_wheel() {
        let mut app = App::default();
        app.sessions
            .insert("s".into(), TuiSessionState::new("s".into()));
        app.active_session_id = Some("s".into());
        assert_eq!(session_mode(&app), "auto");

        assert!(app.handle_tab_key(true, false));

        assert_eq!(session_mode(&app), "yolo", "the step after auto");
    }

    /// Ctrl+Tab walks the sub-agent panels; with none, it does nothing and the
    /// mode stays where it was.
    #[test]
    fn ctrl_tab_walks_the_panels_and_never_turns_the_mode() {
        let mut app = App::default();
        let parent = app
            .active_session_id
            .clone()
            .expect("default active session");
        let mut member = TuiSessionState::new("child-1".into());
        member.is_subagent = true;
        member.parent_session_id = Some(parent);
        app.sessions.insert("child-1".into(), member);
        let before = session_mode(&app);

        assert!(app.handle_tab_key(false, true));
        assert_eq!(
            app.active_session_id.as_deref(),
            Some("child-1"),
            "Ctrl+Tab did not walk to the member"
        );
        assert_eq!(session_mode(&app), before, "Ctrl+Tab is not the mode's key");
    }

    /// Plain Tab keeps its own job: with no `/` or `@` menu it walks the panels
    /// forwards and never touches the mode.
    #[test]
    fn plain_tab_is_not_the_modes_key_either() {
        let mut app = App::default();
        app.sessions
            .insert("s".into(), TuiSessionState::new("s".into()));
        app.active_session_id = Some("s".into());
        let before = session_mode(&app);

        app.handle_tab_key(false, false);

        assert_eq!(session_mode(&app), before);
    }
}
