use super::*;
use crate::tr;
use crate::tui::messages::line_for_cursor;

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

    /// Navigate to the previous sent message. Returns true if navigated.
    /// Only called when cursor is at byte 0 and move_input_cursor_vertical returned false.
    pub(super) fn history_prev(&mut self) -> bool {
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

    /// The next `limit` queued commands, already shortened for the queue rows.
    pub(super) fn queued_command_previews(&self, limit: usize) -> Vec<String> {
        let mut previews: Vec<String> = self
            .command_queue
            .peek_up_to(limit)
            .iter()
            .map(queued_command_summary)
            .collect();
        // Saying why the next one has not gone yet, rather than looking stuck:
        // the queue is shared by the app and this entry belongs to another panel.
        if let (Some(first), Some(origin)) = (previews.first_mut(), self.command_queue.peek_origin())
        {
            if Some(&origin) != self.active_session_id.as_ref() {
                *first = format!("{first} · {}", tr!(self, "queue-waiting-elsewhere"));
            }
        }
        previews
    }

    pub(super) fn queue_next_command_into_input(&mut self) -> bool {
        // Nothing to rotate in: leave the box exactly as the person left it.
        let Some(next) = self.command_queue.pop() else {
            return false;
        };

        // Take the box out before putting the next item in it, and send it to
        // the back of the queue so Ctrl+T can walk the whole queue without
        // losing the draft. Images travel with their text.
        let (draft_text, draft_images) = match self.active_session_mut() {
            Some(session) => (
                std::mem::take(&mut session.input),
                std::mem::take(&mut session.pending_images),
            ),
            None => (String::new(), Vec::new()),
        };
        if !draft_text.is_empty() || !draft_images.is_empty() {
            // The draft was being written in this panel, so it belongs to it.
            self.command_queue.push_from(
                QueuedCommand::UserTurn {
                    text: draft_text,
                    images: draft_images,
                },
                CommandPriority::Normal,
                self.active_session_id.as_deref(),
            );
        }

        match next {
            QueuedCommand::SlashCommand(cmd) | QueuedCommand::UserMessage(cmd) => {
                self.prefill_input(cmd);
            }
            QueuedCommand::UserTurn { text, images } => {
                self.prefill_input(text);
                if let Some(s) = self.active_session_mut() {
                    s.pending_images.extend(images);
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

fn queued_command_summary(queued: &QueuedCommand) -> String {
    let summary = match queued {
        QueuedCommand::SlashCommand(cmd) => format!("slash {}", cmd),
        QueuedCommand::UserMessage(message) => message.clone(),
        QueuedCommand::UserTurn { text, images }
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
