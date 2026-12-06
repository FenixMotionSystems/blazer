//! Ctrl+S parks the message, and the parked message comes back on its own.
//!
//! The key is Claude Code's `chat:stash` (decided by the maintainer, 07-12): with text
//! in the box, the text goes aside whole — cursor, pasted pictures, cited files
//! and the chips of the long pastes — and the box is empty for the next
//! thought. You write something else and send it; the moment it leaves, what
//! was parked returns, exactly where the cursor was. Ctrl+S on an empty box
//! brings it back early, for somebody who changed their mind.
//!
//! **One slot, per session.** A stack would be one more thing to read on screen
//! for a key that is used to interrupt yourself once at a time; a second Ctrl+S
//! with text in the box replaces what was parked and says so, which is the only
//! case where anything can be lost.

use super::*;
use crate::tui::i18n;
use crate::tui::session_state::StashedDraft;
use crate::tui::toast::ToastKind;

impl App {
    /// Ctrl+S: park what the box holds, or bring back what is parked.
    ///
    /// Returns whether anything changed and the screen should be drawn. A modal
    /// in front keeps the key: a form is not the composer, and parking its
    /// field would empty something the person is in the middle of.
    pub(super) fn stash_or_restore_input(&mut self) -> bool {
        if self.modal.is_some() {
            return false;
        }
        let (has_text, has_parked) = match self.active_session() {
            Some(session) => (
                !session.input.trim().is_empty()
                    || !session.pending_images.is_empty()
                    || !session.pending_citations.is_empty(),
                session.stashed_draft.is_some(),
            ),
            None => return false,
        };
        if has_text {
            self.park_the_message()
        } else if has_parked {
            self.bring_the_stash_back()
        } else {
            // Nothing to park and nothing parked: the key says what it is for,
            // once, instead of looking broken.
            let body = i18n::t_simple(&self.lang, "stash-nothing-to-park").to_string();
            self.toasts.push(ToastKind::Info, "Blazer", body);
            true
        }
    }

    /// Move the composer into the parked slot and leave the box empty.
    fn park_the_message(&mut self) -> bool {
        let replaced = self
            .active_session()
            .is_some_and(|session| session.stashed_draft.is_some());
        // The cleanup is undoable: Ctrl+Z on an empty box after Ctrl+S puts the
        // text back, the same way it comes back after the double Esc.
        self.push_undo();
        let Some(session) = self.active_session_mut() else {
            return false;
        };
        let parked = StashedDraft {
            input: std::mem::take(&mut session.input),
            input_cursor: session.input_cursor,
            pending_images: std::mem::take(&mut session.pending_images),
            pending_citations: std::mem::take(&mut session.pending_citations),
            collapsed_pastes: std::mem::take(&mut session.collapsed_pastes),
        };
        session.input_cursor = 0;
        session.input_draft.clear();
        session.stashed_draft = Some(parked);
        self.clear_input_selection();
        self.refresh_command_menu();
        let key = if replaced {
            "stash-replaced"
        } else {
            "stash-saved"
        };
        let body = i18n::t_simple(&self.lang, key).to_string();
        self.toasts.push(ToastKind::Info, "Blazer", body);
        true
    }

    /// Put the parked message back in the box and forget the slot.
    ///
    /// Called by Ctrl+S on an empty box and by every send that takes a message
    /// out of that box: a draft set aside to write something else is not meant
    /// to stay hidden once the other thing has left.
    pub(super) fn bring_the_stash_back(&mut self) -> bool {
        let Some(session) = self.active_session_mut() else {
            return false;
        };
        let Some(parked) = session.stashed_draft.take() else {
            return false;
        };
        // A box that already holds something is the person's, not ours: two
        // texts glued together is worse than a draft that waits one send more.
        if !session.input.is_empty() {
            session.stashed_draft = Some(parked);
            return false;
        }
        session.input = parked.input;
        session.input_cursor = parked.input_cursor.min(session.input.len());
        session.pending_images.extend(parked.pending_images);
        session.pending_citations.extend(parked.pending_citations);
        session.collapsed_pastes.extend(parked.collapsed_pastes);
        self.clear_input_selection();
        self.refresh_command_menu();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};
    use crate::tui::session_state::CollapsedPaste;
    use blazer_common::llm::ImageAttachment;

