use super::*;

const SELECTION_AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(60);
const SCROLLBAR_REPEAT_DELAY: Duration = Duration::from_millis(320);
const SCROLLBAR_REPEAT_INTERVAL: Duration = Duration::from_millis(75);
const SCROLLBAR_ARROW_LINES: usize = 3;

impl App {
    /// Begin (or change) edge-scroll while extending a mouse selection. One
    /// line is applied immediately for feedback; further movement is driven by
    /// `tick_selection_autoscroll`, not by the terminal's Drag event rate.
    pub(crate) fn begin_selection_autoscroll(&mut self, direction: SelectionAutoscroll) {
        self.begin_selection_autoscroll_at(direction, Instant::now());
    }

    fn begin_selection_autoscroll_at(&mut self, direction: SelectionAutoscroll, now: Instant) {
        if self.selection_autoscroll == Some(direction) {
            return;
        }
        self.selection_autoscroll = Some(direction);
        self.selection_autoscroll_last = Some(now);
        self.selection_autoscroll_step(direction, 1);
    }

    pub(crate) fn stop_selection_autoscroll(&mut self) {
        self.selection_autoscroll = None;
        self.selection_autoscroll_last = None;
    }

    /// Advance edge-scroll on a wall-clock cadence. Returns whether the view
    /// changed and therefore needs a frame. Catch-up is capped so a suspended
    /// terminal resumes smoothly instead of jumping through the transcript.
    pub(crate) fn tick_selection_autoscroll(&mut self) -> bool {
        self.tick_selection_autoscroll_at(Instant::now())
    }

    fn tick_selection_autoscroll_at(&mut self, now: Instant) -> bool {
        let Some(direction) = self.selection_autoscroll else {
            return false;
        };
        let Some(last) = self.selection_autoscroll_last else {
            self.selection_autoscroll_last = Some(now);
            return false;
        };
        let elapsed = now.saturating_duration_since(last);
        let steps =
            (elapsed.as_millis() / SELECTION_AUTOSCROLL_INTERVAL.as_millis()).min(3) as usize;
        if steps == 0 {
            return false;
        }
        self.selection_autoscroll_last =
            Some(last + SELECTION_AUTOSCROLL_INTERVAL * u32::try_from(steps).unwrap_or(3));
        self.selection_autoscroll_step(direction, steps)
    }

    fn selection_autoscroll_step(&mut self, direction: SelectionAutoscroll, lines: usize) -> bool {
        let Some(area) = self.selectable_chat_area else {
            self.stop_selection_autoscroll();
            return false;
        };
        let max_scroll = self
            .active_session()
            .map_or(0, |session| session.last_max_scroll)
            .max(self.scroll_area.map_or(0, |scroll| scroll.max_scroll));
        let current = self.resolved_scroll_offset().min(max_scroll);
        let next = match direction {
            SelectionAutoscroll::Up => current.saturating_sub(lines.max(1)),
            SelectionAutoscroll::Down => current.saturating_add(lines.max(1)).min(max_scroll),
        };
        if next == current {
            return false;
        }

        self.cancel_smooth_scroll();
        if let Some(session) = self.active_session_mut() {
            session.scroll_offset = next;
        }

        // Keep extending the content-space endpoint even though no new mouse
        // event arrives while the pointer is held still at the edge.
        let (mouse_col, _) = self.hover_pos.unwrap_or((area.x, area.y));
        let col = mouse_col
            .clamp(area.x, area.x + area.width.saturating_sub(1))
            .saturating_sub(area.x);
        let viewport_row = match direction {
            SelectionAutoscroll::Up => 0,
            SelectionAutoscroll::Down => area.height.saturating_sub(1) as usize,
        };
        self.selection_focus = Some(SelectionPoint {
            session_id: self.active_session_id.clone().unwrap_or_default(),
            content_line: next.saturating_add(viewport_row),
            col,
        });
        self.mouse_dragged = true;
        true
    }

    /// Handle mouse-down on ▲/▼. The first movement is immediate; holding the
    /// button is continued by `tick_scrollbar_arrow_repeat` after a familiar
    /// GUI-style initial delay.
    pub(crate) fn begin_scrollbar_arrow_repeat(&mut self, col: u16, row: u16) -> bool {
        self.begin_scrollbar_arrow_repeat_at(col, row, Instant::now())
    }

    fn begin_scrollbar_arrow_repeat_at(&mut self, col: u16, row: u16, now: Instant) -> bool {
        let Some((key, area)) = self.scroll_panel_at(col, row) else {
            return false;
        };
        // One column in from the edge, matching `render_chat_area`: terminals
        // with an interactive scrollbar of their own (kitty) own the outer one.
        let scrollbar_x = area.area.x + area.area.width.saturating_sub(2);
        if col != scrollbar_x {
            return false;
        }
        let direction = if row == area.area.y {
            SelectionAutoscroll::Up
        } else if row == area.area.y + area.area.height.saturating_sub(1) {
            SelectionAutoscroll::Down
        } else {
            return false;
        };

        if self.scrollbar_arrow_repeat == Some(direction)
            && self.scrollbar_arrow_session.as_deref() == Some(key.as_str())
        {
            return true;
        }
        self.cancel_smooth_scroll();
        self.stop_selection_autoscroll();
        self.scrollbar_arrow_repeat = Some(direction);
        self.scrollbar_arrow_repeat_next = Some(now + SCROLLBAR_REPEAT_DELAY);
        self.scrollbar_arrow_session = Some(key.clone());
        self.scrollbar_arrow_step_for(&key, direction, SCROLLBAR_ARROW_LINES);
        true
    }

