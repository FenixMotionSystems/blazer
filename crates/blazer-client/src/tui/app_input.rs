use super::*;
use crate::tui::messages::line_for_cursor;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Ctrl+R: an incremental search over what you have already written.
///
/// The composer keeps showing the match (so Enter accepts exactly what you can
/// see) and this holds the question and the draft Ctrl+R borrowed it from. Esc
/// puts the draft back; without it, opening the search would lose a half-written
/// message, which is the bug Esc had.
#[derive(Clone, Debug, PartialEq)]
pub struct HistorySearch {
    /// What has been typed since Ctrl+R opened it.
    pub query: String,
    /// Which match is on screen, counted from the newest (0 = the newest).
    pub step: usize,
    /// The composer as it was before the search borrowed it.
    pub draft: String,
    pub draft_cursor: usize,
}

/// How long two consecutive Escs still count as a double press.
///
/// Short on purpose. Esc is also "close this menu", "drop this toast" and
/// "stop the turn", so the window only has to be long enough for a deliberate
/// double tap — the same 500 ms Vibe uses for its own double Esc.
const DOUBLE_ESC_WINDOW: std::time::Duration = std::time::Duration::from_millis(500);

impl App {
    pub(super) fn clear_selection(&mut self) {
        self.selection_anchor = None;
        self.selection_focus = None;
        self.selection_text.clear();
        self.selection_autoscroll = None;
        self.selection_autoscroll_last = None;
    }

    pub(super) fn clear_input_selection(&mut self) {
        self.input_selection_anchor = None;
    }

