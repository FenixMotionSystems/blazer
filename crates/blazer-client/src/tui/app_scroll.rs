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
