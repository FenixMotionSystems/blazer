//! Closing the modal in front: one path for every key that closes one.
//!
//! The chain used to live inline in the run loop's Esc arm, which made Esc the
//! only key that could close a modal. `q` closes the ones whose row in
//! [`crate::tui::modals::keys`] says a letter is not text, and it has to mean
//! exactly what Esc means — including the steps that are not a close at all:
//! dropping a rename, backing out of the rewind's question, dismissing the
//! provider's API-key step, restoring a previewed theme.

use super::*;
use crate::tui::modals::AppModal;

impl App {
    /// Close the modal in front, one step at a time.
    pub(super) fn close_modal_from_the_key(&mut self) {
        // A paid generation's card is not closed from here. The click outside
        // it — the one that takes the person back to the terminal — used to
        // drop it through this path without an answer, leaving the call in
        // front of the plain permission window. Only the card's own Enter and
        // Esc answer it; the request stays queued either way.
        if matches!(self.modal, Some(AppModal::GenerationApproval(_))) {
            tracing::info!(
                target: "blazer::generation",
                "generation card ignored a close request (key or click outside); it stays open"
            );
            return;
        }
        // The model picker's effort step is a page of that selector, not a
        // screen of its own: Esc goes back to the model list with the model
        // already applied, and only the next Esc closes the picker (lote 191,
        // decision 7).
        if let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() {
            if modal.effort.take().is_some() {
                modal.scroll = 0;
                return;
            }
        }
        // Check if ProviderPicker has api_key_step open (dismiss step only)
        let was_api_step =
            if let Some(AppModal::ProviderPicker(m)) = self.modal.as_mut() {
                m.api_key_step.take().is_some()
            } else {
                false
            };
        if was_api_step {
            // Step closed, modal stays open
        } else if self.session_picker_cancel_rename() {
            // A title being typed: Esc drops it and
            // leaves the picker open.
        } else if self.cancel_rewind_picker() {
            // Revert picker handled Esc (back out of confirm or close)
        } else if self.cancel_remote_prompt() {
            // The remote control's question closed; the
            // orders it stands for still answer it.
        } else if self.cancel_peer_held() {
            // A message from another machine: closes and keeps waiting.
        } else if self.cancel_tools_modal() {
        } else if let Some(AppModal::SwarmSpawnApproval(m)) = self.modal.clone() {
            let tool_id = m.tool_id.clone();
            let session_id = m.session_id.clone();
            self.modal = None;
            if let Some(s) = self.sessions.get(&session_id) {
                if let Some(tx) = &s.agent_host_tx {
                    let _ = tx.send(HostMessage::RejectTool {
                        tool_id,
                        reason: None,
                    });
                }
            }
        } else if self.agent_delete_cancel() {
            // delete-confirm Esc → back to list, modal stays open
        } else if self.cancel_theme_picker() {
            // theme picker Esc → original theme restored
        } else if self.sync_modal_close_bind_picker() {
            // Bind-memory picker Esc → back to Target screen
        } else if matches!(self.modal, Some(AppModal::Help(_))) {
            if !self.close_help_detail() {
                self.modal = None;
            }
        } else if self.return_to_task_models_from_picker() {
            // Esc on a picker borrowed by /models:
            // one step back, choosing nothing.
        } else if self.agent_new_clear_filter() {
            // Esc with something typed in a
            // profile selector: the filter
            // goes, the form stays.
        } else if self.handle_task_models_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        )) {
            // TaskModels Esc: save and close. The step this method takes IS the
            // Esc step, whichever key called it, so the key it hands on is an
            // Esc.
        } else {
            self.close_modal();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::modals::keys::closes_modal;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn reading_screen() -> AppModal {
        AppModal::ImagePreview("/tmp/captura.png".into())
    }

    /// The body used to be inline in Esc's arm of the run loop; pulled out, it
    /// must still close the modal it is given.
    #[test]
    fn it_still_closes_a_plain_screen() {
        let mut app = App::default();
        app.modal = Some(reading_screen());
        app.close_modal_from_the_key();
        assert!(app.modal.is_none(), "the close is the close");
    }

    /// Esc and `q` are the same key to a screen with no field: the table says
    /// so, and both take this one path — which is what «iguales en todos»
    /// means.
    #[test]
    fn esc_and_q_are_the_same_close_on_a_screen_with_no_field() {
        for code in [KeyCode::Esc, KeyCode::Char('q')] {
            let mut app = App::default();
            app.modal = Some(reading_screen());
            let key = KeyEvent::new(code, KeyModifiers::NONE);

            assert!(
                closes_modal(app.modal.as_ref().unwrap(), &key),
                "{code:?} must be a close for a screen with no field"
            );
            app.close_modal_from_the_key();
            assert!(app.modal.is_none(), "{code:?} closed it");
        }
    }
}
