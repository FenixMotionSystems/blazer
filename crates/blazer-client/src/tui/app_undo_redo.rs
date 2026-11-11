use super::*;

impl App {
    /// Push the current input state onto the undo stack and clear redo.
    /// Call before any destructive edit (paste, cut, delete-word).
    /// The stacks live on the session, not on App: a session's composer history
    /// must never leak into another session's composer.
    pub(super) fn push_undo(&mut self) {
        const MAX_UNDO: usize = 50;
        if let Some(s) = self.active_session_mut() {
            s.undo_stack.push((s.input.clone(), s.input_cursor));
            if s.undo_stack.len() > MAX_UNDO {
                s.undo_stack.remove(0);
            }
            s.redo_stack.clear();
        }
    }

    pub(super) fn undo_input(&mut self) {
        let Some(s) = self.active_session_mut() else {
            return;
        };
        let Some((text, cursor)) = s.undo_stack.pop() else {
            return;
        };
        s.redo_stack.push((s.input.clone(), s.input_cursor));
        s.input = text;
        s.input_cursor = cursor.min(s.input.len());
        self.clear_input_selection();
        self.refresh_command_menu();
    }

    pub(super) fn redo_input(&mut self) {
        let Some(s) = self.active_session_mut() else {
            return;
        };
        let Some((text, cursor)) = s.redo_stack.pop() else {
            return;
        };
        s.undo_stack.push((s.input.clone(), s.input_cursor));
        s.input = text;
        s.input_cursor = cursor.min(s.input.len());
        self.clear_input_selection();
        self.refresh_command_menu();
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

    /// What a terminal paste does to the composer: attach the clipboard image
    /// if there is one, otherwise insert the text. It goes to the NORMAL input
    /// box on purpose: while «Otra respuesta» is open that box is the answer.
    pub(super) fn paste_into_input_box(&mut self, text: &str) {
        // Tests never read the machine's clipboard: with an image copied there
        // (a screenshot, say) a text paste turned into "[Image 1]" and the
        // suite failed depending on what the person had last copied.
        let clipboard_image = if cfg!(test) { None } else { attach_image(None).ok() };
        if let Some(path) = clipboard_image {
            self.push_undo();
            self.attach_image_at_cursor(path);
        } else {
            self.push_undo();
            self.insert_text_at_cursor(text);
        }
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
        let attachment = blazer_common::llm::ImageAttachment::from_path(path);
        let marker = attachment_marker_for(index, &attachment.mime_type);
        self.insert_text_at_cursor(&marker);
        if let Some(s) = self.active_session_mut() {
            s.pending_images.push(attachment);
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
        if let Some(s) = self.active_session_mut() {
            // Each attachment keeps its own kind ("[Video 3]" becomes
            // "[Video 2]"); only the number moves.
            let mimes: Vec<String> = s
                .pending_images
                .iter()
                .map(|a| a.mime_type.clone())
                .collect();
            s.pending_images.remove(index);
            s.input = s
                .input
                .replace(&attachment_marker_for(removed, &mimes[index]), "");
            // Ascending order is safe: the number being written has just been
            // freed by the step before it.
            for n in removed + 1..=total {
                let mime = &mimes[n - 1];
                s.input = s.input.replace(
                    &attachment_marker_for(n, mime),
                    &attachment_marker_for(n - 1, mime),
                );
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

/// The marker for the `index`-th attachment of a message, named by what it
/// is: `[Image 1]`, `[Audio 2]`, `[Video 3]`. The number is the position among
/// all of them, whatever their kind.
pub(super) fn attachment_marker_for(index: usize, mime: &str) -> String {
    if mime.starts_with("audio/") {
        format!("[Audio {index}]")
    } else if mime.starts_with("video/") {
        format!("[Video {index}]")
    } else {
        attachment_marker(index)
    }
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
        assert!(
            first < second,
            "numbering follows paste order: {}",
            session.input
        );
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

    // Audio and video (2026-09-27): a clip marked "[Image 2]" would tell the
    // model to look at a picture that is not there. The number is still the
    // attachment's position, shared by every kind; only the word changes.
    #[test]
    fn audio_and_video_are_marked_by_what_they_are() {
        let mut app = App::default();
        app.attach_image_at_cursor("/tmp/foto.png".to_string());
        app.attach_image_at_cursor("/tmp/nota.mp3".to_string());
        app.attach_image_at_cursor("/tmp/clip.mp4".to_string());
        let input = &app.active_session().expect("session").input;
        assert!(input.contains("[Image 1]"), "{input}");
        assert!(input.contains("[Audio 2]"), "{input}");
        assert!(input.contains("[Video 3]"), "{input}");
    }

    #[test]
    fn removing_an_attachment_renumbers_the_others_keeping_their_kind() {
        let mut app = App::default();
        app.attach_image_at_cursor("/tmp/foto.png".to_string());
        app.attach_image_at_cursor("/tmp/clip.mp4".to_string());

        app.remove_pending_image(0);

        let input = &app.active_session().expect("session").input;
        assert!(input.contains("[Video 1]"), "{input}");
        assert!(
            !input.contains("[Video 2]") && !input.contains("[Image"),
            "{input}"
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

#[cfg(test)]
mod undo_per_session_tests {
    use super::*;
    use crate::tui::session_state::TuiSessionState;

    fn type_into(app: &mut App, text: &str) {
        app.push_undo();
        let s = app.active_session_mut().unwrap();
        s.input = text.to_string();
        s.input_cursor = text.len();
    }

    #[test]
    fn undo_in_one_session_never_restores_text_from_another() {
        let mut app = App::default();
        let a = app.active_session_id.clone().unwrap();
        type_into(&mut app, "draft de A");
        type_into(&mut app, "draft de A, segunda parte");

        app.sessions
            .insert("b".into(), TuiSessionState::new("b".into()));
        app.active_session_id = Some("b".into());
        app.undo_input();

        assert_eq!(app.active_session().unwrap().input, "");
        assert!(app.active_session().unwrap().undo_stack.is_empty());

        app.active_session_id = Some(a);
        assert_eq!(
            app.active_session().unwrap().input,
            "draft de A, segunda parte"
        );
        assert_eq!(app.active_session().unwrap().undo_stack.len(), 2);
    }

    #[test]
    fn undo_and_redo_still_work_within_one_session() {
        let mut app = App::default();
        type_into(&mut app, "uno");
        type_into(&mut app, "uno dos");

        app.undo_input();
        assert_eq!(app.active_session().unwrap().input, "uno");
        app.redo_input();
        assert_eq!(app.active_session().unwrap().input, "uno dos");
    }
}
