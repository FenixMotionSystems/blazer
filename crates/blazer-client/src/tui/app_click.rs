use super::*;

/// How long two clicks on the same model row still count as a double click.
///
/// The terminal hands the TUI clicks, not double clicks, so the window is what
/// tells a person marking two rows apart from one applying the row they already
/// marked (lote 191, decision 7).
pub(super) const MODEL_PICKER_DOUBLE_CLICK: std::time::Duration =
    std::time::Duration::from_millis(400);

impl App {
    pub(super) fn handle_click(&mut self, x: u16, y: u16) {
        // If modal is open: close only when clicking outside the modal area
        if self.modal.is_some() {
            let inside = self.modal_rendered_area.map_or(false, |area| {
                x >= area.x && x < area.x + area.width && y >= area.y && y < area.y + area.height
            });
            if !inside {
                // These two say «Esc guarda»; a click outside is the other way
                // out, and losing the typed endpoint there is how «escribí el
                // modelo y no se guardó» happens.
                //
                // A picker borrowed by `/models` is not a modal of its own: a
                // click outside steps back like Esc, so the rows edited there
                // survive the look.
                if self.return_to_task_models_from_picker() {
                    return;
                }
                // One path out: a click outside means exactly what Esc means
                // here — the rewind's question steps back, a theme preview is
                // restored, a swarm-spawn proposal is rejected (it used to be
                // closed without telling the host, and the tool hung), the
                // generation tiers and `/models` save and close.
                self.close_modal_from_the_key();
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
                            self.click_model_row(idx);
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
                        // One click marks the row and leaves the picker open;
                        // the same row clicked again is the double click that
                        // defers the model to `answer_pending_modal_click`
                        // (lote 191, decision 7).
                        self.click_model_row(idx);
                        return;
                    }
                    ClickAction::SelectSessionEntry(idx) => {
                        if let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() {
                            modal.selected =
                                idx.min(modal.filtered_indices.len().saturating_sub(1));
                        }
                    }
                    ClickAction::PickListRow(idx) => {
                        // Highlight the row now; Enter's own handler answers
                        // it between frames (`answer_pending_modal_click`).
                        self.select_list_row(idx);
                    }
                    ClickAction::OpenHelpEntry(idx) => {
                        // The row under the cursor becomes the selection, then
                        // the click answers exactly like Enter would: it reads
                        // the sheet. Running the order is `Ctrl+E`, never a
                        // pointer landing on a list of orders.
                        if let Some(AppModal::Help(modal)) = self.modal.as_mut() {
                            if idx < modal.filtered_indices.len() {
                                modal.selected = idx;
                            }
                        }
                        self.open_help_detail();
                        return;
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
                        let cmd_name = COMMANDS[*cmd_idx].name;
                        let spelling = self.command_menu_spelling(cmd_name);
                        self.execute_or_queue_command(spelling);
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

        // A click on the composer's words puts the caret in front of the
        // character it landed on (lote 185), the way every other text box on
        // every other surface answers a click. The box is below the transcript,
        // so the checks that follow — the scrollbar, the chat's regions — have
        // nothing to say about it.
        if self.place_input_caret_at(x, y) {
            return;
        }

        // Check scrollbar clicks first, against the panel the pointer is on:
        // a grid frame paints one bar per panel, so the app-global geometry
        // alone would answer for whichever panel happened to be drawn last.
        if let Some((panel, scroll_area)) = self.scroll_panel_at(x, y) {
            let area = scroll_area.area;
            // One column in from the right edge, where `render_chat_area`
            // paints it and `begin_scrollbar_drag` grabs it (kitty owns the
            // outer column).
            let scrollbar_x = area.x + area.width.saturating_sub(2);

            if x == scrollbar_x && y >= area.y && y < area.y + area.height {
                // Scrollbar jumps are instant by design — cancel any in-flight
                // smooth scroll so it can't fight the direct write below.
                self.cancel_smooth_scroll();
                let relative_y = y - area.y;

                // Top button (▲)
                if relative_y == 0 {
                    self.scrollbar_arrow_step_for(&panel, SelectionAutoscroll::Up, 3);
                    return;
                }
                // Bottom button (▼)
                if relative_y == area.height - 1 {
                    self.scrollbar_arrow_step_for(&panel, SelectionAutoscroll::Down, 3);
                    return;
                }
                // Click on track - jump to position
                let track_height = area.height.saturating_sub(2) as usize; // minus buttons
                if track_height > 0 {
                    let click_pos = (relative_y - 1) as usize; // -1 for top button
                    let new_scroll = (click_pos * scroll_area.max_scroll) / track_height;
                    if let Some(s) = self.sessions.get_mut(&panel) {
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
                        self.remove_pending_image(*idx);
                        return;
                    }
                    ClickAction::PreviewImage(idx) => {
                        let attachment = self
                            .active_session()
                            .and_then(|s| s.pending_images.get(*idx))
                            .cloned();
                        if let Some(attachment) = attachment {
                            if attachment.mime_type.starts_with("image/") {
                                self.modal = Some(AppModal::ImagePreview(attachment.path));
                            } else {
                                // Audio and video have no preview to open —
                                // say what was attached instead of pretending
                                // the image preview worked.
                                let size = std::fs::metadata(&attachment.path)
                                    .map(|m| {
                                        let b = m.len();
                                        if b >= 1_048_576 {
                                            format!("{:.1} MB", b as f64 / 1_048_576.0)
                                        } else if b >= 1_024 {
                                            format!("{:.1} KB", b as f64 / 1_024.0)
                                        } else {
                                            format!("{} B", b)
                                        }
                                    })
                                    .unwrap_or_else(|_| {
                                        tr!(self, "image-preview-unknown-size").to_string()
                                    });
                                self.push_system_message(format!(
                                    "{} {} ({})",
                                    crate::tui::render::input::attachment_icon(
                                        &attachment.mime_type
                                    ),
                                    attachment.path,
                                    size
                                ));
                            }
                        }
                        return;
                    }
                    ClickAction::FocusSubagentPanel(session_id) => {
                        // Click anywhere in a swarm panel = same effect as
                        // Tab-cycling onto it. The region is the FULL panel
                        // rect (not just the header) so the entire panel
                        // area is clickable. We do NOT return: if the click
                        // also lands in the primary panel's chat area the
                        // internal clickable loop below will still process
                        // thinking-toggles, diffs, etc. (the `in_chat_area`
                        // gate uses the main chat rect, so for non-primary
                        // panels focus alone is set — the plan accepts
                        // that as "lo simple y correcto").
                        // Text selection is unaffected: handle_click only
                        // runs on click-up WITHOUT a drag.
                        if self.sessions.contains_key(session_id) {
                            self.sub_agent_focus = Some(session_id.clone());
                            self.active_session_id = Some(session_id.clone());
                            self.reset_global_token_counters_for_session_switch();
                            self.snap_session_to_end_if_fresh(session_id);
                        }
                    }
                    ClickAction::StartScrollbarDrag(_offset) => {
                        // Dragging starts on MouseDown in the run loop. A
                        // click is dispatched on MouseUp, which is too late to
                        // begin a drag; keep this action inert as a safety net.
                        return;
                    }
                    ClickAction::BrandBadge => {
                        // P8 — easter egg. Every click kicks off the
                        // "party mode" badge sweep. Five clicks in
                        // <2s also drops the user into `/matrix`.
                        // The party timer is set to NOW so the gradient
                        // rotation is visible immediately; the combo
                        // detector is window-based on a small ring of
                        // recent click timestamps.
                        self.badge_party_started = Some(Instant::now());
                        let now = Instant::now();
                        self.brand_badge_clicks.retain(|t| {
                            now.duration_since(*t) < crate::tui::animation::BRAND_BADGE_COMBO_WINDOW
                        });
                        self.brand_badge_clicks.push(now);
                        if self.brand_badge_clicks.len() >= 5 {
                            self.matrix_started = Some(Instant::now());
                            self.brand_badge_clicks.clear();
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
                    ClickAction::AnswerSkillProposal { id, accept } => {
                        self.answer_skill_proposal_click(id, *accept);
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
                        self.select_user_question_option(*idx);
                    }
                    ClickAction::RemoveImage(idx) => {
                        self.remove_pending_image(*idx);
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
                    | ClickAction::OpenHelpEntry(_)
                    | ClickAction::PickListRow(_)
                    | ClickAction::SyncSelectTarget(_)
                    | ClickAction::SyncToggleSession(_)
                    | ClickAction::SyncToggleMemory(_)
                    | ClickAction::SyncSetPush
                    | ClickAction::SyncSetPull
                    | ClickAction::SyncConfirm
                    | ClickAction::StartScrollbarDrag(_)
                    | ClickAction::BrandBadge => {
                        // Handled in the global first-pass or their respective popup blocks
                        // (Sync's variants are never pushed into clickable_regions — they're
                        // computed geometrically via modal_click_action instead.)
                    }
                }
                break;
            }
        }
    }

    /// The pointer over an approval or question option makes it the selected
    /// one, the way a modal's list does. Called only when the pointer actually
    /// MOVED, so a prompt that appears under a resting pointer does not take the
    /// highlight away from the keyboard.
    pub(super) fn handle_prompt_hover(&mut self, x: u16, y: u16) -> bool {
        let Some(action) = self.prompt_option_at(x, y) else {
            return false;
        };
        match action {
            ClickAction::SelectApproval(index) => {
                if self.approval_selected == index {
                    return false;
                }
                self.approval_selected = index;
                true
            }
            ClickAction::SelectUserQuestionOption(index) => {
                let Some(question) = self
                    .active_session_mut()
                    .and_then(|s| s.pending_user_question.as_mut())
                else {
                    return false;
                };
                if question.selected_option == Some(index) {
                    return false;
                }
                question.selected_option = Some(index);
                true
            }
            _ => false,
        }
    }

    /// The option under the pointer, hit-tested against the regions the last
    /// frame drew — the same test the click uses, so the two cannot disagree.
    fn prompt_option_at(&self, x: u16, y: u16) -> Option<ClickAction> {
        let area = self.chat_area?;
        if x < area.x || x >= area.x + area.width || y < area.y || y >= area.y + area.height {
            return None;
        }
        self.clickable_regions
            .iter()
            .find(|region| {
                matches!(
                    region.action,
                    ClickAction::SelectApproval(_) | ClickAction::SelectUserQuestionOption(_)
                ) && x >= region.rect.x
                    && x < region.rect.x + region.rect.width
                    && y >= region.rect.y
                    && y < region.rect.y + region.rect.height
            })
            .map(|region| region.action.clone())
    }

    /// One click on a model row marks it; the same row clicked again inside
    /// [`MODEL_PICKER_DOUBLE_CLICK`] is the double click that applies it.
    ///
    /// Until lote 191 a single click applied the model and closed the selector,
    /// so the row could be looked at only after it had been committed to, and
    /// its effort was asked for by a second modal. Now the mark is what leaves
    /// the picker open long enough to choose that effort.
    ///
    /// In the effort step the rows are levels and one click is the choice: the
    /// step does not ask twice for what Enter answers once.
    fn click_model_row(&mut self, idx: usize) {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
            return;
        };
        if let Some(step) = modal.effort.as_mut() {
            step.selected = idx.min(step.options.len().saturating_sub(1));
            self.pending_modal_click = Some(ClickAction::SelectModelEntry(idx));
            self.last_model_click = None;
            return;
        }
        let next = idx.min(modal.filtered_indices.len().saturating_sub(1));
        modal.selected = next;
        let is_double_click = matches!(
            self.last_model_click,
            Some((last, at))
                if last == next && at.elapsed() <= MODEL_PICKER_DOUBLE_CLICK
        );
        self.last_model_click = Some((next, std::time::Instant::now()));
        if is_double_click {
            self.pending_modal_click = Some(ClickAction::SelectModelEntry(next));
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
                    // In the effort step the same rows are levels.
                    if let Some(step) = modal.effort.as_mut() {
                        let next = idx.min(step.options.len().saturating_sub(1));
                        if step.selected != next {
                            step.selected = next;
                            return true;
                        }
                        return false;
                    }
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
            ClickAction::PickListRow(idx) => return self.select_list_row(idx),
            ClickAction::OpenHelpEntry(idx) => {
                if let Some(AppModal::Help(modal)) = self.modal.as_mut() {
                    if idx < modal.filtered_indices.len() && modal.selected != idx {
                        modal.selected = idx;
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

        // The help list wears no inner header: picker_block puts the title on
        // the top border, so row 0 sits at `area.y + 1`. The renderer stores
        // the offset it actually drew (HelpModal::scroll) after every frame —
        // a click maps to screen row + that offset, or the rows below the
        // fold would launch whatever happens to sit at the top of the list.
        if let Some(AppModal::Help(modal)) = self.modal.as_ref() {
            if modal.detail_open {
                // The detail is a wall of text, not a list: nothing to hit.
                return None;
            }
            let visual_idx = modal.scroll + y.saturating_sub(area.y + 1) as usize;
            return (visual_idx < modal.filtered_indices.len())
                .then_some(ClickAction::OpenHelpEntry(visual_idx));
        }

        // The pickers that answer like Enter: hit-tested against the list as
        // it was drawn by `list_view::draw`, whatever sits above it (the MCP
        // actions have no filter box, so the `+4` below would miss their rows).
        if matches!(
            self.modal.as_ref(),
            Some(
                AppModal::EffortPicker(_)
                    | AppModal::ThemePicker(_)
                    | AppModal::McpActionPicker(_)
                    | AppModal::McpRegistryPicker(_)
                    // Lote 73: the six that painted rows of their own, and
                    // the audit that found the last two.
                    | AppModal::RewindPicker(_)
                    | AppModal::Tools(_)
                    | AppModal::AgentsList(_)
                    | AppModal::TaskModels(_)
                    | AppModal::RemotePrompt(_)
                    | AppModal::PeerHeld(_)
                    | AppModal::GenerationTiers(_)
            )
        ) {
            return self
                .modal_list
                .and_then(|geometry| geometry.index_at(y))
                .map(ClickAction::PickListRow);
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
            // Hit-tested against the list as it was DRAWN (offset included), so
            // the row under the pointer is the row that answers.
            AppModal::ModelPicker(_) => self
                .modal_list
                .and_then(|geometry| geometry.index_at(y))
                .map(ClickAction::SelectModelEntry),
            AppModal::SessionPicker(_) => self
                .modal_list
                .and_then(|geometry| geometry.index_at(y))
                .map(ClickAction::SelectSessionEntry),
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
            // The answer on the Overwrite screen is a choice between two
            // rows; it is given from the keyboard (21.4).
            SyncScreen::Overwrite => None,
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

    // P2a — clicking ANYWHERE in a panel (not just the header) gives focus.
    // The region registered by render_subagents_grid is the full panel rect.
    #[test]
    fn clicking_anywhere_in_the_panel_body_focuses_that_subagent() {
        let mut app = app_with_child();
        // Simulate the full-panel region: 30 wide × 8 tall, starting at (10, 5)
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(10, 5, 30, 8),
            action: ClickAction::FocusSubagentPanel("child-1".into()),
        });

        // Click near the bottom of the panel (well below the 1-line header)
        app.handle_click(25, 11);

        assert_eq!(app.sub_agent_focus.as_deref(), Some("child-1"));
        assert_eq!(app.active_session_id.as_deref(), Some("child-1"));
    }

    // P2b — entering a fresh session (scroll_offset == 0, has messages) snaps
    // the transcript to the bottom. The user's prior scroll position is
    // preserved (scroll_offset != 0).
    #[test]
    fn snap_to_end_fires_for_fresh_session_with_messages() {
        use blazer_common::{ChatMessage, MessageRole};
        let mut app = app_with_child();
        let child = app.sessions.get_mut("child-1").unwrap();
        child.messages.push(ChatMessage {
            id: "m1".into(),
            role: MessageRole::Assistant,
            content: "hi".into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            kind: None,
        });
        // scroll_offset starts at 0 — fresh session
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(10, 5, 30, 8),
            action: ClickAction::FocusSubagentPanel("child-1".into()),
        });
        app.handle_click(25, 11);
        assert_eq!(
            app.sessions.get("child-1").unwrap().scroll_offset,
            usize::MAX,
            "fresh session should be pinned to the bottom after focus"
        );
    }

    #[test]
    fn snap_to_end_preserves_manual_scroll_position() {
        use blazer_common::{ChatMessage, MessageRole};
        let mut app = app_with_child();
        let child = app.sessions.get_mut("child-1").unwrap();
        child.messages.push(ChatMessage {
            id: "m1".into(),
            role: MessageRole::Assistant,
            content: "hi".into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            kind: None,
        });
        // User has scrolled up — preserve this position
        child.scroll_offset = 7;
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(10, 5, 30, 8),
            action: ClickAction::FocusSubagentPanel("child-1".into()),
        });
        app.handle_click(25, 11);
        assert_eq!(
            app.sessions.get("child-1").unwrap().scroll_offset,
            7,
            "user-scrolled position must be preserved"
        );
    }

    // P8 — clicking the brand badge sets the party-mode timer and
    // records the click; a single click does NOT yet trigger the
    // Matrix rain.
    #[test]
    fn brand_badge_click_starts_party_but_does_not_trigger_matrix() {
        let mut app = App::default();
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(0, 0, 10, 1),
            action: ClickAction::BrandBadge,
        });
        let before = app.matrix_started;
        app.handle_click(2, 0);
        assert!(app.badge_party_started.is_some(), "party mode started");
        assert_eq!(app.brand_badge_clicks.len(), 1);
        assert_eq!(app.matrix_started, before, "no matrix from a single click");
    }

    // /attach accepts audio and video now (dd9e36bc): clicking their chip
    // must not open the image preview — there is nothing to preview. A system
    // message with the path and size says what was attached instead.
    #[test]
    fn clicking_an_audio_chip_shows_file_info_instead_of_the_image_preview() {
        let mut app = App::default();
        let path = std::env::temp_dir().join("blazer-test-audio.mp3");
        std::fs::write(&path, [0u8; 2048]).unwrap();
        app.active_session_mut()
            .expect("default session")
            .pending_images
            .push(blazer_common::llm::ImageAttachment {
                path: path.to_string_lossy().into_owned(),
                mime_type: "audio/mpeg".into(),
            });
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(0, 0, 10, 1),
            action: ClickAction::PreviewImage(0),
        });

        app.handle_click(2, 0);

        assert!(
            app.modal.is_none(),
            "audio must not open the image preview modal"
        );
        let session = app.active_session().unwrap();
        assert_eq!(session.messages.len(), 1, "one system message expected");
        let content = &session.messages[0].content;
        assert!(content.contains('🎵'), "the message carries the audio icon");
        assert!(
            content.contains(path.to_str().unwrap()),
            "the path is shown"
        );
        assert!(content.contains("2.0 KB"), "the size is shown");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn clicking_a_video_chip_shows_file_info_instead_of_the_image_preview() {
        let mut app = App::default();
        app.active_session_mut()
            .expect("default session")
            .pending_images
            .push(blazer_common::llm::ImageAttachment {
                path: "/tmp/clip.mp4".into(),
                mime_type: "video/mp4".into(),
            });
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(0, 0, 10, 1),
            action: ClickAction::PreviewImage(0),
        });