    pub(super) fn input_selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.input_selection_anchor?;
        let cursor = self.active_session().map(|s| s.input_cursor)?;
        if anchor == cursor {
            return None;
        }
        Some((anchor.min(cursor), anchor.max(cursor)))
    }

    pub(super) fn input_selection_text(&self) -> Option<String> {
        let (start, end) = self.input_selection_range()?;
        self.active_session()?
            .input
            .get(start..end)
            .map(str::to_string)
    }

    /// A click on the composer's words puts the caret in front of the character
    /// it landed on (lote 185). `false` when the click was not on the box, so
    /// the rest of the click handling still has its turn.
    ///
    /// The geometry comes from the last frame: the wrap, the two cells the
    /// prompt takes and the row the text starts on are the frame's to know.
    pub(super) fn place_input_caret_at(&mut self, x: u16, y: u16) -> bool {
        let Some(hit) = self.input_hit.as_ref() else {
            return false;
        };
        let rect = hit.rect;
        if rect.width == 0
            || x < rect.x
            || x >= rect.x + rect.width
            || y < rect.y
            || y >= rect.y + rect.height
        {
            return false;
        }
        let row = (y - rect.y) as usize;
        // A row under the last painted line is still the box: the click means
        // "the end", which is what the last boundary of the last line is.
        let Some(cells) = hit.lines.get(row).or_else(|| hit.lines.last()) else {
            return false;
        };
        // The prompt takes two cells on every line: '> ' on the first, '  ' on
        // the rest.
        let column = x.saturating_sub(rect.x + 2);
        let caret = cells
            .iter()
            .rev()
            .find(|(cell, _)| *cell <= column)
            .map(|(_, byte)| *byte)
            .unwrap_or(0);
        self.set_input_cursor(caret, false);
        true
    }

    pub(super) fn set_input_cursor(&mut self, new_cursor: usize, extend_selection: bool) {
        let input_len = self.active_session().map_or(0, |s| s.input.len());
        let old_cursor = self.active_session().map_or(0, |s| s.input_cursor);
        let new_cursor = new_cursor.min(input_len);
        if extend_selection {
            if self.input_selection_anchor.is_none() {
                self.input_selection_anchor = Some(old_cursor);
            }
        }
        if let Some(s) = self.active_session_mut() {
            s.input_cursor = new_cursor;
        }
        if extend_selection {
            if self.input_selection_anchor == Some(new_cursor) {
                self.clear_input_selection();
            }
        } else {
            self.clear_input_selection();
        }
    }

    /// Move the input cursor up (-1) or down (+1) within wrapped lines.
    /// At the first/last visual line, one more press moves to the prompt's
    /// absolute start/end; only a subsequent press may navigate history.
    pub(super) fn move_input_cursor_vertical(&mut self, delta: i32) -> bool {
        let available = self
            .active_session()
            .map(|s| s.input_available_width)
            .filter(|width| *width > 0)
            .unwrap_or(self.last_input_available_width);
        if available == 0 {
            return false;
        }
        {
            let s = match self.active_session_mut() {
                Some(s) => s,
                None => return false,
            };
            let chars: Vec<char> = s.input.chars().collect();
            let cursor_char_idx = s.input[..s.input_cursor].chars().count();
            // The renderer draws a one-cell cursor at end-of-input. Include
            // the same non-breaking-space placeholder here so exact-width
            // prompts have the same visual line geometry for navigation.
            let mut layout_chars = chars.clone();
            if cursor_char_idx == chars.len() {
                layout_chars.push('\u{00a0}');
            }
            let ranges = wrap_char_ranges(&layout_chars, available);
            let current_line = line_for_cursor(&ranges, cursor_char_idx);

            let target_line = if delta < 0 {
                current_line.checked_sub(1)
            } else {
                (current_line + 1 < ranges.len()).then_some(current_line + 1)
            };
            if let Some(target_line) = target_line {
                let (current_start, current_end) = ranges[current_line];
                let cursor_on_line = cursor_char_idx.clamp(current_start, current_end);
                let visual_width = |ch: char| {
                    if ch == '\n' {
                        1 // the renderer paints hard newlines as a blank cursor cell
                    } else {
                        unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
                    }
                };
                let desired_col: usize = layout_chars[current_start..cursor_on_line]
                    .iter()
                    .copied()
                    .map(visual_width)
                    .sum();

                let (target_start, target_end) = ranges[target_line];
                let mut target_char_idx = target_start;
                let mut target_col = 0usize;
                for (index, ch) in layout_chars
                    .iter()
                    .copied()
                    .enumerate()
                    .take(target_end)
                    .skip(target_start)
                {
                    let width = visual_width(ch);
                    if target_col >= desired_col || target_col.saturating_add(width) > desired_col {
                        break;
                    }
                    target_col = target_col.saturating_add(width);
                    target_char_idx = index + 1;
                }
                target_char_idx = target_char_idx.min(chars.len());
                let byte_offset = s
                    .input
                    .char_indices()
                    .nth(target_char_idx)
                    .map(|(byte, _)| byte)
                    .unwrap_or(s.input.len());
                s.input_cursor = byte_offset;
            } else {
                let edge_cursor = if delta < 0 { 0 } else { s.input.len() };
                if edge_cursor == s.input_cursor {
                    return false;
                }
                s.input_cursor = edge_cursor;
            }
        }
        self.clear_input_selection();
        true
    }

    pub(super) fn delete_input_selection(&mut self) -> bool {
        let Some((start, end)) = self.input_selection_range() else {
            return false;
        };

        if let Some(s) = self.active_session_mut() {
            delete_range(&mut s.input, start, end);
            s.input_cursor = start;
        }
        self.clear_input_selection();
        self.refresh_command_menu();

        if self.mention_popup_selected.is_some() {
            if let Some(s) = self.active_session() {
                let before = &s.input[..s.input_cursor];
                if !before.contains('@') || self.filtered_mentions().is_empty() {
                    self.mention_popup_selected = None;
                }
            }
        }

        true
    }

    /// Put this project's `history.jsonl` in front of what this run already has,
    /// once per session.
    ///
    /// It used to be read only when the in-memory list was empty, which is true
    /// exactly once: before the first message of the session. After that ↑ and
    /// Ctrl+R answered from what this run had written, and the two hundred
    /// lines of yesterday were unreachable until the TUI was restarted (03-12).
    fn load_disk_history_once(&mut self) {
        let Some(s) = self.active_session_mut() else {
            return;
        };
        if s.disk_history_loaded {
            return;
        }
        s.disk_history_loaded = true;
        let Some(project) = App::history_project(s) else {
            return;
        };
        let from_disk = crate::tui::prompt_history::load(&project);
        if from_disk.is_empty() {
            return;
        }
        // Oldest first, and this run's lines stay behind: the newest line is
        // still the last one, which is where ↑ starts.
        let mut merged: Vec<String> = from_disk
            .into_iter()
            .filter(|line| !s.input_history.contains(line))
            .collect();
        merged.append(&mut s.input_history);
        s.input_history = merged;
        // The list grew in front: an index into it would point at another line.
        s.input_history_index = None;
    }

    /// Ctrl+R: open the incremental search over this project's history.
    ///
    /// The newest line is on screen before a single letter is typed, like
    /// readline does it: the point of the search is to show you what it found.
    pub(super) fn history_search_open(&mut self) -> bool {
        let Some(open) = self.active_session().map(|s| s.history_search.is_some()) else {
            return false;
        };
        if open {
            return false;
        }
        self.load_disk_history_once();
        let Some(s) = self.active_session_mut() else {
            return false;
        };
        if s.input_history.is_empty() {
            return false;
        }
        let draft = s.input.clone();
        let cursor = s.input_cursor;
        s.history_search = Some(HistorySearch {
            query: String::new(),
            step: 0,
            draft,
            draft_cursor: cursor,
        });
        self.history_search_show();
        true
    }

    /// Put the match `step` positions back from the newest in the composer.
    fn history_search_show(&mut self) -> bool {
        let Some(s) = self.active_session_mut() else {
            return false;
        };
        let Some(search) = s.history_search.clone() else {
            return false;
        };
        let query = search.query.to_lowercase();
        let mut seen = 0usize;
        let mut found: Option<String> = None;
        for line in s.input_history.iter().rev() {
            if !query.is_empty() && !line.to_lowercase().contains(&query) {
                continue;
            }
            if seen == search.step {
                found = Some(line.clone());
                break;
            }
            seen += 1;
        }
        let text = found.unwrap_or_default();
        s.input = text;
        s.input_cursor = s.input.len();
        s.input_history_index = None;
        self.clear_input_selection();
        true
    }

    /// A letter typed into the search: narrow it, and show the nearest match.
    pub(super) fn history_search_type(&mut self, ch: char) -> bool {
        let Some(s) = self.active_session_mut() else {
            return false;
        };
        let Some(search) = s.history_search.as_mut() else {
            return false;
        };
        search.query.push(ch);
        search.step = 0;
        self.history_search_show();
        true
    }

    /// Backspace in the search: widen it again.
    pub(super) fn history_search_backspace(&mut self) -> bool {
        let Some(s) = self.active_session_mut() else {
            return false;
        };
        let Some(search) = s.history_search.as_mut() else {
            return false;
        };
        if search.query.pop().is_none() {
            return false;
        }
        search.step = 0;
        self.history_search_show();
        true
    }

    /// Ctrl+R again: the next older match.
    pub(super) fn history_search_older(&mut self) -> bool {
        let Some(s) = self.active_session_mut() else {
            return false;
        };
        let Some(search) = s.history_search.as_mut() else {
            return false;
        };
        search.step += 1;
        self.history_search_show();
        true
    }

    /// Enter: what is on screen is what the composer gets.
    pub(super) fn history_search_accept(&mut self) -> bool {
        let Some(s) = self.active_session_mut() else {
            return false;
        };
        s.history_search.take().is_some()
    }

    /// Esc: the draft Ctrl+R borrowed comes back.
    pub(super) fn history_search_cancel(&mut self) -> bool {
        let Some(s) = self.active_session_mut() else {
            return false;
        };
        let Some(search) = s.history_search.take() else {
            return false;
        };
        s.input = search.draft;
        s.input_cursor = search.draft_cursor.min(s.input.len());
        true
    }

    /// The keys of the reverse search, answered before the composer sees them.
    ///
    /// Ctrl+R opens it; while it is open it owns the letters, Backspace, ↑
    /// (older), Ctrl+R (older too, as in readline), Enter (accept) and Esc
    /// (give the draft back). With a modal open it stays out of the way: in the
    /// session picker Ctrl+R is still rename.
    ///
    /// Any other key accepts the match and leaves the search, the way readline
    /// does: the found line is the composer's, and the key does there what it
    /// always does. Leaving the search open kept the next letter going to the
    /// query instead of the line — ←/→/Fin and then a letter rewrote the whole
    /// thing (03-12).
    pub(super) fn handle_history_search_key(&mut self, key: KeyEvent) -> bool {
        let open = self
            .active_session()
            .is_some_and(|s| s.history_search.is_some());
        if !open {
            if self.modal.is_some() {
                return false;
            }
            if key.code == KeyCode::Char('r') && key.modifiers.contains(KeyModifiers::CONTROL) {
                return self.history_search_open();
            }
            return false;
        }
        match key.code {
            KeyCode::Enter => self.history_search_accept(),
            KeyCode::Esc => self.history_search_cancel(),
            KeyCode::Backspace => {
                if self.history_search_backspace() {
                    return true;
                }
                // An empty query leaves nothing to widen: the search is over,
                // and Backspace then deletes in the line it found.
                self.history_search_accept();
                false
            }
            KeyCode::Up => self.history_search_older(),
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.history_search_older()
            }
            KeyCode::Char(ch)
                if key.modifiers == KeyModifiers::NONE || key.modifiers == KeyModifiers::SHIFT =>
            {
                self.history_search_type(ch)
            }
            _ => {
                // Not a key of the search: accept what it found and let the
                // composer have the key.
                self.history_search_accept();
                false
            }
        }
    }

    /// Navigate to the previous sent message. Returns true if navigated.
    /// Only called when cursor is at byte 0 and move_input_cursor_vertical returned false.
    pub(super) fn history_prev(&mut self) -> bool {
        // The file holds what was asked on earlier runs, and the arrows are the
        // only thing that asks for it.
        self.load_disk_history_once();
        let s = match self.active_session_mut() {
            Some(s) => s,
            None => return false,
        };
        if s.input_history.is_empty() {
            return false;
        }
        let new_index = match s.input_history_index {
            None => {
                s.input_draft = s.input.clone();
                s.input_history.len() - 1
            }
            Some(0) => return false,
            Some(i) => i - 1,
        };
        s.input_history_index = Some(new_index);
        s.input = s.input_history[new_index].clone();
        s.input_cursor = s.input.len();
        self.clear_input_selection();
        true
    }

    /// Clear the "a second Esc cleans the composer" arm and say whether it was
    /// live.
    ///
    /// Called once per Esc press, whatever Esc then means: any other meaning
    /// of the key breaks the double press instead of leaving it armed for the
    /// next unrelated press.
    pub(super) fn take_esc_clear_arm(&mut self) -> bool {
        self.esc_clear_armed_until
            .take()
            .is_some_and(|until| std::time::Instant::now() < until)
    }

    /// Whether the status bar should say a second Esc will clean the message.
    pub(super) fn esc_clear_is_armed(&self) -> bool {
        self.esc_clear_armed_until
            .is_some_and(|until| std::time::Instant::now() < until)
            && self
                .active_session()
                .map_or(false, |s| !s.input.trim().is_empty())
    }

    /// Esc on a message that is being written.
    ///
    /// Esc never eats the draft. It means a lot of things on this screen — it
    /// closes menus, kills a toast, cancels a turn — and when none of those
    /// apply it used to wipe the half-written message on the spot, with no
    /// undo. Two consecutive presses inside [`DOUBLE_ESC_WINDOW`] clean the
    /// composer, and that clean goes on the undo stack (`Ctrl+Z` brings it
    /// back), the same way a paste or a delete does.
    ///
    /// Returns whether the composer was cleaned.
    pub(super) fn esc_on_a_draft(&mut self, doubled: bool) -> bool {
        if !doubled {
            self.esc_clear_armed_until = Some(std::time::Instant::now() + DOUBLE_ESC_WINDOW);
            return false;
        }
        self.push_undo();
        if let Some(s) = self.active_session_mut() {
            s.input.clear();
            s.input_cursor = 0;
        }
        self.clear_input_selection();
        self.refresh_command_menu();
        true
    }

    /// ↑ once every modal selector and every composer popup has declined the
    /// key.
    ///
    /// A modal that answers no arrows of its own — the tool output, the status
    /// screen, the ChatGPT tab, an image — still owns the keyboard while it is
    /// open: the arrows scroll its body. They used to fall through to the
    /// composer behind it, moving its cursor and walking its history while the
    /// person was reading (03-12).
    pub(super) fn arrow_up_fallback(&mut self, kind: crossterm::event::KeyEventKind) {
        if self.modal.is_some() {
            self.scroll_up_by(1);
            return;
        }
        let held = self.arrow_up_is_held(kind);
        if self.move_input_cursor_vertical(-1) {
            return;
        }
        let at_start = self
            .active_session()
            .map_or(false, |s| s.input_cursor == 0);
        let has_draft = self
            .active_session()
            .map_or(false, |s| !s.input.trim().is_empty());
        if at_start && has_draft && held {
            self.hint_history_is_held(true);
        } else if at_start {
            self.history_prev();
        }
    }

    /// ↓ once every modal selector and every composer popup has declined the
    /// key. Mirror of [`App::arrow_up_fallback`], modal rule included.
    pub(super) fn arrow_down_fallback(&mut self, kind: crossterm::event::KeyEventKind) {
        if self.modal.is_some() {
            self.scroll_down_by(1);
            return;
        }
        let held = self.arrow_down_is_held(kind);
        if self.move_input_cursor_vertical(1) {
            return;
        }
        let (at_end, can_advance) = self.active_session().map_or((false, false), |s| {
            (
                s.input_cursor == s.input.len(),
                s.input_history_index.is_some(),
            )
        });
        if at_end {
            if held && can_advance {
                self.hint_history_is_held(false);
            } else {
                self.history_next();
            }
        }
    }

    /// Whether this Up came from holding the key rather than pressing it.
    ///
    /// Two signals, because neither is enough alone. Kitty's keyboard protocol
    /// may say `Repeat` outright; terminals that report every repeat as `Press`
    /// fall back to the gap since the last arrow event. A short gap is a hold;
    /// an isolated press is deliberate history navigation.
    pub(super) fn arrow_up_is_held(&mut self, kind: crossterm::event::KeyEventKind) -> bool {
        let now = std::time::Instant::now();
        let held = kind == crossterm::event::KeyEventKind::Repeat
            || self.last_arrow_up.is_some_and(|previous| {
                now.duration_since(previous) < std::time::Duration::from_millis(250)
            });
        self.last_arrow_up = Some(now);
        held
    }

    pub(super) fn arrow_down_is_held(&mut self, kind: crossterm::event::KeyEventKind) -> bool {
        let now = std::time::Instant::now();
        let held = kind == crossterm::event::KeyEventKind::Repeat
            || self.last_arrow_down.is_some_and(|previous| {
                now.duration_since(previous) < std::time::Duration::from_millis(250)
            });
        self.last_arrow_down = Some(now);
        held
    }

    /// Reused toast explaining that a held arrow cannot replace a prompt with history.
    pub(super) fn hint_history_is_held(&mut self, up: bool) {
        let (title, text) = history_hint_text(&self.lang.clone(), up);
        if let Some(id) = self.history_hint_toast {
            if self.toasts.refresh(id, text.clone()) {
                return;
            }
        }
        self.history_hint_toast = Some(self.toasts.push(
            crate::tui::toast::ToastKind::Info,
            title,
            text,
        ));
    }

    /// Navigate to the next sent message, or restore the draft. Returns true if navigated.
    /// Only called when cursor is at input.len() and move_input_cursor_vertical returned false.
    pub(super) fn history_next(&mut self) -> bool {
        let s = match self.active_session_mut() {
            Some(s) => s,
            None => return false,
        };
        let current_index = match s.input_history_index {
            None => return false,
            Some(i) => i,
        };
        if current_index + 1 >= s.input_history.len() {
            s.input = s.input_draft.clone();
            s.input_cursor = s.input.len();
            s.input_history_index = None;
        } else {
            let new_index = current_index + 1;
            s.input_history_index = Some(new_index);
            s.input = s.input_history[new_index].clone();
            s.input_cursor = s.input.len();
        }
        self.clear_input_selection();
        true
    }

    /// The next `limit` queued commands of the session in front, each with the
    /// label that says when it will leave and the shortened text. Nothing of
    /// another session's can be here: its queue is its own.
    pub(super) fn queued_command_rows(&self, limit: usize) -> Vec<QueuedRow> {
        let waiting_for_the_person = self.agent_waits_for_the_person();
        let server_restarting = self.server_restart_wait().is_some();
        self.command_queue()
            .peek_up_to(limit)
            .iter()
            .map(|queued| QueuedRow {
                label: queued_kind_label(
                    &self.lang,
                    queued,
                    waiting_for_the_person,
                    server_restarting,
                ),
                opens_now: matches!(queued, QueuedCommand::Reminder { .. }),
                text: queued_command_summary(queued),
            })
            .collect()
    }

    /// The texts alone, in delivery order: what the tests that only ask «what
    /// is waiting» read.
    #[cfg(test)]
    pub(super) fn queued_command_previews(&self, limit: usize) -> Vec<String> {
        self.queued_command_rows(limit)
            .into_iter()
            .map(|row| row.text)
            .collect()
    }

    /// Whether what waits at the head of the queue has to wait for the modal
    /// in front to close.
    ///
    /// An order does: most of them open a modal of their own (`/model`,
    /// `/effort`, `/agents`, `/help`), and one landing on top of the one being
    /// read would eat it. A message does not — it goes to the conversation
    /// behind the modal and leaves the modal alone — so it is not held.
    ///
    /// The drain and the bar read this same predicate, so what the screen says
    /// and what the queue does cannot disagree. Nothing is reordered to honour
    /// it: the queue is one heap in the person's order, and a message behind an
    /// order waits its turn like anything else.
    pub(super) fn queue_waits_for_the_modal(&self) -> bool {
        self.modal.is_some()
            && matches!(
                self.command_queue().peek(),
                Some(QueuedCommand::SlashCommand(_))
            )
    }

    pub(super) fn queue_next_command_into_input(&mut self) -> bool {
        // Nothing to rotate in: leave the box exactly as the person left it.
        let Some(next) = self.command_queue().pop() else {
            return false;
        };

        // Take the box out before putting the next item in it, and send it to
        // the back of the queue so Ctrl+T can walk the whole queue without
        // losing the draft. Images travel with their text, and a chip becomes
        // the paste it stands for: the queue is text for the model.
        self.expand_collapsed_pastes();
        let (draft_text, draft_images, draft_citations) = match self.active_session_mut() {
            Some(session) => (
                std::mem::take(&mut session.input),
                std::mem::take(&mut session.pending_images),
                std::mem::take(&mut session.pending_citations),
            ),
            None => (String::new(), Vec::new(), Vec::new()),
        };
        if !draft_text.is_empty() || !draft_images.is_empty() || !draft_citations.is_empty() {
            // The draft was being written in this panel, so it belongs to it —
            // and the queue being rotated is this panel's own.
            self.command_queue().push(
                QueuedCommand::UserTurn {
                    text: draft_text,
                    images: draft_images,
                    citations: draft_citations,
                },
                CommandPriority::Normal,
            );
        }

        match next {
            QueuedCommand::SlashCommand(cmd) | QueuedCommand::UserMessage(cmd) => {
                self.prefill_input(cmd);
            }
            QueuedCommand::UserTurn {
                text,
                images,
                citations,
            } => {
                self.prefill_input(text);
                if let Some(s) = self.active_session_mut() {
                    s.pending_images.extend(images);
                    s.pending_citations.extend(citations);
                }
            }
            QueuedCommand::Reminder { id, text, images } => {
                // Recalled is not delivered: it leaves the box before it can
                // reach the model, and goes back to the composer with its
                // pictures.
                self.withdraw_reminder(&id);
                self.prefill_input(text);
                if let Some(s) = self.active_session_mut() {
                    s.pending_images.extend(images);
                }
            }
        }
        true
    }
}