    pub(crate) fn stop_scrollbar_arrow_repeat(&mut self) -> bool {
        let was_active = self.scrollbar_arrow_repeat.take().is_some();
        self.scrollbar_arrow_repeat_next = None;
        self.scrollbar_arrow_session = None;
        was_active
    }

    pub(crate) fn tick_scrollbar_arrow_repeat(&mut self) -> bool {
        self.tick_scrollbar_arrow_repeat_at(Instant::now())
    }

    fn tick_scrollbar_arrow_repeat_at(&mut self, now: Instant) -> bool {
        let Some(direction) = self.scrollbar_arrow_repeat else {
            return false;
        };
        let Some(next) = self.scrollbar_arrow_repeat_next else {
            self.scrollbar_arrow_repeat_next = Some(now + SCROLLBAR_REPEAT_DELAY);
            return false;
        };
        if now < next {
            return false;
        }
        let repeats = (1 + now
            .saturating_duration_since(next)
            .as_millis()
            .checked_div(SCROLLBAR_REPEAT_INTERVAL.as_millis())
            .unwrap_or(0))
        .min(3) as usize;
        self.scrollbar_arrow_repeat_next =
            Some(next + SCROLLBAR_REPEAT_INTERVAL * u32::try_from(repeats).unwrap_or(3));
        let Some(key) = self
            .scrollbar_arrow_session
            .clone()
            .or_else(|| self.active_session_id.clone())
        else {
            return false;
        };
        self.scrollbar_arrow_step_for(&key, direction, SCROLLBAR_ARROW_LINES.saturating_mul(repeats))
    }

    /// One ▲/▼ step on `key`'s own transcript: its max, its offset.
    pub(crate) fn scrollbar_arrow_step_for(
        &mut self,
        key: &str,
        direction: SelectionAutoscroll,
        lines: usize,
    ) -> bool {
        let area = self.scroll_area_in(key);
        let max_scroll = self
            .sessions
            .get(key)
            .map_or(0, |session| session.last_max_scroll)
            .max(area.map_or(0, |scroll| scroll.max_scroll));
        let current = match area {
            Some(scroll) => self.resolved_scroll_offset_in(key, scroll),
            None => self.sessions.get(key).map_or(0, |s| s.scroll_offset),
        }
        .min(max_scroll);
        let next = match direction {
            SelectionAutoscroll::Up => current.saturating_sub(lines.max(1)),
            SelectionAutoscroll::Down => current.saturating_add(lines.max(1)).min(max_scroll),
        };
        if next == current {
            return false;
        }
        self.cancel_smooth_scroll();
        if let Some(session) = self.sessions.get_mut(key) {
            session.scroll_offset = next;
        }
        true
    }

    /// Resolved scroll offset of the active session: the `usize::MAX`
    /// pinned-at-bottom sentinel maps to the last frame's `max_scroll`.
    /// The render resolves the pin LOCALLY (`final_scroll`, chat.rs) and
    /// never writes it back, so any raw reader of `s.scroll_offset`
    /// inherits the sentinel (P12a: selection endpoints saturated to
    /// `usize::MAX` and the selection silently collapsed to nothing).
    pub(crate) fn resolved_scroll_offset(&self) -> usize {
        let raw = self.active_session().map_or(0, |s| s.scroll_offset);
        if raw == usize::MAX {
            self.scroll_area.map_or(0, |a| a.max_scroll)
        } else {
            raw
        }
    }

    /// Ctrl+L: ask the run loop to rewrite every cell on the next draw.
    pub(super) fn request_full_repaint(&mut self) {
        self.full_repaint_requested = true;
    }

    /// Consume a pending full-repaint request. `true` at most once per Ctrl+L.
    pub(crate) fn take_full_repaint_request(&mut self) -> bool {
        std::mem::take(&mut self.full_repaint_requested)
    }

