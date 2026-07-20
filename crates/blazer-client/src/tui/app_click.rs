use super::*;

impl App {
    pub(super) fn handle_click(&mut self, x: u16, y: u16) {
        // If modal is open: close only when clicking outside the modal area
        if self.modal.is_some() {
            let inside = self.modal_rendered_area.map_or(false, |area| {
                x >= area.x && x < area.x + area.width && y >= area.y && y < area.y + area.height
            });
            if !inside {
                self.close_modal();
                return;
            }

            for region in &self.clickable_regions.clone() {
                if x >= region.rect.x
                    && x < region.rect.x + region.rect.width
                    && y >= region.rect.y
                    && y < region.rect.y + region.rect.height
                {
                    match region.action.clone() {
                        ClickAction::SelectProviderEntry(idx) => {
                            if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() {
                                modal.selected =
                                    idx.min(modal.filtered_indices.len().saturating_sub(1));
                                self.pending_modal_click =
                                    Some(ClickAction::SelectProviderEntry(idx));
                            }
                        }
                        ClickAction::SelectModelEntry(idx) => {
                            if let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() {
                                modal.selected =
                                    idx.min(modal.filtered_indices.len().saturating_sub(1));
                                self.pending_modal_click = Some(ClickAction::SelectModelEntry(idx));
                            }
                        }
                        ClickAction::SelectSessionEntry(idx) => {
                            if let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() {
                                modal.selected =
                                    idx.min(modal.filtered_indices.len().saturating_sub(1));
                                self.pending_modal_click =
                                    Some(ClickAction::SelectSessionEntry(idx));
                            }
                        }
                        _ => {}
                    }
                    return;
                }
            }
            if let Some(action) = self.modal_click_action(x, y) {
                match action.clone() {
                    ClickAction::SelectProviderEntry(idx) => {
                        if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() {
                            modal.selected =
                                idx.min(modal.filtered_indices.len().saturating_sub(1));
                        }
                    }
                    ClickAction::SelectModelEntry(idx) => {
                        if let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() {
                            modal.selected =
                                idx.min(modal.filtered_indices.len().saturating_sub(1));
                        }
                    }
                    ClickAction::SelectSessionEntry(idx) => {
                        if let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() {
                            modal.selected =
                                idx.min(modal.filtered_indices.len().saturating_sub(1));
                        }
                    }
                    ClickAction::SyncSelectTarget(idx) => {
                        if let Some(AppModal::Sync(modal)) = self.modal.as_mut() {
                            modal.target_index = idx;
                        }
                        // Not deferred: picking a target row is a pure
                        // selection, not an action that needs an async call.
                        return;
                    }
                    ClickAction::SyncToggleSession(visual_idx) => {
                        if let Some(AppModal::Sync(modal)) = self.modal.as_mut() {
                            if let Some((id, _)) = modal.diff.get(visual_idx).cloned() {
                                modal.toggle_session_selected(&id);
                            }
                        }
                        return;
                    }
                    ClickAction::SyncToggleMemory(visual_idx) => {
                        if let Some(AppModal::Sync(modal)) = self.modal.as_mut() {
                            if let Some((name, _)) = modal.memory_diff.get(visual_idx).cloned() {
                                if !modal.selected_memory_names.remove(&name) {
                                    modal.selected_memory_names.insert(name);
                                }
                            }
                        }
                        return;
                    }
                    ClickAction::SyncSetPush
                    | ClickAction::SyncSetPull
                    | ClickAction::SyncConfirm => {
                        // Deferred: Push/Pull can be rejected (surfaced via a
                        // system message) and Confirm needs an async call —
                        // both handled in run_loop.rs's pending_modal_click drain.
                    }
                    _ => {}
                }
                self.pending_modal_click = Some(action);
            }
            return;
        }

        // If mention popup is open, only handle mention item clicks
        if self.mention_popup_selected.is_some() {
            for region in &self.clickable_regions.clone() {
                if let ClickAction::SelectMention(visual_idx) = &region.action {
                    if x >= region.rect.x
                        && x < region.rect.x + region.rect.width
                        && y >= region.rect.y
                        && y < region.rect.y + region.rect.height
                    {
                        self.mention_popup_selected = Some(*visual_idx);
                        self.accept_mention();
                        return;
                    }
                }
            }
            self.mention_popup_selected = None;
            return;
        }

        // If command menu is open, only handle menu item clicks
        if self.command_menu_selected.is_some() {
            for region in &self.clickable_regions.clone() {
                if let ClickAction::SelectCommand(cmd_idx) = &region.action {
                    if x >= region.rect.x
                        && x < region.rect.x + region.rect.width
                        && y >= region.rect.y
                        && y < region.rect.y + region.rect.height
                    {
                        let cmd_name = COMMANDS[*cmd_idx].0;
                        self.execute_or_queue_command(format!("/{}", cmd_name));
                        if let Some(s) = self.active_session_mut() {
                            s.input.clear();
                            s.input_cursor = 0;
                        }
                        self.command_menu_selected = None;
                        return;
                    }
                }
            }
            // Click outside menu - close menu
            self.command_menu_selected = None;
            return;
        }

        if self.mode_menu_selected.is_some() {
            for region in &self.clickable_regions.clone() {
                if let ClickAction::SelectMode(idx) = &region.action {
                    if x >= region.rect.x
                        && x < region.rect.x + region.rect.width
                        && y >= region.rect.y
                        && y < region.rect.y + region.rect.height
                    {
                        self.apply_mode_selection(*idx);
                        return;
                    }
                }
            }
            self.mode_menu_selected = None;
            return;
        }

        // Check scrollbar clicks first
        if let Some(scroll_area) = self.scroll_area {
            let area = scroll_area.area;
            // Scrollbar is on the right edge
            let scrollbar_x = area.x + area.width - 1;

            if x == scrollbar_x && y >= area.y && y < area.y + area.height {
                let relative_y = y - area.y;

                // Top button (▲)
                if relative_y == 0 {
                    if let Some(s) = self.active_session_mut() {
                        s.scroll_offset = s.scroll_offset.saturating_sub(3);
                    }
                    return;
                }
                // Bottom button (▼)
                if relative_y == area.height - 1 {
                    if let Some(s) = self.active_session_mut() {
                        s.scroll_offset = (s.scroll_offset + 3).min(scroll_area.max_scroll);
                    }
                    return;
                }
                // Click on track - jump to position
                let track_height = area.height.saturating_sub(2) as usize; // minus buttons
                if track_height > 0 {
                    let click_pos = (relative_y - 1) as usize; // -1 for top button
                    let new_scroll = (click_pos * scroll_area.max_scroll) / track_height;
                    if let Some(s) = self.active_session_mut() {
                        s.scroll_offset = new_scroll.min(scroll_area.max_scroll);
                    }
                }
                return;
            }
        }

        // Image chip regions are rendered outside the chat area — check them globally first
        for region in &self.clickable_regions.clone() {
            if x >= region.rect.x
                && x < region.rect.x + region.rect.width
                && y >= region.rect.y
                && y < region.rect.y + region.rect.height
            {
                match &region.action {
                    ClickAction::RemoveImage(idx) => {
                        if let Some(s) = self.active_session_mut() {
                            if *idx < s.pending_images.len() {
                                s.pending_images.remove(*idx);
                            }
                        }
                        return;
                    }
                    ClickAction::PreviewImage(idx) => {
                        let path = self
                            .active_session()
                            .and_then(|s| s.pending_images.get(*idx))
                            .map(|img| img.path.clone());
                        if let Some(path) = path {
                            self.modal = Some(AppModal::ImagePreview(path));
                        }
                        return;
                    }
                    ClickAction::FocusSubagentPanel(session_id) => {
                        // Click on a swarm panel header = same effect as
                        // Tab-cycling onto that panel (run_loop.rs SubAgents
                        // arm). Panel headers live outside the chat area, so
                        // this must run before the chat-area gate below.
                        // Text selection is unaffected: handle_click only runs
                        // on click-up WITHOUT a drag (run_loop.rs mouse arm).
                        if self.sessions.contains_key(session_id) {
                            self.sub_agent_focus = Some(session_id.clone());
                            self.active_session_id = Some(session_id.clone());
                            self.reset_global_token_counters_for_session_switch();
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }

        // Check clickable regions (only if click is within chat area)
        let in_chat_area = self.chat_area.map_or(false, |area| {
            x >= area.x && x < area.x + area.width && y >= area.y && y < area.y + area.height
        });

        if !in_chat_area {
            return;
        }

        for region in &self.clickable_regions.clone() {
            if x >= region.rect.x
                && x < region.rect.x + region.rect.width
                && y >= region.rect.y
                && y < region.rect.y + region.rect.height
            {
                match &region.action {
                    ClickAction::ToggleThinking(id) => {
                        if let Some(s) = self.active_session_mut() {
                            if s.collapsed_thinking.contains(id) {
                                s.collapsed_thinking.remove(id);
                            } else {
                                s.collapsed_thinking.insert(id.clone());
                            }
                        }
                    }
                    ClickAction::ToggleTool(id) => {
                        if let Some(s) = self.active_session_mut() {
                            if s.collapsed_tools.contains(id) {
                                s.collapsed_tools.remove(id);
                            } else {
                                s.collapsed_tools.insert(id.clone());
                            }
                        }
                    }
                    ClickAction::ToggleCompaction(id) => {
                        if let Some(s) = self.active_session_mut() {
                            if s.collapsed_compaction.contains(id) {
                                s.collapsed_compaction.remove(id);
                            } else {
                                s.collapsed_compaction.insert(id.clone());
                            }
                        }
                    }
                    ClickAction::OpenToolModal(tool) => {
                        self.open_tool_modal(tool);
                    }
                    ClickAction::SelectApproval(opt) => {
                        self.pending_approval_click = Some(*opt);
                    }
                    ClickAction::SelectUserQuestionOption(idx) => {
                        if let Some(s) = self.active_session_mut() {
                            if let Some(question) = s.pending_user_question.as_mut() {
                                question.selected_option = Some(*idx);
                            }
                        }
                    }
                    ClickAction::RemoveImage(idx) => {
                        if let Some(s) = self.active_session_mut() {
                            if *idx < s.pending_images.len() {
                                s.pending_images.remove(*idx);
                            }
                        }
                    }
                    ClickAction::OpenImagePreview(path) => {
                        self.modal = Some(AppModal::ImagePreview(path.clone()));
                    }
                    ClickAction::SelectCommand(_)
                    | ClickAction::SelectMention(_)
                    | ClickAction::SelectMode(_)
                    | ClickAction::PreviewImage(_)
                    | ClickAction::FocusSubagentPanel(_)
                    | ClickAction::SelectProviderEntry(_)
                    | ClickAction::SelectModelEntry(_)
                    | ClickAction::SelectSessionEntry(_)
                    | ClickAction::SyncSelectTarget(_)
                    | ClickAction::SyncToggleSession(_)
                    | ClickAction::SyncToggleMemory(_)
                    | ClickAction::SyncSetPush
                    | ClickAction::SyncSetPull
                    | ClickAction::SyncConfirm => {
                        // Handled in the global first-pass or their respective popup blocks
                        // (Sync's variants are never pushed into clickable_regions — they're
                        // computed geometrically via modal_click_action instead.)
                    }
                }
                break;
            }
        }
    }

    pub(super) fn handle_modal_hover(&mut self, x: u16, y: u16) -> bool {
        let Some(action) = self.modal_click_action(x, y) else {
            return false;
        };

        match action {
            ClickAction::SelectProviderEntry(idx) => {
                if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() {
                    let next = idx.min(modal.filtered_indices.len().saturating_sub(1));
                    if modal.selected != next {
                        modal.selected = next;
                        return true;
                    }
                }
            }
            ClickAction::SelectModelEntry(idx) => {
                if let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() {
                    let next = idx.min(modal.filtered_indices.len().saturating_sub(1));
                    if modal.selected != next {
                        modal.selected = next;
                        return true;
                    }
                }
            }
            ClickAction::SelectSessionEntry(idx) => {
                if let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() {
                    let next = idx.min(modal.filtered_indices.len().saturating_sub(1));
                    if modal.selected != next {
                        modal.selected = next;
                        return true;
                    }
                }
            }
            _ => {}
        }

        false
    }

    pub(super) fn modal_click_action(&self, x: u16, y: u16) -> Option<ClickAction> {
        let area = self.modal_rendered_area?;
        if x < area.x || x >= area.x + area.width || y < area.y || y >= area.y + area.height {
            return None;
        }

        // Sync modal uses its own margin/layout (horizontal: 2, per-screen
        // row offsets) — handled separately from the picker-style modals
        // below, which all share the `vertical:1, horizontal:1` + `+4` list
        // offset convention.
        if let Some(AppModal::Sync(modal)) = self.modal.as_ref() {
            return self.sync_modal_click_action(area, modal, x, y);
        }

        let inner = area.inner(ratatui::layout::Margin {
            vertical: 1,
            horizontal: 1,
        });
        let list_y = inner.y.saturating_add(4);
        if y < list_y {
            return None;
        }

        match self.modal.as_ref()? {
            AppModal::ModelPicker(modal) => {
                let visual_idx = y.saturating_sub(list_y) as usize;
                (visual_idx < modal.filtered_indices.len())
                    .then_some(ClickAction::SelectModelEntry(visual_idx))
            }
            AppModal::SessionPicker(modal) => {
                let visual_idx = (y.saturating_sub(list_y) / 2) as usize;
                (visual_idx < modal.filtered_indices.len())
                    .then_some(ClickAction::SelectSessionEntry(visual_idx))
            }
            AppModal::ProviderPicker(modal) => {
                if modal.api_key_step.is_some() {
                    return None;
                }
                let row = y.saturating_sub(list_y) as usize;
                modal
                    .visual_index_at_list_row(row)
                    .map(ClickAction::SelectProviderEntry)
            }
            _ => None,
        }
    }

    /// Click hit-testing for the Sync modal, split by `SyncScreen`. Uses the
    /// same row constants the renderer (`render_sync_modal` and friends in
    /// `modals/mod.rs`) is built from, so clicks line up with what's drawn.
    fn sync_modal_click_action(
        &self,
        area: ratatui::layout::Rect,
        modal: &crate::tui::app_sync_modal::SyncModal,
        x: u16,
        y: u16,
    ) -> Option<ClickAction> {
        use crate::tui::app_sync_modal::SyncScreen;
        use crate::tui::modals::{
            SYNC_CONFIRM_BUTTON_ROW, SYNC_SESSIONS_LIST_START_ROW, SYNC_TARGET_ACTION_ROW,
            SYNC_TARGET_ACTION_SPLIT_PERCENT, SYNC_TARGET_LIST_START_ROW,
        };

        let inner = area.inner(ratatui::layout::Margin {
            vertical: 1,
            horizontal: 2,
        });
        if y < inner.y || x < inner.x || x >= inner.x + inner.width {
            return None;
        }
        let row = y - inner.y;

        match modal.screen {
            SyncScreen::Target => {
                if row == SYNC_TARGET_ACTION_ROW {
                    let split_x = inner.x
                        + (inner.width as u32 * SYNC_TARGET_ACTION_SPLIT_PERCENT as u32 / 100)
                            as u16;
                    return Some(if x < split_x {
                        ClickAction::SyncSetPush
                    } else {
                        ClickAction::SyncSetPull
                    });
                }
                if row >= SYNC_TARGET_LIST_START_ROW {
                    let visual_idx = (row - SYNC_TARGET_LIST_START_ROW) as usize;
                    let total = modal.available_slugs.len() + 1; // +1 for "nuevo"
                    if visual_idx < total {
                        let target = if visual_idx == 0 {
                            usize::MAX
                        } else {
                            visual_idx - 1
                        };
                        return Some(ClickAction::SyncSelectTarget(target));
                    }
                }
                None
            }
            SyncScreen::Sessions => {
                let show_sessions = matches!(
                    modal.category,
                    crate::tui::app_sync_modal::SyncCategory::Sessions
                        | crate::tui::app_sync_modal::SyncCategory::Both
                );
                let show_memory = matches!(
                    modal.category,
                    crate::tui::app_sync_modal::SyncCategory::Memory
                        | crate::tui::app_sync_modal::SyncCategory::Both
                );
                let list_height = if show_sessions && show_memory {
                    // Two lists share the available height; each gets half the list area.
                    // The subtitle + spacer take 2 rows, then the list starts.
                    let total_list_area = area.height.saturating_sub(4);
                    total_list_area / 2
                } else {
                    let total_list_area = area.height.saturating_sub(4);
                    total_list_area
                };
                let sessions_start = SYNC_SESSIONS_LIST_START_ROW;
                let memory_start = if show_sessions {
                    sessions_start + list_height
                } else {
                    sessions_start
                };
                if row >= sessions_start && row < sessions_start + list_height && show_sessions {
                    let visual_idx = (row - sessions_start) as usize;
                    (visual_idx < modal.diff.len())
                        .then_some(ClickAction::SyncToggleSession(visual_idx))
                } else if row >= memory_start && row < memory_start + list_height && show_memory {
                    let visual_idx = (row - memory_start) as usize;
                    (visual_idx < modal.memory_diff.len())
                        .then_some(ClickAction::SyncToggleMemory(visual_idx))
                } else {
                    None
                }
            }
            SyncScreen::Confirm => {
                (row == SYNC_CONFIRM_BUTTON_ROW).then_some(ClickAction::SyncConfirm)
            }
            SyncScreen::BindMemo => None,
        }
    }
}

#[cfg(test)]
mod panel_focus_click_tests {
    use super::*;

    fn app_with_child() -> App {
        let mut app = App::default();
        let parent = app.active_session_id.clone().unwrap();
        let mut child = crate::tui::session_state::TuiSessionState::new("child-1".to_string());
        child.is_subagent = true;
        child.parent_session_id = Some(parent);
        app.sessions.insert("child-1".into(), child);
        app
    }

    // PARTE 2: clicking a swarm panel header gives that panel keyboard focus —
    // same effect as Tab-cycling onto it (sub_agent_focus + active_session_id).
    #[test]
    fn clicking_a_panel_header_focuses_that_subagent() {
        let mut app = app_with_child();
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(10, 5, 30, 1),
            action: ClickAction::FocusSubagentPanel("child-1".into()),
        });

        app.handle_click(15, 5);

        assert_eq!(app.sub_agent_focus.as_deref(), Some("child-1"));
        assert_eq!(app.active_session_id.as_deref(), Some("child-1"));
    }

    #[test]
    fn clicking_outside_the_header_keeps_focus_where_it_was() {
        let mut app = app_with_child();
        let original = app.active_session_id.clone();
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(10, 5, 30, 1),
            action: ClickAction::FocusSubagentPanel("child-1".into()),
        });

        app.handle_click(1, 1);

        assert_eq!(app.sub_agent_focus, None);
        assert_eq!(app.active_session_id, original);
    }

    #[test]
    fn clicking_a_header_for_a_gone_session_is_a_no_op() {
        // Races are possible (member closed between render and click) — the
        // click must never resurrect or panic.
        let mut app = app_with_child();
        let original = app.active_session_id.clone();
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(10, 5, 30, 1),
            action: ClickAction::FocusSubagentPanel("ghost".into()),
        });

        app.handle_click(15, 5);

        assert_eq!(app.sub_agent_focus, None);
        assert_eq!(app.active_session_id, original);
    }
}