/// One row of the queue, ready to paint.
pub(super) struct QueuedRow {
    /// `⏳ Al final` or `⚡ Ya` — with the note the moment needs when it is not
    /// here yet. `None` for an order or one of the app's own wakes: they are
    /// not the person's messages and have no kind.
    pub(super) label: Option<String>,
    /// The row is for «ya»: the label wears the accent instead of the amber.
    pub(super) opens_now: bool,
    /// The message, shortened for the row.
    pub(super) text: String,
}

/// Which of the two moments a queued row waits for, in the session's language.
/// A message left with Enter waits for the end of the turn; a reminder (Ctrl+
/// Enter, or promoted with Alt+↑) is read at the next safe step. Orders and the
/// app's own wakes have no label (2026-12-03).
fn queued_kind_label(
    lang: &unic_langid::LanguageIdentifier,
    queued: &QueuedCommand,
    waiting_for_the_person: bool,
    server_restarting: bool,
) -> Option<String> {
    let key = match queued {
        QueuedCommand::UserTurn { .. } if server_restarting => "queue-label-at-the-end-server",
        QueuedCommand::UserTurn { .. } => "queue-label-at-the-end",
        QueuedCommand::Reminder { .. } if waiting_for_the_person => {
            "queue-label-now-when-answered"
        }
        QueuedCommand::Reminder { .. } => "queue-label-now",
        QueuedCommand::SlashCommand(_) | QueuedCommand::UserMessage(_) => return None,
    };
    Some(crate::tui::i18n::t_simple(lang, key).into_owned())
}

