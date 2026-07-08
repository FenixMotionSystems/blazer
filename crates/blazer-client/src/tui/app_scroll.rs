use super::*;

impl App {
    pub(super) fn scroll_to_bottom(&mut self) {
        if let Some(s) = self.active_session_mut() {
            s.scroll_offset = usize::MAX;
        }
    }

    pub(super) fn line_scroll_step(&self) -> usize {
        self.scroll_area
            .map(|area| (area.visible_height / 4).clamp(3, 12))
            .unwrap_or(4)
    }

    pub(super) fn page_scroll_step(&self) -> usize {
        self.scroll_area
            .map(|area| area.visible_height.saturating_sub(2).clamp(6, 24))
            .unwrap_or(12)
    }

    pub(super) fn modal_scroll_step(&self) -> usize {
        self.chat_area
            .map(|area| (area.height as usize / 3).clamp(4, 16))
            .unwrap_or(8)
    }

    pub(super) fn scroll_up_by(&mut self, lines: usize) {
        if matches!(self.modal, Some(AppModal::ModelPicker(_))) {
            self.move_model_picker_selection(-1);
        } else if matches!(self.modal, Some(AppModal::EffortPicker(_))) {
            self.move_effort_picker_selection(-1);
        } else if matches!(self.modal, Some(AppModal::ProviderPicker(_))) {
            self.move_provider_picker_selection(-1);
        } else if matches!(self.modal, Some(AppModal::SessionPicker(_))) {
            self.move_session_picker_selection(-1);
        } else if matches!(
            self.modal,
            Some(AppModal::McpActionPicker(_)) | Some(AppModal::McpRegistryPicker(_))
        ) {
            self.move_mcp_picker_selection(-1);
        } else if self.modal.is_some() {
            self.modal_scroll = self.modal_scroll.saturating_sub(lines.max(1));
        } else {
            if let Some(s) = self.active_session_mut() {
                s.scroll_offset = s.scroll_offset.saturating_sub(lines.max(1));
            }
        }
    }

    pub(super) fn scroll_down_by(&mut self, lines: usize) {
        if matches!(self.modal, Some(AppModal::ModelPicker(_))) {
            self.move_model_picker_selection(1);
        } else if matches!(self.modal, Some(AppModal::EffortPicker(_))) {
            self.move_effort_picker_selection(1);
        } else if matches!(self.modal, Some(AppModal::ProviderPicker(_))) {
            self.move_provider_picker_selection(1);
        } else if matches!(self.modal, Some(AppModal::SessionPicker(_))) {
            self.move_session_picker_selection(1);
        } else if matches!(
            self.modal,
            Some(AppModal::McpActionPicker(_)) | Some(AppModal::McpRegistryPicker(_))
        ) {
            self.move_mcp_picker_selection(1);
        } else if self.modal.is_some() {
            self.modal_scroll = self.modal_scroll.saturating_add(lines.max(1));
        } else {
            if let Some(s) = self.active_session_mut() {
                s.scroll_offset = s.scroll_offset.saturating_add(lines.max(1));
            }
        }
    }

    /// True when the active session's view sits at (or past) the bottom of the
    /// transcript as of the last rendered frame. `usize::MAX` (explicit pin)
    /// counts as bottom; before the first render there's nothing to preserve,
    /// so that also counts as bottom.
    pub(crate) fn is_scrolled_to_bottom(&self) -> bool {
        let Some(offset) = self.active_session().map(|s| s.scroll_offset) else {
            return true;
        };
        match &self.scroll_area {
            Some(area) => offset >= area.max_scroll,
            None => true,
        }
    }

    /// Pin a session's transcript to the bottom UNLESS it's the session the
    /// user is actively viewing scrolled up to read. Live swarm/tool events
    /// used to force `scroll_offset = MAX` on every update, yanking the view
    /// to the bottom mid-read (ROADMAP 2026-07-05 live finding). Background
    /// sessions still get pinned so switching to them lands on fresh content.
    pub(crate) fn pin_session_to_bottom_unless_reading(&mut self, session_id: &str) {
        let viewing = self.active_session_id.as_deref() == Some(session_id);
        if viewing && !self.is_scrolled_to_bottom() {
            return;
        }
        if let Some(s) = self.sessions.get_mut(session_id) {
            s.scroll_offset = usize::MAX;
        }
    }

    pub(super) fn scroll_up(&mut self) {
        let step = if self.modal.is_some() {
            self.modal_scroll_step()
        } else {
            self.line_scroll_step()
        };
        self.scroll_up_by(step);
    }

    pub(super) fn scroll_down(&mut self) {
        let step = if self.modal.is_some() {
            self.modal_scroll_step()
        } else {
            self.line_scroll_step()
        };
        self.scroll_down_by(step);
    }
}

#[cfg(test)]
mod reading_position_tests {
    use super::super::{session_state, App, ScrollArea};
    use ratatui::layout::Rect;

    fn scrolled_up_app() -> App {
        let mut app = App::default();
        app.scroll_area = Some(ScrollArea {
            area: Rect::new(0, 0, 80, 24),
            total_lines: 500,
            visible_height: 24,
            max_scroll: 476,
        });
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = 100; // reading somewhere in the middle
        }
        app
    }

    #[test]
    fn at_bottom_detection() {
        let mut app = scrolled_up_app();
        assert!(!app.is_scrolled_to_bottom(), "offset 100 of 476 is not bottom");
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = 476;
        }
        assert!(app.is_scrolled_to_bottom(), "offset == max_scroll is bottom");
        app.scroll_area = None;
        assert!(app.is_scrolled_to_bottom(), "no rendered frame counts as bottom");
    }

    // The 2026-07-05 live finding: swarm/tool events forced scroll_offset=MAX
    // on every update, yanking the view to the bottom while the user was
    // reading. The pin must be skipped for the actively-viewed session when
    // it's scrolled up — and still applied to background sessions.
    #[test]
    fn pin_skips_actively_read_session() {
        let mut app = scrolled_up_app();
        let active = app.active_session_id.clone().unwrap();
        app.pin_session_to_bottom_unless_reading(&active);
        assert_eq!(
            app.active_session().unwrap().scroll_offset,
            100,
            "an event must not yank the view while the user reads"
        );
    }

    #[test]
    fn pin_applies_when_viewer_is_at_bottom() {
        let mut app = scrolled_up_app();
        let active = app.active_session_id.clone().unwrap();
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = 476;
        }
        app.pin_session_to_bottom_unless_reading(&active);
        assert_eq!(app.active_session().unwrap().scroll_offset, usize::MAX);
    }

    #[test]
    fn pin_applies_to_background_sessions() {
        let mut app = scrolled_up_app();
        app.sessions.insert(
            "background".into(),
            session_state::TuiSessionState::new("background".into()),
        );
        app.pin_session_to_bottom_unless_reading("background");
        assert_eq!(
            app.sessions.get("background").unwrap().scroll_offset,
            usize::MAX,
            "background sessions still pin so switching lands on fresh content"
        );
    }
}