    fn app_with_a_half_written_message() -> App {
        let mut app = App::default();
        let session = app.active_session_mut().expect("the default session");
        session.input = "revisa el lote 133 y dime".into();
        session.input_cursor = 10;
        session
            .pending_images
            .push(ImageAttachment::from_path("/tmp/captura.png"));
        session.collapsed_pastes.push(CollapsedPaste {
            label: "[Pegado 120 líneas]".into(),
            text: "línea\n".repeat(120),
        });
        app
    }

    /// What the newest toast says, so a notice is checked as the person reads
    /// it instead of by the key it came from.
    fn newest_toast(app: &App) -> String {
        app.toasts
            .iter()
            .last()
            .map(|toast| toast.body.clone())
            .unwrap_or_default()
    }

    fn help_modal() -> crate::tui::modals::HelpModal {
        crate::tui::modals::HelpModal {
            all: Vec::new(),
            filtered_indices: Vec::new(),
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            detail_open: false,
            pending_run: None,
        }
    }

    #[test]
    fn ctrl_s_parks_the_whole_message_and_empties_the_box() {
        let mut app = app_with_a_half_written_message();

        assert!(app.stash_or_restore_input(), "the key did nothing");

        let session = app.active_session().unwrap();
        assert_eq!(session.input, "", "the box is empty for the next thought");
        assert_eq!(session.input_cursor, 0, "the cursor left with the text");
        assert!(session.pending_images.is_empty(), "the picture went with it");
        assert!(
            session.collapsed_pastes.is_empty(),
            "the chip went with the text it stands for"
        );
        let parked = session.stashed_draft.as_ref().expect("nothing was parked");
        assert_eq!(parked.input, "revisa el lote 133 y dime");
        assert_eq!(parked.input_cursor, 10, "the cursor is kept where it was");
        assert_eq!(parked.pending_images.len(), 1);
        assert_eq!(parked.collapsed_pastes.len(), 1);
    }

    #[test]
    fn ctrl_s_on_an_empty_box_brings_the_message_back_where_it_was() {
        let mut app = app_with_a_half_written_message();
        app.stash_or_restore_input();

        assert!(app.stash_or_restore_input(), "the second press did nothing");

        let session = app.active_session().unwrap();
        assert_eq!(session.input, "revisa el lote 133 y dime");
        assert_eq!(session.input_cursor, 10, "the cursor came back home");
        assert_eq!(session.pending_images.len(), 1, "the picture came back");
        assert_eq!(
            session.collapsed_pastes.len(),
            1,
            "the chip is a chip again, with its text"
        );
        assert!(
            session.stashed_draft.is_none(),
            "the slot is free once it has been emptied"
        );
    }

    #[test]
    fn a_second_park_replaces_the_first_and_says_so() {
        let mut app = app_with_a_half_written_message();
        app.stash_or_restore_input();
        app.active_session_mut().unwrap().input = "otra cosa".into();
        app.active_session_mut().unwrap().input_cursor = 9;

        assert!(app.stash_or_restore_input());

        let session = app.active_session().unwrap();
        assert_eq!(
            session.stashed_draft.as_ref().map(|p| p.input.as_str()),
            Some("otra cosa"),
            "one slot: the newest message is the one parked"
        );
        let said = newest_toast(&app);
        assert!(
            said.contains("sustitu"),
            "the person is told the earlier one was replaced, not left guessing: {said:?}"
        );
    }

    #[test]
    fn ctrl_s_with_nothing_anywhere_says_what_the_key_is_for() {
        let mut app = App::default();

        assert!(app.stash_or_restore_input(), "the key answered nothing");

        assert!(app.active_session().unwrap().input.is_empty());
        assert!(app.active_session().unwrap().stashed_draft.is_none());
        let said = newest_toast(&app);
        assert!(
            said.to_lowercase().contains("ctrl+s"),
            "the notice names the key that has nothing to do: {said:?}"
        );
    }

    #[test]
    fn a_parked_message_belongs_to_its_own_session() {
        let mut app = app_with_a_half_written_message();
        app.stash_or_restore_input();
        let first = app.active_session_id.clone().unwrap();
        app.sessions.insert(
            "another".into(),
            session_state::TuiSessionState::new("another".into()),
        );
        app.active_session_id = Some("another".into());

        assert!(
            !app.bring_the_stash_back(),
            "another session had nothing parked, and cannot take this one's"
        );

        app.active_session_id = Some(first);
        assert!(app.bring_the_stash_back(), "the first session still has it");
        assert_eq!(
            app.active_session().unwrap().input,
            "revisa el lote 133 y dime"
        );
    }