fn queued_command_summary(queued: &QueuedCommand) -> String {
    let summary = match queued {
        QueuedCommand::SlashCommand(cmd) => format!("slash {}", cmd),
        QueuedCommand::UserMessage(message) => message.clone(),
        QueuedCommand::UserTurn { text, images, .. }
        | QueuedCommand::Reminder { text, images, .. } => {
            if images.is_empty() {
                text.clone()
            } else {
                format!("{text} (+{} img)", images.len())
            }
        }
    };
    truncate_inline(&summary, 120)
}

/// Title and body of the held-arrow hint, in the session's language. Pure, so
/// both languages can be asserted without an `App`: the two lines were Spanish
/// in the source, and an English user holding ↑ read «Suelta ↑ y púlsalo otra
/// vez…».
fn history_hint_text(lang: &unic_langid::LanguageIdentifier, up: bool) -> (String, String) {
    let key = if up {
        "history-hint-held-up"
    } else {
        "history-hint-held-down"
    };
    (
        crate::tui::i18n::t_simple(lang, "history-hint-title").into_owned(),
        crate::tui::i18n::t_simple(lang, key).into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl_r() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)
    }

    fn with_history(lines: &[&str]) -> App {
        let mut app = app_with_input("", 0, 80);
        let session = app.active_session_mut().expect("default session");
        session.input_history = lines.iter().map(|l| l.to_string()).collect();
        session.input_history_index = None;
        app
    }

    /// Ctrl+R searched nothing before: the key was taken by the session picker
    /// (rename) and, in the composer, meant nothing at all.
    #[test]
    fn ctrl_r_searches_back_through_the_history() {
        let mut app = with_history(&["arregla el lote 57", "mira el lote 60", "otra cosa"]);

        assert!(app.handle_history_search_key(ctrl_r()));
        assert_eq!(
            app.active_session().unwrap().input,
            "otra cosa",
            "the newest line is on screen before a letter is typed"
        );

        for ch in "lote 6".chars() {
            assert!(app.handle_history_search_key(key(KeyCode::Char(ch))));
        }
        assert_eq!(app.active_session().unwrap().input, "mira el lote 60");

        // Enter takes what is on screen and the composer is a composer again.
        assert!(app.handle_history_search_key(key(KeyCode::Enter)));
        assert!(app.active_session().unwrap().history_search.is_none());
        assert_eq!(app.active_session().unwrap().input, "mira el lote 60");
    }

    /// 03-12: with the search open, ←/→/Fin/Inicio/Supr were handed to the
    /// composer while the search stayed open, so the next letter went into the
    /// query — which no longer matched, and the composer was emptied.
    #[test]
    fn an_editing_key_accepts_the_match_and_closes_the_search() {
        for nav in [
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::Delete,
            KeyCode::Tab,
        ] {
            let mut app = with_history(&["arregla el lote 57", "mira el lote 60"]);
            assert!(app.handle_history_search_key(ctrl_r()));
            for ch in "lote 6".chars() {
                assert!(app.handle_history_search_key(key(KeyCode::Char(ch))));
            }
            assert_eq!(app.active_session().unwrap().input, "mira el lote 60");

            assert!(
                !app.handle_history_search_key(key(nav)),
                "{nav:?} belongs to the composer once the search lets go"
            );
            let session = app.active_session().unwrap();
            assert!(
                session.history_search.is_none(),
                "{nav:?} left the search open"
            );
            assert_eq!(
                session.input, "mira el lote 60",
                "{nav:?} must not touch the line it found"
            );

            // And the next letter is a letter of the line, not of the query.
            assert!(!app.handle_history_search_key(key(KeyCode::Char(' '))));
            assert!(app.active_session().unwrap().history_search.is_none());
        }
    }

    /// Backspace with an empty query is the end of the search too: it used to
    /// fall through to the composer and eat a letter of the line it had found,
    /// with the search still open.
    #[test]
    fn backspace_with_an_empty_query_closes_the_search() {
        let mut app = with_history(&["una vieja", "otra vieja"]);
        assert!(app.handle_history_search_key(ctrl_r()));
        assert_eq!(app.active_session().unwrap().input, "otra vieja");

        assert!(!app.handle_history_search_key(key(KeyCode::Backspace)));
        assert!(app.active_session().unwrap().history_search.is_none());
        assert_eq!(app.active_session().unwrap().input, "otra vieja");
    }

    #[test]
    fn ctrl_r_again_walks_to_the_older_match() {
        let mut app = with_history(&["primera del lote", "segunda del lote", "tercera"]);
        assert!(app.handle_history_search_key(ctrl_r()));
        assert!(app.handle_history_search_key(ctrl_r()));
        assert_eq!(app.active_session().unwrap().input, "segunda del lote");
        assert!(app.handle_history_search_key(ctrl_r()));
        assert_eq!(app.active_session().unwrap().input, "primera del lote");
    }

    /// The search borrows the composer, so it has to give it back: Esc restores
    /// the message that was being written, byte for byte and cursor included.
    #[test]
    fn escape_gives_the_half_written_message_back() {
        let mut app = with_history(&["una vieja", "otra vieja"]);
        {
            let session = app.active_session_mut().unwrap();
            session.input = "a medio escribir".to_string();
            session.input_cursor = 7;
        }

        assert!(app.handle_history_search_key(ctrl_r()));
        assert_eq!(app.active_session().unwrap().input, "otra vieja");

        assert!(app.handle_history_search_key(key(KeyCode::Esc)));
        let session = app.active_session().unwrap();
        assert!(session.history_search.is_none());
        assert_eq!(session.input, "a medio escribir");
        assert_eq!(session.input_cursor, 7);
    }

    /// In the session picker Ctrl+R still renames: the search waits for a
    /// composer with no modal in front of it.
    #[test]
    fn in_the_session_picker_ctrl_r_is_not_the_search() {
        let mut app = with_history(&["una línea"]);
        app.modal = Some(AppModal::SessionPicker(
            crate::tui::modals::SessionPickerModal {
                title: String::new(),
                subtitle: String::new(),
                entries: Vec::new(),
                filtered_indices: Vec::new(),
                filter: String::new(),
                regex_error: None,
                selected: 0,
                scroll: 0,
                pending_delete: None,
                held_elsewhere: Default::default(),
                renaming: None,
            },
        ));

        assert!(!app.handle_history_search_key(ctrl_r()));
        assert!(app.active_session().unwrap().history_search.is_none());
    }

    #[test]
    fn a_first_ctrl_r_with_nothing_to_search_takes_the_key_and_does_nothing() {
        // The history file lives in a home the whole process shares, so a
        // sibling test that submits a message files a line in it and this key
        // then has something to search (lote 121: it failed only when the
        // suite ran the whole binary, one test at a time). A home of this
        // test's own is what makes "nothing to search" true.
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = with_history(&[]);
        // The home it reads is empty: the history stays empty and the key is
        // simply consumed.
        assert!(!app.handle_history_search_key(ctrl_r()));
        assert!(app.active_session().unwrap().history_search.is_none());
        assert!(app.active_session().unwrap().input.is_empty());
    }

    fn app_with_input(input: &str, cursor: usize, width: usize) -> App {
        let mut app = App::default();
        app.last_input_available_width = width;
        let session = app.active_session_mut().expect("default session");
        session.input = input.to_string();
        session.input_cursor = cursor;
        session.input_available_width = width;
        app
    }

    /// 03-12: with the tool, status, ChatGPT or image modal open, ↑/↓ moved
    /// the composer's cursor and walked its history behind the screen the
    /// person was reading. A modal that takes no arrows still owns the
    /// keyboard: the arrows scroll its body.
    #[test]
    fn arrows_with_a_modal_open_scroll_the_modal_and_leave_the_composer_alone() {
        let mut app = app_with_input("mensaje", 7, 80);
        {
            let s = app.active_session_mut().unwrap();
            s.input_history = vec!["anterior".to_string()];
            s.input_history_index = None;
        }
        app.modal = Some(AppModal::ImagePreview("/tmp/x.png".to_string()));
        app.modal_scroll = 10;

        app.arrow_up_fallback(crossterm::event::KeyEventKind::Press);
        assert_eq!(app.modal_scroll, 9, "↑ scrolls the modal body");
        assert_eq!(app.active_session().unwrap().input, "mensaje");
        assert_eq!(app.active_session().unwrap().input_cursor, 7);
        assert_eq!(
            app.active_session().unwrap().input_history_index,
            None,
            "↑ must not walk the composer history from behind a modal"
        );

        app.arrow_down_fallback(crossterm::event::KeyEventKind::Press);
        assert_eq!(app.modal_scroll, 10, "↓ scrolls it back");
        assert_eq!(app.active_session().unwrap().input, "mensaje");
        assert_eq!(
            app.active_session().unwrap().input_history_index,
            None,
            "and ↓ neither"
        );
    }

    #[test]
    fn escape_keeps_what_is_written() {
        // Reported 03-12: Esc wiped a half-written message, with no undo. It
        // has nine meanings on this screen; erasing the text was the ninth.
        let mut app = app_with_input("arregla el bug de la cola", 26, 80);
        assert!(!app.esc_on_a_draft(false), "a first Esc only arms");
        assert_eq!(
            app.active_session().unwrap().input,
            "arregla el bug de la cola",
            "Esc must never eat the draft"
        );
        assert_eq!(app.active_session().unwrap().input_cursor, 26);
    }

    #[test]
    fn a_second_escape_cleans_it_and_undo_brings_it_back() {
        let mut app = app_with_input("arregla el bug de la cola", 26, 80);
        app.esc_on_a_draft(false);
        assert!(app.esc_on_a_draft(true), "the double Esc cleans");
        assert!(app.active_session().unwrap().input.is_empty());
        assert_eq!(app.active_session().unwrap().input_cursor, 0);
        app.undo_input();
        assert_eq!(
            app.active_session().unwrap().input,
            "arregla el bug de la cola",
            "cleaning goes on the undo stack"
        );
    }

    #[test]
    fn a_slow_second_escape_does_not_clean() {
        let mut app = app_with_input("no me borres", 11, 80);
        app.esc_clear_armed_until =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(!app.take_esc_clear_arm(), "the window has passed");
        assert!(!app.esc_clear_is_armed());
    }

    #[test]
    fn every_other_escape_disarms_the_clean() {
        // Esc closing a menu must not leave the next press one away from
        // eating the message.
        let mut app = app_with_input("con argumentos", 14, 80);
        app.esc_on_a_draft(false);
        assert!(app.esc_clear_is_armed());
        assert!(app.take_esc_clear_arm());
        assert!(!app.esc_clear_is_armed(), "taking the arm spends it");
        assert_eq!(app.active_session().unwrap().input, "con argumentos");
    }

    #[test]
    fn an_empty_message_has_nothing_to_warn_about() {
        let mut app = app_with_input("", 0, 80);
        app.esc_clear_armed_until =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
        assert!(!app.esc_clear_is_armed(), "nothing written, no hint");
    }

    #[test]
    fn up_from_first_visual_line_moves_to_prompt_start_before_history() {
        let mut app = app_with_input("ab\ncd", 1, 10);
        assert!(app.move_input_cursor_vertical(-1));
        assert_eq!(app.active_session().unwrap().input_cursor, 0);
        assert!(!app.move_input_cursor_vertical(-1));
    }

    #[test]
    fn down_from_last_visual_line_moves_to_prompt_end_before_history() {
        let mut app = app_with_input("ab\ncd", 3, 10);
        assert!(app.move_input_cursor_vertical(1));
        assert_eq!(app.active_session().unwrap().input_cursor, 5);
        assert!(!app.move_input_cursor_vertical(1));
    }

    #[test]
    fn one_line_prompts_still_reach_the_start_and_end_before_history() {
        let mut app = app_with_input("hello", 2, 80);
        assert!(app.move_input_cursor_vertical(-1));
        assert_eq!(app.active_session().unwrap().input_cursor, 0);
        assert!(app.move_input_cursor_vertical(1));
        assert_eq!(app.active_session().unwrap().input_cursor, 5);
    }

    #[test]
    fn vertical_movement_preserves_column_across_soft_wrapping() {
        let mut app = app_with_input("abcde", 4, 3);
        assert!(app.move_input_cursor_vertical(-1));
        assert_eq!(app.active_session().unwrap().input_cursor, 1);
    }

    #[test]
    fn exact_width_end_cursor_occupies_its_own_visual_row() {
        let mut app = app_with_input("abcd", 4, 4);
        assert!(app.move_input_cursor_vertical(-1));
        assert_eq!(app.active_session().unwrap().input_cursor, 0);
    }

    #[test]
    fn explicit_kitty_repeats_are_classified_as_held_in_both_directions() {
        let mut app = App::default();
        assert!(app.arrow_up_is_held(crossterm::event::KeyEventKind::Repeat));
        assert!(app.arrow_down_is_held(crossterm::event::KeyEventKind::Repeat));
    }

    #[test]
    fn a_cursor_on_the_space_the_wrap_drops_stays_on_its_own_line() {
        // "ab cd ef" at width 3 wraps to (0,2), (3,5), (6,8): the space at index
        // 2 is trimmed away and belongs to no line. It was read as "the last
        // line", so ↑ from there jumped down into "cd" instead of up to the
        // start, and the view scrolled with it.
        let mut app = app_with_input("ab cd ef", 2, 3);
        assert!(app.move_input_cursor_vertical(-1));
        assert_eq!(
            app.active_session().unwrap().input_cursor,
            0,
            "↑ on the first line goes to the start of the prompt"
        );
    }

    #[test]
    fn a_cursor_on_a_dropped_space_keeps_its_visual_column_both_ways() {
        // Down from the dropped space keeps column 2, which on "cd" is its end;
        // up from there lands back on the very same space, not past it.
        let mut app = app_with_input("ab cd ef", 2, 3);
        assert!(app.move_input_cursor_vertical(1));
        assert_eq!(app.active_session().unwrap().input_cursor, 5);
        assert!(app.move_input_cursor_vertical(-1));
        assert_eq!(app.active_session().unwrap().input_cursor, 2);
    }

    #[test]
    fn the_held_arrow_hint_speaks_the_language_of_the_session() {
        use crate::tui::i18n::{lang_en, lang_es};

        let (title, up) = history_hint_text(&lang_es(), true);
        assert_eq!(title, "Historial");
        assert!(up.contains('↑'), "{up}");
        let (title, down) = history_hint_text(&lang_es(), false);
        assert_eq!(title, "Historial");
        assert!(down.contains('↓'), "{down}");

        // The regression: both lines were Spanish in the source, so an English
        // user was told to release an arrow in Spanish.
        let (title_en, up_en) = history_hint_text(&lang_en(), true);
        assert_eq!(title_en, "History");
        assert!(up_en.contains('↑'), "{up_en}");
        assert_ne!(up_en, up, "the up hint must not stay Spanish: {up_en}");
        let (_, down_en) = history_hint_text(&lang_en(), false);
        assert!(down_en.contains('↓'), "{down_en}");
        assert_ne!(
            down_en, down,
            "the down hint must not stay Spanish: {down_en}"
        );
    }
}