        app.handle_click(2, 0);

        assert!(
            app.modal.is_none(),
            "video must not open the image preview modal"
        );
        let content = &app.active_session().unwrap().messages[0].content;
        assert!(content.contains('🎬'), "the message carries the video icon");
        assert!(content.contains("/tmp/clip.mp4"));
    }

    #[test]
    fn clicking_an_image_chip_still_opens_the_image_preview() {
        let mut app = App::default();
        app.active_session_mut()
            .expect("default session")
            .pending_images
            .push(blazer_common::llm::ImageAttachment {
                path: "/tmp/pic.png".into(),
                mime_type: "image/png".into(),
            });
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(0, 0, 10, 1),
            action: ClickAction::PreviewImage(0),
        });

        app.handle_click(2, 0);

        assert!(
            matches!(app.modal, Some(AppModal::ImagePreview(_))),
            "images keep opening the preview modal"
        );
    }

    // P8 — 5 clicks within the 2s window trigger the Matrix rain.
    // We can't actually wait 2s in a test, so we just check that the
    // 5th click (after 4 previous ones recorded within the window)
    // sets matrix_started.
    #[test]
    fn five_clicks_in_window_trigger_matrix() {
        let mut app = App::default();
        app.clickable_regions.push(ClickableRegion {
            rect: ratatui::layout::Rect::new(0, 0, 10, 1),
            action: ClickAction::BrandBadge,
        });
        // Record 4 prior clicks at recent timestamps (within the 2s window).
        let now = std::time::Instant::now();
        for _ in 0..4 {
            app.brand_badge_clicks.push(now);
        }
        // The handler will retain only those within the window, which
        // is all of them since they're at "now".
        app.handle_click(2, 0);
        assert!(
            app.matrix_started.is_some(),
            "5th click inside the window must trigger /matrix"
        );
        assert!(
            app.brand_badge_clicks.is_empty(),
            "the click ring is cleared after a successful combo"
        );
    }
}