    #[test]
    fn a_modal_in_front_keeps_the_key_for_itself() {
        let mut app = app_with_a_half_written_message();
        app.modal = Some(crate::tui::modals::AppModal::Help(help_modal()));

        assert!(
            !app.stash_or_restore_input(),
            "a form's field is not the composer: nothing may be parked behind a modal"
        );
        assert_eq!(
            app.active_session().unwrap().input,
            "revisa el lote 133 y dime",
            "the text is still in the box"
        );
    }

    #[test]
    fn the_notices_and_the_mark_speak_both_languages() {
        for (lang, saved, replaced, empty, mark) in [
            (
                lang_es(),
                "aparcado",
                "sustituido",
                "Ctrl+S",
                "aparcado",
            ),
            (lang_en(), "parked", "replaced", "Ctrl+S", "parked"),
        ] {
            for (key, needle) in [
                ("stash-saved", saved),
                ("stash-replaced", replaced),
                ("stash-nothing-to-park", empty),
                ("input-stash-mark", mark),
            ] {
                let text = i18n::t_simple(&lang, key).to_string();
                assert!(
                    text.to_lowercase().contains(&needle.to_lowercase()),
                    "{key} for {lang:?} does not say «{needle}»: {text:?}"
                );
            }
        }
        assert_ne!(
            i18n::t_simple(&lang_es(), "stash-saved").to_string(),
            i18n::t_simple(&lang_en(), "stash-saved").to_string(),
            "one language at a time"
        );
    }

    /// The send path is the whole point: what was parked comes back by itself
    /// the moment the other message leaves.
    #[tokio::test]
    async fn the_parked_message_returns_when_another_one_is_sent() {
        let mut app = app_with_a_half_written_message();
        app.stash_or_restore_input();
        app.active_session_mut().unwrap().input = "pues ahora otra cosa".into();
        app.active_session_mut().unwrap().input_cursor = 21;

        app.handle_submit_kind(SubmitKind::Typed).await;

        let session = app.active_session().unwrap();
        assert_eq!(
            session.messages.len(),
            1,
            "the message that was typed is the one that left"
        );
        assert_eq!(session.messages[0].content, "pues ahora otra cosa");
        assert_eq!(
            session.input, "revisa el lote 133 y dime",
            "the parked message came back on its own"
        );
        assert_eq!(session.input_cursor, 10, "with the cursor where it was");
        assert_eq!(session.pending_images.len(), 1);
        assert!(session.stashed_draft.is_none());
    }

    /// The other half of the same story: a message written while the agent
    /// works waits in the queue, and it still counts as sent.
    #[tokio::test]
    async fn a_message_that_waits_in_the_queue_also_brings_the_stash_back() {
        let mut app = app_with_a_half_written_message();
        app.stash_or_restore_input();
        app.status = AppStatus::Generating;
        let session = app.active_session_mut().unwrap();
        session.is_agent_running = true;
        session.input = "mientras trabajas".into();
        session.input_cursor = 17;

        app.handle_submit_kind(SubmitKind::Typed).await;

        assert!(
            !app.command_queue().is_empty(),
            "the message waited its turn instead of leaving"
        );
        let session = app.active_session().unwrap();
        assert_eq!(session.input, "revisa el lote 133 y dime");
        assert_eq!(session.input_cursor, 10, "with the cursor where it was");
    }

    #[test]
    fn a_box_that_already_has_something_keeps_the_stash_parked() {
        let mut app = app_with_a_half_written_message();
        app.stash_or_restore_input();
        app.active_session_mut().unwrap().input = "algo que no es mío".into();

        assert!(
            !app.bring_the_stash_back(),
            "two messages glued together is worse than one that waits"
        );
        let session = app.active_session().unwrap();
        assert_eq!(session.input, "algo que no es mío", "the box is untouched");
        assert!(
            session.stashed_draft.is_some(),
            "and the parked message is still parked"
        );
    }

    /// Enter on an empty box sends nothing, so it may not quietly refill the
    /// box either: that would make the parked message impossible to keep.
    #[tokio::test]
    async fn an_empty_box_is_not_a_send_and_keeps_the_stash_parked() {
        let mut app = app_with_a_half_written_message();
        app.stash_or_restore_input();

        app.handle_submit_kind(SubmitKind::Typed).await;

        let session = app.active_session().unwrap();
        assert!(session.messages.is_empty());
        assert!(session.input.is_empty(), "nothing came back by itself");
        assert!(
            session.stashed_draft.is_some(),
            "the slot is still waiting for a real send"
        );
    }
}
