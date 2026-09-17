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

    /// Attach an image and leave a marker in the text exactly where it was
    /// pasted.
    ///
    /// Asked for 2026-09-18 after checking what actually reaches a model: an
    /// image travels as an attachment OF THE TURN, never as something anchored
    /// to a point in the sentence. With one image a model can guess; with
    /// three it cannot, and "this screenshot shows…" becomes unanswerable.
    /// Neither Blazer nor the harness Javiju was talking to preserved it —
    /// both hoisted the image to the front of the message.
    ///
    /// The marker goes in the TEXT on purpose. Text is the one thing every
    /// layer already carries intact: the provider, the JSONL, a reload and a
    /// compaction. So the position survives all of them for free, and even
    /// after the image itself is gone the transcript still says one was here.
    pub(super) fn attach_image_at_cursor(&mut self, path: String) {
        let index = self
            .active_session()
            .map(|s| s.pending_images.len() + 1)
            .unwrap_or(1);
        let marker = attachment_marker(index);
        self.insert_text_at_cursor(&marker);
        if let Some(s) = self.active_session_mut() {
            s.pending_images
                .push(blazer_common::llm::ImageAttachment::from_path(path));
        }
    }
}

impl App {
    /// Drop a pending image and keep the text honest about it: its marker goes
    /// with it, and everything after it moves down a number.
    pub(super) fn remove_pending_image(&mut self, index: usize) {
        let total = self
            .active_session()
            .map(|s| s.pending_images.len())
            .unwrap_or(0);
        if index >= total {
            return;
        }
        let removed = index + 1;
        let markers: Vec<String> = (1..=total)
            .map(|n| attachment_marker(n))
            .collect();
        if let Some(s) = self.active_session_mut() {
            s.pending_images.remove(index);
            s.input = s.input.replace(&markers[index], "");
            // Ascending order is safe: the name being written has just been
            // freed by the step before it.
            for n in removed + 1..=total {
                s.input = s.input.replace(&markers[n - 1], &markers[n - 2]);
            }
            s.input_cursor = s.input_cursor.min(s.input.len());
        }
    }
}

/// What an attached image is called inside the message text.
///
/// Deliberately NOT translated, though everything else the user sees is. This
/// token ends up in the prompt, where it is documented once
/// (`prompts/profiles/surfaces/tui.md`) so the model knows that `[Image 2]`
/// names the second attachment. A marker that changed with the interface
/// language would need that explanation in every language, and could not be
/// matched later to draw the chip inline. It reads as a filename does.
pub(super) fn attachment_marker(index: usize) -> String {
    format!("[Image {index}]")
}

#[cfg(test)]
mod attachment_marker_tests {
    use super::*;

    #[test]
    fn an_image_leaves_its_marker_where_the_cursor_was() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.input = "mira esto  y dime qué falla".to_string();
            s.input_cursor = "mira esto ".len();
        }
        app.attach_image_at_cursor("/tmp/uno.png".to_string());

        let marker = attachment_marker(1);
        let session = app.active_session().expect("session");
        assert_eq!(
            session.input,
            format!("mira esto {marker} y dime qué falla"),
            "the marker belongs where it was pasted, not at either end"
        );
        assert_eq!(session.pending_images.len(), 1);
    }

    #[test]
    fn several_images_are_numbered_in_the_order_they_were_pasted() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.input = "antes  después".to_string();
            s.input_cursor = "antes ".len();
        }
        app.attach_image_at_cursor("/tmp/uno.png".to_string());
        app.attach_image_at_cursor("/tmp/dos.png".to_string());

        let session = app.active_session().expect("session");
        let first = session.input.find(&attachment_marker(1));
        let second = session.input.find(&attachment_marker(2));
        assert!(first.is_some() && second.is_some(), "{}", session.input);
        assert!(first < second, "numbering follows paste order: {}", session.input);
        assert_eq!(session.pending_images.len(), 2);
    }

    /// Removing a chip has to take its marker with it, or the sentence points
    /// at an image that is no longer being sent — and the ones after it would
    /// each be off by one, which is worse than no marker at all.
    #[test]
    fn removing_an_image_removes_its_marker_and_renumbers_the_rest() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.input = "a  b  c ".to_string();
            s.input_cursor = 2;
        }
        app.attach_image_at_cursor("/tmp/uno.png".to_string());
        if let Some(s) = app.active_session_mut() {
            s.input_cursor = s.input.len();
        }
        app.attach_image_at_cursor("/tmp/dos.png".to_string());

        app.remove_pending_image(0);

        let one = attachment_marker(1);
        let two = attachment_marker(2);
        let session = app.active_session().expect("session");
        assert_eq!(session.pending_images.len(), 1);
        assert!(
            !session.input.contains(&two),
            "nothing may still be called 2 when only one image is left: {}",
            session.input
        );
        assert_eq!(
            session.input.matches(&one).count(),
            1,
            "the image that survived is now number 1: {}",
            session.input
        );
    }

    /// The number is the whole point: it is what ties "[…1]" in the sentence to
    /// the first image in the list.
    #[test]
    fn the_marker_carries_its_number() {
        let marker = attachment_marker(3);
        assert!(marker.contains('3'), "{marker}");
        assert!(marker.starts_with('[') && marker.ends_with(']'), "{marker}");
    }
}