#[cfg(test)]
mod list_pointer_tests {
    use super::*;
    use crate::tui::theme::Theme;
    use ratatui::{backend::TestBackend, Terminal};

    fn app_with_models(count: usize, selected: usize) -> App {
        let mut app = App::default();
        let models: Vec<String> = (0..count).map(|i| format!("vendor/model-{i:02}")).collect();
        app.modal = Some(AppModal::ModelPicker(ModelPickerModal {
            title: "Models".into(),
            subtitle: "pick one".into(),
            model_labels: vec![None; models.len()],
            model_capabilities: vec![Vec::new(); models.len()],
            kind: blazer_common::llm::ModelKind::Chat,
            model_kinds: vec![None; models.len()],
            show_all: false,
            filtered_indices: (0..models.len()).collect(),
            all_models: models,
            filter: String::new(),
            regex_error: None,
            selected,
            scroll: 0,
            target: crate::tui::modals::PickerTarget::Active,
            effort: None,
        }));
        app
    }

    fn draw(app: &mut App) -> Vec<String> {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|f| crate::tui::modals::render_model_picker_modal(f, app, &theme))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    fn selected(app: &App) -> usize {
        match app.modal.as_ref() {
            Some(AppModal::ModelPicker(m)) => m.selected,
            _ => panic!("no model picker"),
        }
    }

