use super::*;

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
    /// Returns true if the cursor moved (caller should NOT scroll), false if
    /// we're already on the first/last visual line (caller should scroll).
    pub(super) fn move_input_cursor_vertical(&mut self, delta: i32) -> bool {
        let available = self.last_input_available_width;
        if available == 0 {
            return false;
        }
        {
            let s = match self.active_session_mut() {
                Some(s) => s,
                None => return false,
            };
            let chars: Vec<char> = s.input.chars().collect();
            let ranges = wrap_char_ranges(&chars, available);
            if ranges.len() <= 1 {
                return false;
            }
            let cursor_char_idx = s.input[..s.input_cursor].chars().count();
            let current_line = ranges
                .iter()
                .position(|&(s, e)| cursor_char_idx >= s && cursor_char_idx <= e)
                .unwrap_or(0);
            let col = cursor_char_idx.saturating_sub(ranges[current_line].0);
            let target_line = if delta < 0 {
                if current_line == 0 {
                    return false;
                }
                current_line - 1
            } else {
                if current_line == ranges.len() - 1 {
                    return false;
                }
                current_line + 1
            };
            let (ts, te) = ranges[target_line];
            let target_char_idx = (ts + col).min(te);
            let byte_offset = s
                .input
                .char_indices()
                .nth(target_char_idx)
                .map(|(b, _)| b)
                .unwrap_or(s.input.len());
            s.input_cursor = byte_offset;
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

    /// Whether this Up came from holding the key rather than pressing it.
    ///
    /// Two signals, because neither is enough alone. A terminal speaking the
    /// kitty keyboard protocol says `KeyEventKind::Repeat` outright and that is
    /// the truth; most terminals say `Press` for every repeat and give nothing
    /// away, so the fallback is the gap since the last one. Auto-repeat fires
    /// every 30-40 ms after its initial delay, and nobody presses a key twice
    /// inside 250 ms on purpose — so a shorter gap is a held key and a longer
    /// one is a decision.
    pub(super) fn arrow_up_is_held(&mut self, kind: crossterm::event::KeyEventKind) -> bool {
        const HELD_WITHIN: std::time::Duration = std::time::Duration::from_millis(250);
        let now = std::time::Instant::now();
        let held = kind == crossterm::event::KeyEventKind::Repeat
            || self
                .last_arrow_up
                .is_some_and(|previous| now.duration_since(previous) < HELD_WITHIN);
        self.last_arrow_up = Some(now);
        held
    }

    /// Say why Up stopped instead of recalling a previous prompt.
    ///
    /// A toast rather than a chat message: it is the state of a keypress, it
    /// stops being true the moment the box is empty, and it must be readable
    /// without scrolling the transcript. Reuses one card, so leaning on Up
    /// restates the same sentence instead of stacking a wall of them.
    pub(super) fn hint_history_is_held(&mut self) {
        let text = "Suelta ↑ y púlsalo otra vez para recuperar un mensaje anterior. \
                    Sustituiría lo que estás escribiendo.";
        if let Some(id) = self.history_hint_toast {
            if self.toasts.refresh(id, text) {
                return;
            }
        }
        self.history_hint_toast = Some(self.toasts.push(
            crate::tui::toast::ToastKind::Info,
            "Historial",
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

    pub(super) fn queued_command_preview(&self) -> Option<String> {
        let queued = self.command_queue.peek()?;
        let summary = match queued {
            QueuedCommand::SlashCommand(cmd) => format!("slash {}", cmd),
            QueuedCommand::UserMessage(message) => message,
            QueuedCommand::Reminder(text) => format!("reminder: {}", text),
            QueuedCommand::Steer(text) => format!("steer: {}", text),
        };
        Some(truncate_inline(&summary, 120))
    }

    pub(super) fn queue_next_command_into_input(&mut self) -> bool {
        let Some(next) = self.command_queue.pop() else {
            return false;
        };

        match next {
            QueuedCommand::SlashCommand(cmd) | QueuedCommand::UserMessage(cmd) => {
                self.prefill_input(cmd);
            }
            QueuedCommand::Reminder(_) => {} // reminders go straight to agent, not into input
            QueuedCommand::Steer(text) => {
                self.prefill_input(text);
            }
        }
        true
    }
}
