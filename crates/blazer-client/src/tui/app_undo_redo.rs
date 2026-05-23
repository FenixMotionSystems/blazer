use super::*;

impl App {
    /// Push the current input state onto the undo stack and clear redo.
    /// Call before any destructive edit (paste, cut, delete-word).
    pub(super) fn push_undo(&mut self) {
        const MAX_UNDO: usize = 50;
        if let Some(s) = self.active_session() {
            self.undo_stack.push((s.input.clone(), s.input_cursor));
        }
        if self.undo_stack.len() > MAX_UNDO {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub(super) fn undo_input(&mut self) {
        if let Some((text, cursor)) = self.undo_stack.pop() {
            let old_input = self
                .active_session()
                .map(|s| s.input.clone())
                .unwrap_or_default();
            let old_cursor = self.active_session().map(|s| s.input_cursor).unwrap_or(0);
            self.redo_stack.push((old_input, old_cursor));
            if let Some(s) = self.active_session_mut() {
                s.input = text;
                s.input_cursor = cursor.min(s.input.len());
            }
            self.clear_input_selection();
            self.refresh_command_menu();
        }
    }

    pub(super) fn redo_input(&mut self) {
        if let Some((text, cursor)) = self.redo_stack.pop() {
            let old_input = self
                .active_session()
                .map(|s| s.input.clone())
                .unwrap_or_default();
            let old_cursor = self.active_session().map(|s| s.input_cursor).unwrap_or(0);
            self.undo_stack.push((old_input, old_cursor));
            if let Some(s) = self.active_session_mut() {
                s.input = text;
                s.input_cursor = cursor.min(s.input.len());
            }
            self.clear_input_selection();
            self.refresh_command_menu();
        }
    }

    /// Insert text at cursor, replacing any active selection. Used for paste.
    pub(super) fn insert_text_at_cursor(&mut self, text: &str) {
        self.delete_input_selection();
        if let Some(s) = self.active_session_mut() {
            s.input.insert_str(s.input_cursor, text);
            s.input_cursor += text.len();
        }
        self.refresh_command_menu();
    }
}