    #[test]
    fn the_row_under_the_pointer_is_the_row_that_answers_even_deep_in_a_long_list() {
        let mut app = app_with_models(60, 45);
        let rows = draw(&mut app);
        let geometry = app.modal_list.expect("the list reports where it was drawn");
        assert!(
            geometry.offset > 0,
            "row 45 is below the first window, so the list is scrolled"
        );
        // Point at the third drawn row.
        let y = geometry.top + 2;
        let x = app.modal_rendered_area.unwrap().x + 5;
        let wanted = geometry.offset + 2;
        assert!(
            rows[y as usize].contains(&format!("model-{wanted:02}")),
            "row {y}: {}",
            rows[y as usize]
        );
        assert!(
            app.handle_modal_hover(x, y),
            "the highlight follows the pointer"
        );
        assert_eq!(
            selected(&app),
            wanted,
            "and lands on the model drawn under it, not on row {}",
            2
        );
        app.handle_click(x, y);
        assert_eq!(
            selected(&app),
            wanted,
            "the click marks the row drawn under it"
        );
        app.handle_click(x, y);
        assert!(
            matches!(app.pending_modal_click, Some(ClickAction::SelectModelEntry(i)) if i == wanted)
        );
    }

    #[test]
    fn the_wheel_scrolls_the_list_and_leaves_the_highlight_on_its_row() {
        let mut app = app_with_models(60, 3);
        draw(&mut app);
        let before = app.modal_list.unwrap().offset;
        assert!(app.wheel_modal_list(3));
        assert!(app.wheel_modal_list(3));
        draw(&mut app);
        let after = app.modal_list.unwrap().offset;
        assert_eq!(after, before + 6, "the window moved");
        assert_eq!(selected(&app), 3, "the highlight did not");
        // And the arrows bring the list back to the highlight.
        if let Some(AppModal::ModelPicker(m)) = app.modal.as_mut() {
            m.selected = 4;
        }
        draw(&mut app);
        let geometry = app.modal_list.unwrap();
        assert!(
            geometry.offset <= 4 && 4 < geometry.offset + geometry.visible,
            "{geometry:?}"
        );
    }