    pub(super) fn scroll_to_bottom(&mut self) {
        self.cancel_smooth_scroll();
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
            self.cancel_smooth_scroll();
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
            self.cancel_smooth_scroll();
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
        let Some(session) = self.active_session() else {
            return true;
        };
        // The session's OWN last max, never `self.scroll_area`: that field
        // holds whatever chat rendered last, and the swarm grid leaves it
        // pointing at a sub-agent panel. `pin_session_to_bottom_unless_reading`
        // only consults this for the session being viewed — which is the
        // coordinator, even while the grid is on screen — so the coordinator
        // was the ONE session compared against a stranger's line count. It
        // read "the user has scrolled up", refused to pin, and froze for good
        // while every sub-agent kept following (reported live 2026-09-12:
        // "no va pero solo en el padre, los otros sí").
        if session.last_max_scroll == 0 {
            return true; // nothing rendered yet, or nothing to scroll
        }
        session.scroll_offset >= session.last_max_scroll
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
        if self.active_session_id.as_deref() == Some(session_id) {
            self.cancel_smooth_scroll();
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

    /// Wheel/PgUp/PgDn smooth-scroll entry points (batch 3: eased, time-based).
    /// Modals keep their instant scrolling — the easing only applies to the
    /// chat transcript.
    #[allow(dead_code)] // P7d routed mouse through wheel_scroll_under_cursor
    pub(crate) fn smooth_scroll_up(&mut self) {
        if self.modal.is_some() {
            self.scroll_up();
        } else {
            let step = self.line_scroll_step() as isize;
            self.smooth_scroll_lines(-step);
        }
    }

    #[allow(dead_code)] // P7d routed mouse through wheel_scroll_under_cursor
    pub(crate) fn smooth_scroll_down(&mut self) {
        if self.modal.is_some() {
            self.scroll_down();
        } else {
            let step = self.line_scroll_step() as isize;
            self.smooth_scroll_lines(step);
        }
    }

    pub(crate) fn smooth_page_up(&mut self) {
        let step = self.page_scroll_step() as isize;
        self.smooth_scroll_lines(-step);
    }

    pub(crate) fn smooth_page_down(&mut self) {
        let step = self.page_scroll_step() as isize;
        self.smooth_scroll_lines(step);
    }

    /// P7d — wheel-under-cursor dispatch. The wheel event is delivered
    /// with a position; decide which session to scroll based on
    /// whether that position lies inside:
    ///   (a) the main chat area — scroll the active session (default);
    ///   (b) a swarm panel — scroll that sub-agent's session, even if
    ///       it isn't the active one (P7d's "scroll real" request);
    ///   (c) a picker modal with a list — let its own logic handle
    ///       the selection move (the run loop already routes help and
    ///       the rest have their own mouse handlers, so this is mostly
    ///       a no-op fallback);
    ///   (d) anywhere else — drop the event.
    /// `delta` is the line count (+down, -up) and is a small fixed
    /// step (typically ±3) for wheel ticks.
    /// The wheel over a list modal scrolls its window and nothing else: the
    /// highlight stays on its row (the arrows and the pointer move that). `false`
    /// for a modal that is not a list, which the caller then scrolls as text.
    pub(crate) fn wheel_modal_list(&mut self, delta: isize) -> bool {
        use crate::tui::list_view::{wheel, wheel_list};
        use crate::tui::modals::AppModal;
        // A notch is three one-line rows or two two-line items: about the same
        // distance on screen either way.
        let two_line = delta.signum() * 2;
        // The list as it was last drawn: a list that fits whole has no window
        // to scroll, and there the notch steps the highlight (`wheel_list`).
        let drawn = self.modal_list;
        // `/tools` builds its rows live (and from disk), so its length is
        // asked for before the modal is borrowed — and only for that panel.
        let switches = if matches!(self.modal, Some(AppModal::Tools(_))) {
            self.tools_switches().len()
        } else {
            0
        };
        match self.modal.as_mut() {
            Some(AppModal::ModelPicker(m)) => {
                let len = m.filtered_indices.len();
                wheel_list(&mut m.scroll, &mut m.selected, drawn, len, delta)
            }
            Some(AppModal::SessionPicker(m)) => {
                let len = m.filtered_indices.len();
                wheel_list(&mut m.scroll, &mut m.selected, drawn, len, two_line)
            }
            Some(AppModal::Help(m)) if !m.detail_open => {
                let len = m.filtered_indices.len();
                wheel_list(&mut m.scroll, &mut m.selected, drawn, len, delta)
            }
            Some(AppModal::ProviderPicker(m)) if m.api_key_step.is_none() => {
                wheel(&mut m.scroll, two_line)
            }
            // `/effort` and the orders that borrow it, and `/theme`: their
            // window is the app-wide `modal_scroll` (see their renderers).
            Some(AppModal::EffortPicker(m)) => {
                let len = m.filtered_indices.len();
                wheel_list(&mut self.modal_scroll, &mut m.selected, drawn, len, delta)
            }
            Some(AppModal::ThemePicker(m)) => {
                let len = m.filtered_indices.len();
                wheel_list(&mut self.modal_scroll, &mut m.selected, drawn, len, delta);
                // A highlight the wheel moved previews its theme, as the arrows do.
                self.preview_theme_picker_selection();
            }
            Some(AppModal::McpActionPicker(m)) => {
                let len = m.filtered_indices.len();
                wheel_list(&mut m.scroll, &mut m.selected, drawn, len, two_line)
            }
            Some(AppModal::McpRegistryPicker(m)) => {
                let len = m.filtered_indices.len();
                wheel_list(&mut m.scroll, &mut m.selected, drawn, len, delta.signum())
            }
            // `/rewind`: whichever of its two lists is drawn owns the wheel.
            Some(AppModal::RewindPicker(m)) => {
                let (selected, len) = match m.confirming {
                    Some(_) => (&mut m.scope, crate::tui::app_rewind_picker::RewindScope::ALL.len()),
                    None => (&mut m.selected, m.entries.len()),
                };
                wheel_list(&mut self.modal_scroll, selected, drawn, len, delta)
            }
            // `/tools`: the switches, read live.
            Some(AppModal::Tools(m)) => {
                wheel_list(&mut self.modal_scroll, &mut m.selected, drawn, switches, delta)
            }
            // `/agents`: the highlight is a profile, and the filter decides
            // which profile each row is. The wheel walks the rows.
            Some(AppModal::AgentsList(m)) => {
                let visible = m.visible();
                let len = visible.len();
                let mut row = visible.iter().position(|index| *index == m.selected).unwrap_or(0);
                wheel_list(&mut self.modal_scroll, &mut row, drawn, len, delta);
                if let Some(profile) = visible.get(row) {
                    m.selected = *profile;
                }
            }
            // `/models`: seven rows of three lines, never scrolled.
            Some(AppModal::TaskModels(m)) => {
                wheel_list(&mut self.modal_scroll, &mut m.selected, drawn, m.rows.len(), delta)
            }
            // The rest of the audit (lote 73): the remote control's question
            // and the generation tiers. Both fit their box, so the notch steps
            // the highlight instead of moving a window they never read.
            Some(AppModal::RemotePrompt(m)) => {
                let len = m.choices.len();
                wheel_list(&mut self.modal_scroll, &mut m.selected, drawn, len, delta)
            }
            // The held message: two rows that fit, so the notch steps the
            // answer instead of moving a window nobody reads.
            Some(AppModal::PeerHeld(m)) => {
                let len = crate::tui::app_peers::PeerHeldChoice::ALL.len();
                wheel_list(&mut self.modal_scroll, &mut m.selected, drawn, len, delta)
            }
            Some(AppModal::GenerationTiers(m)) => {
                let len = m.rows();
                wheel_list(&mut self.modal_scroll, &mut m.selected, drawn, len, delta)
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn wheel_scroll_under_cursor(&mut self, col: u16, row: u16, delta: isize) {
        if self.modal.is_some() {
            // Whatever the modal is, the wheel scrolls IT — the same route the
            // arrows take, which already knows how each one moves: pickers
            // shift their selection, everything else its `modal_scroll`.
            //
            // This used to smooth-scroll the chat instead, on the assumption
            // that pickers handle their own mouse. They do; a tool-result modal
            // does not, so the wheel over a 306-line file moved the transcript
            // hidden BEHIND it, while the modal's own footer promised
            // "Scroll: ↑↓ o rueda".
            if delta < 0 {
                self.scroll_up_by((-delta) as usize);
            } else {
                self.scroll_down_by(delta as usize);
            }
            return;
        }
        // (b) swarm panel under the cursor?
        if let Some((session_id, _)) = self
            .swarm_panel_rects
            .iter()
            .find(|(_, rect)| {
                col >= rect.x
                    && col < rect.x + rect.width
                    && row >= rect.y
                    && row < rect.y + rect.height
            })
            .cloned()
        {
            // The panel's OWN last max, recorded by its render, with the
            // app-global `scroll_area` only as the pre-first-frame fallback.
            // `scroll_area` holds whatever chat drew LAST, so clamping every
            // panel against it capped a long panel at a short neighbour's
            // bottom and let a short one scroll into empty space below its own
            // transcript (P12c left this "approximate" when sessions had no
            // max of their own; they do now — `last_max_scroll`).
            let global_max = self.scroll_area.map_or(0, |a| a.max_scroll);
            if let Some(s) = self.sessions.get_mut(&session_id) {
                // Direct (non-smooth) scroll: the focus stays where it
                // is, only the panel under the cursor reacts. Keep the
                // existing in-flight smooth-scroll on the active
                // session intact — the user is just looking, not
                // steering.
                let max_scroll = if s.last_max_scroll > 0 {
                    s.last_max_scroll
                } else {
                    global_max
                };
                // P12b — resolve the pinned-at-bottom sentinel BEFORE
                // applying the delta, in BOTH directions: with the raw
                // usize::MAX a wheel-up `saturating_sub` stays glued to
                // the sentinel and the render clamps it back to the
                // bottom, so scrolling up in a pinned panel was inert.
                if s.scroll_offset == usize::MAX {
                    s.scroll_offset = max_scroll;
                }
                if delta < 0 {
                    s.scroll_offset = s.scroll_offset.saturating_sub((-delta) as usize);
                } else {
                    s.scroll_offset = s
                        .scroll_offset
                        .saturating_add(delta as usize)
                        .min(max_scroll);
                }
            }
            return;
        }
        // (a) main chat area → smooth-scroll the active session.
        self.smooth_scroll_lines(delta);
    }

    /// Start a scrollbar drag on mouse-down, while the pointer is actually on
    /// the thumb. Historically this was reached through `handle_click`, which
    /// only runs on mouse-up; the drag therefore began after the button had
    /// already been released and could never update live.
    pub(crate) fn begin_scrollbar_drag(&mut self, col: u16, row: u16) -> bool {
        let Some((key, area)) = self.scroll_panel_at(col, row) else {
            return false;
        };
        let Some((scrollbar_x, thumb_top, thumb_height)) = self.scrollbar_thumb_geometry(&key, area)
        else {
            return false;
        };
        // The column to the left of the bar grabs the thumb as well: kitty's
        // interactive scrollbar expands its hitbox into the bar's column, so a
        // click aimed at the bar can land one column short of it.
        let on_bar = col == scrollbar_x || col == scrollbar_x.saturating_sub(1);
        if !on_bar || row < thumb_top || row >= thumb_top.saturating_add(thumb_height) {
            return false;
        }
        self.cancel_smooth_scroll();
        self.stop_selection_autoscroll();
        self.scrollbar_drag = Some((row - thumb_top) as isize);
        self.scrollbar_drag_session = Some(key);
        true
    }

    /// The chat panel a point can be over: the swarm panel painted there, else
    /// the focused session's chat. The wheel already dispatches this way (see
    /// `wheel_scroll_under_cursor`), and the bar needs it for the same reason:
    /// one frame can paint several bars, and `scroll_area` only holds the last.
    pub(crate) fn scroll_panel_at(&self, col: u16, row: u16) -> Option<(String, ScrollArea)> {
        let inside = |rect: &Rect| {
            col >= rect.x && col < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
        };
        if let Some((key, _)) = self
            .swarm_panel_rects
            .iter()
            .find(|(_, rect)| inside(rect))
        {
            return Some((key.clone(), self.scroll_area_in(key)?));
        }
        let key = self.active_session_id.clone()?;
        Some((key.clone(), self.scroll_area_in(&key)?))
    }

    /// Last painted geometry of `key`'s chat. The app-global `scroll_area` is
    /// the fallback for callers that only set that one (and for the first
    /// frame, before any panel recorded its own).
    fn scroll_area_in(&self, key: &str) -> Option<ScrollArea> {
        self.scroll_areas.get(key).copied().or(self.scroll_area)
    }

    /// A session's resolved offset: the pinned-at-bottom sentinel maps to the
    /// `max_scroll` of ITS panel, never a neighbour's.
    fn resolved_scroll_offset_in(&self, key: &str, area: ScrollArea) -> usize {
        let raw = self.sessions.get(key).map_or(0, |s| s.scroll_offset);
        if raw == usize::MAX {
            area.max_scroll
        } else {
            raw
        }
    }

    fn scrollbar_thumb_geometry(&self, key: &str, area: ScrollArea) -> Option<(u16, u16, u16)> {
        let track_height = area.area.height.saturating_sub(2) as usize;
        if track_height == 0 || area.max_scroll == 0 {
            return None;
        }
        let thumb_height = ((track_height * area.visible_height.max(1)) / area.total_lines.max(1))
            .max(1)
            .min(track_height);
        let usable = track_height.saturating_sub(thumb_height);
        let scroll = self.resolved_scroll_offset_in(key, area).min(area.max_scroll);
        let thumb_pos = usable * scroll / area.max_scroll;
        Some((
            // Same column `render_chat_area` paints: one in from the edge.
            area.area.x + area.area.width.saturating_sub(2),
            area.area.y + 1 + thumb_pos as u16,
            thumb_height as u16,
        ))
    }

    /// P7c — map a cursor row to `scroll_offset` while a scrollbar
    /// thumb drag is in flight. The `ScrollArea` already knows the
    /// track height, the visible height and the total content height
    /// (`max_scroll`); this re-uses the same math as the render
    /// (thumb_pos → scroll_offset) but in the other direction.
    /// The scrollbar track lives one row below the top button
    /// (`▲`) and one row above the bottom button (`▼`), so we offset
    /// by `1`.
    pub(crate) fn drag_scrollbar_to(&mut self, row: u16) {
        let Some(key) = self
            .scrollbar_drag_session
            .clone()
            .or_else(|| self.active_session_id.clone())
        else {
            return;
        };
        let Some(area) = self.scroll_area_in(&key) else {
            return;
        };
        let visible_height = area.visible_height.max(1);
        let max_scroll = area.max_scroll;
        let track_height = area.area.height.saturating_sub(2) as usize; // ▲▼ gutters
        if track_height == 0 || max_scroll == 0 {
            return;
        }
        // Inverse of: thumb_pos = (track - thumb) * scroll / max_scroll
        // scroll = thumb_pos * max_scroll / (track - thumb)
        let thumb_height = ((track_height * visible_height) / area.total_lines.max(1)).max(1);
        let usable = track_height.saturating_sub(thumb_height);
        if usable == 0 {
            return;
        }
        // row is the absolute screen row; the track starts at
        // area.area.y + 1 (below the ▲ button).
        let grab_offset = self.scrollbar_drag.unwrap_or(0);
        let rel = (row as isize - area.area.y as isize - 1 - grab_offset).clamp(0, usable as isize)
            as usize;
        let new_scroll = (rel * max_scroll) / usable;
        if let Some(s) = self.sessions.get_mut(&key) {
            s.scroll_offset = new_scroll.min(max_scroll);
        }
    }
}

#[cfg(test)]
mod wheel_under_cursor_tests {
    use super::*;
    use ratatui::layout::Rect;

    fn make_scroll_area() -> crate::tui::ScrollArea {
        crate::tui::ScrollArea {
            area: Rect::new(0, 0, 80, 24),
            total_lines: 500,
            visible_height: 24,
            max_scroll: 476,
        }
    }

    fn app_with_panel() -> App {
        let mut app = App::default();
        app.scroll_area = Some(make_scroll_area());
        // Pretend there's a swarm panel covering rows 5-15, cols 40-80
        app.swarm_panel_rects = vec![("child-1".into(), Rect::new(40, 5, 40, 10))];
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = usize::MAX;
        }
        // Seed the child session with messages so the wheel has
        // something to scroll.
        let child = crate::tui::session_state::TuiSessionState::new("child-1".into());
        app.sessions.insert("child-1".into(), child);
        app
    }

    // P7d — wheel over a swarm panel scrolls THAT session, not the
    // active one.
    #[test]
    fn wheel_over_swarm_panel_scrolls_that_session() {
        let mut app = app_with_panel();
        // Pre-set the child session's scroll so we can see it move.
        app.sessions.get_mut("child-1").unwrap().scroll_offset = 100;
        let original_active = app.active_session().unwrap().scroll_offset;

        app.wheel_scroll_under_cursor(50, 10, -3);

        let child_after = app.sessions.get("child-1").unwrap().scroll_offset;
        assert_eq!(child_after, 97, "child panel scrolled up by 3");
        assert_eq!(
            app.active_session().unwrap().scroll_offset,
            original_active,
            "active session's scroll was not touched"
        );
    }

    // P12b — wheel-UP over a swarm panel whose session is pinned at the
    // bottom (usize::MAX sentinel) must scroll up from the resolved
    // bottom, not stay glued to the sentinel.
    #[test]
    fn wheel_up_over_pinned_swarm_panel_scrolls_from_bottom() {
        let mut app = app_with_panel();
        // Child session pinned at bottom.
        app.sessions.get_mut("child-1").unwrap().scroll_offset = usize::MAX;

        app.wheel_scroll_under_cursor(50, 10, -3);

        let child_after = app.sessions.get("child-1").unwrap().scroll_offset;
        assert_eq!(
            child_after, 473,
            "pinned panel resolves the sentinel then scrolls up 3 (476 - 3), got {child_after}"
        );
    }

    // P12a — resolved_scroll_offset maps the pinned-at-bottom sentinel to
    // the last frame's max_scroll and passes plain offsets through.
    #[test]
    fn resolved_scroll_offset_maps_pin_to_max_scroll() {
        let mut app = app_with_panel();
        // Active session pinned → resolves to max_scroll (476).
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;
        assert_eq!(app.resolved_scroll_offset(), 476);
        // Plain offset passes through untouched.
        app.active_session_mut().unwrap().scroll_offset = 42;
        assert_eq!(app.resolved_scroll_offset(), 42);
    }

    // P7d — wheel over the main chat area schedules a smooth-scroll
    // animation targeting scroll_offset = 97 (100 - 3).
    #[test]
    fn wheel_over_chat_area_scrolls_active_session() {
        let mut app = app_with_panel();
        app.active_session_mut().unwrap().scroll_offset = 100;
        app.wheel_scroll_under_cursor(10, 10, -3);
        let anim = app
            .scroll_anim
            .as_ref()
            .expect("smooth scroll animation scheduled");
        assert_eq!(anim.to, 97.0, "wheel-up of 3 over chat should target 97");
    }

    // P7d — wheel over the panel area doesn't accidentally scroll
    // the active session.
    #[test]
    fn wheel_does_not_affect_active_session_when_over_swarm_panel() {
        let mut app = app_with_panel();
        let original_active = app.active_session().unwrap().scroll_offset;
        // Multiple ticks over the panel
        for _ in 0..5 {
            app.wheel_scroll_under_cursor(50, 10, -3);
        }
        assert_eq!(
            app.active_session().unwrap().scroll_offset,
            original_active,
            "active session's scroll must not change when wheel hits a swarm panel"
        );
    }
}

#[cfg(test)]
mod selection_edge_scroll_tests {
    use super::*;
    use ratatui::layout::Rect;

    fn selecting_app() -> App {
        let mut app = App::default();
        app.scroll_area = Some(ScrollArea {
            area: Rect::new(0, 0, 80, 12),
            total_lines: 200,
            visible_height: 10,
            max_scroll: 190,
        });
        app.selectable_chat_area = Some(Rect::new(0, 1, 79, 10));
        app.hover_pos = Some((7, 10));
        let session_id = app.active_session_id.clone().unwrap();
        app.selection_anchor = Some(SelectionPoint {
            session_id: session_id.clone(),
            content_line: 50,
            col: 2,
        });
        app.selection_focus = app.selection_anchor.clone();
        let session = app.active_session_mut().unwrap();
        session.scroll_offset = 50;
        session.last_max_scroll = 190;
        app
    }

    #[test]
    fn holding_selection_at_edge_scrolls_on_time_not_drag_events() {
        let mut app = selecting_app();
        let now = Instant::now();

        app.begin_selection_autoscroll_at(SelectionAutoscroll::Down, now);
        assert_eq!(app.active_session().unwrap().scroll_offset, 51);
        assert_eq!(app.selection_focus.as_ref().unwrap().content_line, 60);

        // Repeated Drag notifications must not accelerate the scroll.
        for _ in 0..20 {
            app.begin_selection_autoscroll_at(SelectionAutoscroll::Down, now);
        }
        assert_eq!(app.active_session().unwrap().scroll_offset, 51);

        assert!(!app.tick_selection_autoscroll_at(
            now + SELECTION_AUTOSCROLL_INTERVAL - Duration::from_millis(1)
        ));
        assert!(app.tick_selection_autoscroll_at(now + SELECTION_AUTOSCROLL_INTERVAL));
        assert_eq!(app.active_session().unwrap().scroll_offset, 52);
        assert_eq!(app.selection_focus.as_ref().unwrap().content_line, 61);
    }

    #[test]
    fn releasing_selection_stops_the_animation_source() {
        let mut app = selecting_app();
        app.begin_selection_autoscroll_at(SelectionAutoscroll::Up, Instant::now());
        assert!(app.wants_animation_frame());

        app.stop_selection_autoscroll();

        assert!(app.selection_autoscroll.is_none());
        assert!(app.selection_autoscroll_last.is_none());
    }
}

#[cfg(test)]
mod live_scrollbar_drag_tests {
    use super::*;
    use ratatui::layout::Rect;

    fn draggable_app() -> App {
        let mut app = App::default();
        app.scroll_area = Some(ScrollArea {
            area: Rect::new(0, 0, 80, 12),
            total_lines: 100,
            visible_height: 40,
            max_scroll: 60,
        });
        let session = app.active_session_mut().unwrap();
        session.scroll_offset = 30;
        session.last_max_scroll = 60;
        app
    }

    #[test]
    fn mouse_down_on_thumb_starts_drag_and_keeps_grab_offset() {
        let mut app = draggable_app();
        // track=10, thumb=4, usable=6, scroll=30/60 => thumb top row 4.
        // Grab its third cell so a live drag must preserve offset 2. The bar
        // sits one column in from the right edge (see `render_chat_area`).
        assert!(app.begin_scrollbar_drag(78, 6));
        assert_eq!(app.scrollbar_drag, Some(2));

        app.drag_scrollbar_to(7);

        assert_eq!(
            app.active_session().unwrap().scroll_offset,
            40,
            "moving the grabbed point down one row moves thumb top from 3 to 4"
        );
    }

    #[test]
    fn the_column_left_of_the_bar_starts_the_drag_too() {
        let mut app = draggable_app();
        // kitty's interactive scrollbar claims the outer column and expands
        // its hitbox into the bar's, so a near miss has to grab the thumb.
        assert!(app.begin_scrollbar_drag(77, 6));
        assert_eq!(app.scrollbar_drag, Some(2));
    }

    #[test]
    fn mouse_down_outside_thumb_does_not_start_drag() {
        let mut app = draggable_app();
        // Two columns in is text, not the thumb.
        assert!(!app.begin_scrollbar_drag(76, 6));
        assert!(!app.begin_scrollbar_drag(78, 2));
        assert!(app.scrollbar_drag.is_none());
    }
}

#[cfg(test)]
mod scrollbar_arrow_repeat_tests {
    use super::*;
    use ratatui::layout::Rect;

    fn repeat_app() -> App {
        let mut app = App::default();
        app.scroll_area = Some(ScrollArea {
            area: Rect::new(0, 0, 80, 12),
            total_lines: 100,
            visible_height: 40,
            max_scroll: 60,
        });
        let session = app.active_session_mut().unwrap();
        session.scroll_offset = 30;
        session.last_max_scroll = 60;
        app
    }

    #[test]
    fn held_arrow_repeats_after_delay_at_a_fixed_clock_rate() {
        let mut app = repeat_app();
        let now = Instant::now();

        assert!(app.begin_scrollbar_arrow_repeat_at(78, 11, now));
        assert_eq!(app.active_session().unwrap().scroll_offset, 33);

        // Extra Down events neither add steps nor postpone the repeat.
        assert!(app.begin_scrollbar_arrow_repeat_at(78, 11, now + Duration::from_millis(20)));
        assert_eq!(app.active_session().unwrap().scroll_offset, 33);
        assert!(!app.tick_scrollbar_arrow_repeat_at(
            now + SCROLLBAR_REPEAT_DELAY - Duration::from_millis(1)
        ));

        assert!(app.tick_scrollbar_arrow_repeat_at(now + SCROLLBAR_REPEAT_DELAY));
        assert_eq!(app.active_session().unwrap().scroll_offset, 36);
        assert!(app.stop_scrollbar_arrow_repeat());
        assert!(!app.stop_scrollbar_arrow_repeat());
    }

    #[test]
    fn top_arrow_moves_up_from_pinned_bottom() {
        let mut app = repeat_app();
        app.active_session_mut().unwrap().scroll_offset = usize::MAX;

        assert!(app.begin_scrollbar_arrow_repeat_at(78, 0, Instant::now()));

        assert_eq!(app.active_session().unwrap().scroll_offset, 57);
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
            s.last_max_scroll = 476;
        }
        app
    }

    #[test]
    fn at_bottom_detection() {
        let mut app = scrolled_up_app();
        assert!(
            !app.is_scrolled_to_bottom(),
            "offset 100 of 476 is not bottom"
        );
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = 476;
        }
        assert!(
            app.is_scrolled_to_bottom(),
            "offset == max_scroll is bottom"
        );
        if let Some(s) = app.active_session_mut() {
            s.last_max_scroll = 0;
        }
        assert!(
            app.is_scrolled_to_bottom(),
            "no rendered frame counts as bottom"
        );
    }

    // Reported live 2026-09-12: with the swarm grid open, the coordinator
    // stopped following its own transcript and stayed frozen on an old
    // message, while every sub-agent kept up. `is_scrolled_to_bottom` read the
    // app-global `scroll_area`, which the grid leaves holding the LAST panel
    // drawn. The coordinator is the only session that reaches that check
    // (sub-agents aren't "being viewed", so they pin unconditionally), so it
    // was the only one judged against a stranger's line count.
    #[test]
    fn the_coordinator_still_follows_after_the_grid_left_a_panel_in_scroll_area() {
        let mut app = scrolled_up_app();
        let active = app.active_session_id.clone().unwrap();
        // Coordinator sits exactly at its own bottom.
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = 476;
            s.last_max_scroll = 476;
        }
        // A sub-agent panel rendered last: taller transcript, bigger max.
        app.scroll_area = Some(ScrollArea {
            area: Rect::new(0, 0, 40, 10),
            total_lines: 4000,
            visible_height: 10,
            max_scroll: 3990,
        });

        app.pin_session_to_bottom_unless_reading(&active);

        assert_eq!(
            app.active_session().unwrap().scroll_offset,
            usize::MAX,
            "the coordinator was at ITS bottom, so the event must pin it"
        );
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

/// The scrollbar belongs to a panel, not to the app. In the swarm grid every
/// panel paints its own bar; grabbing one has to move THAT panel's transcript,
/// whatever the focused session happens to be (reported live 11-11: in `Alt+W`
/// the bars painted and changed colour on hover, but could not be grabbed).
#[cfg(test)]
mod scrollbar_per_panel_tests {
    use super::*;
    use crate::tui::render::chat::render_chat_area;
    use crate::tui::theme::Theme;
    use ratatui::layout::Rect;
    use ratatui::{backend::TestBackend, Terminal};

    fn long_session(key: &str) -> session_state::TuiSessionState {
        let mut session = session_state::TuiSessionState::new(key.into());
        for i in 0..40 {
            session.messages.push(ChatMessage {
                id: format!("{key}-{i}"),
                role: MessageRole::User,
                content: format!("línea {i} del transcript"),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Utc::now(),
            });
        }
        session.scroll_offset = 40;
        session
    }

    /// What `render_subagent_panel` does: point the app at the panel's session
    /// while its chat is painted, so the renderer records that panel's own
    /// geometry.
    fn render_panel(app: &mut App, rect: Rect, key: &str) {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        app.active_session_id = Some(key.to_string());
        terminal
            .draw(|frame| render_chat_area(frame, rect, app, &theme))
            .unwrap();
    }

    /// Two panels side by side, each with its own long transcript, painted the
    /// way the grid paints them. `sub-b` is the focused one, so the app-global
    /// geometry and `active_session_id` both point at it.
    fn two_panels() -> (App, Rect, Rect) {
        let mut app = App::default();
        app.sessions.insert("sub-a".into(), long_session("sub-a"));
        app.sessions.insert("sub-b".into(), long_session("sub-b"));
        let a = Rect::new(0, 0, 40, 16);
        let b = Rect::new(50, 0, 40, 16);
        render_panel(&mut app, a, "sub-a");
        render_panel(&mut app, b, "sub-b");
        app.swarm_panel_rects = vec![("sub-a".into(), a), ("sub-b".into(), b)];
        app.active_session_id = Some("sub-b".into());
        // A session's first frame always pins it to the bottom (`last_max_scroll`
        // starts at 0, so any offset counts as "at the bottom"). Scroll both up
        // afterwards, the way a person reading would leave them.
        for key in ["sub-a", "sub-b"] {
            app.sessions.get_mut(key).unwrap().scroll_offset = 40;
        }
        (app, a, b)
    }

    fn bar_x(rect: Rect) -> u16 {
        rect.x + rect.width - 2
    }

    fn offset(app: &App, key: &str) -> usize {
        app.sessions.get(key).unwrap().scroll_offset
    }

    #[test]
    fn dragging_the_bar_of_an_unfocused_panel_moves_only_that_panel() {
        let (mut app, a, _b) = two_panels();
        let before_a = offset(&app, "sub-a");
        let before_b = offset(&app, "sub-b");

        // Grab the thumb wherever this panel's own geometry puts it.
        let row = (a.y + 1..a.y + a.height - 1)
            .find(|&row| app.begin_scrollbar_drag(bar_x(a), row))
            .expect("the unfocused panel's bar must be grabbable");
        app.drag_scrollbar_to(row + 1);

        assert!(
            offset(&app, "sub-a") > before_a,
            "the grabbed panel scrolled: {} -> {}",
            before_a,
            offset(&app, "sub-a")
        );
        assert_eq!(
            offset(&app, "sub-b"),
            before_b,
            "the focused panel was not the one grabbed"
        );
    }

    #[test]
    fn clicking_the_track_of_an_unfocused_panel_moves_that_panel() {
        let (mut app, a, _b) = two_panels();
        let before_a = offset(&app, "sub-a");
        let before_b = offset(&app, "sub-b");

        app.handle_click(bar_x(a), a.y + a.height - 2);

        assert!(
            offset(&app, "sub-a") > before_a,
            "the clicked track belongs to the unfocused panel: {} -> {}",
            before_a,
            offset(&app, "sub-a")
        );
        assert_eq!(
            offset(&app, "sub-b"),
            before_b,
            "the focused panel did not move"
        );
    }
}