    #[test]
    fn a_row_below_the_last_item_of_a_short_list_does_nothing() {
        let mut app = app_with_models(3, 0);
        draw(&mut app);
        let geometry = app.modal_list.unwrap();
        let x = app.modal_rendered_area.unwrap().x + 5;
        assert!(!app.handle_modal_hover(x, geometry.top + 10));
        assert_eq!(selected(&app), 0);
    }

    /// One click marks (decision of 10-12, item 7): the picker stays open and
    /// nothing is applied, so the row can be looked at — and its effort chosen —
    /// before committing to it.
    #[test]
    fn one_click_marks_the_model_and_leaves_the_picker_open() {
        let mut app = app_with_models(5, 0);
        draw(&mut app);
        let geometry = app.modal_list.expect("the list was drawn");
        let x = app.modal_rendered_area.unwrap().x + 5;
        let y = geometry.top + 2;

        app.handle_click(x, y);

        assert_eq!(selected(&app), 2, "the row under the pointer is marked");
        assert!(
            app.pending_modal_click.is_none(),
            "a click marks; it does not apply"
        );
        assert!(
            matches!(app.modal, Some(AppModal::ModelPicker(_))),
            "and the picker stays open"
        );
    }

    /// The second click on the same row is the double click that applies it.
    #[test]
    fn a_second_click_on_the_same_row_applies_it() {
        let mut app = app_with_models(5, 0);
        draw(&mut app);
        let geometry = app.modal_list.expect("the list was drawn");
        let x = app.modal_rendered_area.unwrap().x + 5;
        let y = geometry.top + 2;

        app.handle_click(x, y);
        app.handle_click(x, y);

        assert!(
            matches!(
                app.pending_modal_click,
                Some(ClickAction::SelectModelEntry(2))
            ),
            "the double click is the apply"
        );
    }

    /// A click on another row in between is not a double click on either.
    #[test]
    fn clicks_on_two_different_rows_only_mark() {
        let mut app = app_with_models(5, 0);
        draw(&mut app);
        let geometry = app.modal_list.expect("the list was drawn");
        let x = app.modal_rendered_area.unwrap().x + 5;

        app.handle_click(x, geometry.top + 1);
        app.handle_click(x, geometry.top + 3);

        assert_eq!(selected(&app), 3);
        assert!(
            app.pending_modal_click.is_none(),
            "two different rows are two marks, never an apply"
        );
    }

    /// The picker's second page draws the model's ladder in the same box the
    /// models were in, with the same geometry, so a click lands on a level and
    /// not on whatever model sat in that row (lote 191, decision 7).
    #[test]
    fn the_effort_step_draws_the_ladder_in_the_same_box() {
        let mut app = app_with_models(3, 1);
        let had_picker = if let Some(AppModal::ModelPicker(modal)) = app.modal.as_mut() {
            modal.effort = Some(ModelPickerEffortStep {
                provider_id: "local".into(),
                model: "vendor/model-01".into(),
                subtitle: "proveedor: Local  ·  modelo: vendor/model-01".into(),
                options: vec![
                    EffortPickerOption {
                        label: "Default".into(),
                        value: None,
                        detail: "el del proveedor".into(),
                    },
                    EffortPickerOption {
                        label: "Bajo".into(),
                        value: Some("low".into()),
                        detail: "poco".into(),
                    },
                    EffortPickerOption {
                        label: "Máximo".into(),
                        value: Some("max".into()),
                        detail: "todo".into(),
                    },
                ],
                selected: 2,
            });
            true
        } else {
            false
        };
        assert!(had_picker, "the picker was open");

        let rows = draw(&mut app);
        let geometry = app.modal_list.expect("the ladder reports where it was drawn");
        assert_eq!(geometry.len, 3, "three rungs, not three models");
        assert!(rows[geometry.top as usize].contains("Default"));
        assert!(rows[geometry.top as usize + 2].contains("Máximo"));
        assert!(
            rows.iter().any(|row| row.contains("vendor/model-01")),
            "the box names the model the level applies to: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("model-00")
                || row.contains("model-02")),
            "the models stay behind the step: {rows:?}"
        );

        // One click on a rung is the choice; it closes through the same drain
        // Enter uses, so nothing here applies a model by accident.
        let x = app.modal_rendered_area.unwrap().x + 5;
        app.handle_click(x, geometry.top + 1);
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
            panic!("the step is still the picker");
        };
        assert_eq!(modal.effort.as_ref().unwrap().selected, 1);
        assert!(matches!(
            app.pending_modal_click,
            Some(ClickAction::SelectModelEntry(1))
        ));
    }
}
