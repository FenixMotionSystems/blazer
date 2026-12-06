//! One table per modal: what closes it, what pages it and what chooses in it.
//!
//! The keys of a modal used to be decided by three parallel chains in
//! `run_loop` — one for Esc, one for Enter, one for characters — and each chain
//! knew some modals and not others. That is how `q` came to close the cost
//! screen and nothing else, how the ChatGPT tab's four letters were dead, and
//! how a character with no owner fell into the chat behind the modal (audit of
//! 03-12).
//!
//! Here the answer lives once, per modal, as data: an exhaustive `match` means
//! a new modal does not compile until somebody says what its keys are, and the
//! tests below hold the two promises that can be checked without a terminal.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::AppModal;

/// What a modal answers before the composer sees the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModalKeys {
    /// `q` closes it, exactly as Esc does.
    ///
    /// False for every modal that has a field where a letter is text (a filter
    /// box, a form, a secret): typing «q» in a search cannot also mean «close».
    pub q_closes: bool,
    /// Enter chooses in it: confirm, open, run the row under the cursor.
    ///
    /// False for the screens that only read, and for the ones that take Enter
    /// from their own key handler before the modal chain sees it.
    pub enter_chooses: bool,
    /// PgUp and PgDn move its body.
    pub pages: bool,
}

impl ModalKeys {
    /// A list with a filter box: letters are the filter, Enter chooses.
    const fn filtered() -> Self {
        Self {
            q_closes: false,
            enter_chooses: true,
            pages: true,
        }
    }

    /// A form whose fields take letters, Enter saves or advances.
    const fn form() -> Self {
        Self {
            q_closes: false,
            enter_chooses: true,
            pages: true,
        }
    }
}

/// The table. One arm per modal; there is no wildcard on purpose, so a new
/// modal does not compile until somebody says what its keys are.
pub fn modal_keys(modal: &AppModal) -> ModalKeys {
    match modal {
        // The pickers: a filter box each, so `q` is a letter.
        AppModal::ModelPicker(_)
        | AppModal::EffortPicker(_)
        | AppModal::ProviderPicker(_)
        | AppModal::SessionPicker(_)
        | AppModal::McpActionPicker(_)
        | AppModal::McpRegistryPicker(_)
        | AppModal::ThemePicker(_)
        | AppModal::Help(_)
        | AppModal::AgentsList(_) => ModalKeys::filtered(),
        // The forms: letters go into fields.
        AppModal::ProviderCustom(_)
        | AppModal::AgentNew(_)
        | AppModal::TaskModels(_)
        | AppModal::GenerationTiers(_)
        | AppModal::Sync(_)
        | AppModal::KeyEntry(_)
        // The generation card takes every key from its own handler and its
        // prompt is editable text: `q` is a character there, never «close».
        | AppModal::GenerationApproval(_) => ModalKeys::form(),
        // Reading screens with a list or a question: `q` and Esc both leave,
        // and Enter answers.
        AppModal::ImagePreview(_)
        | AppModal::SwarmSpawnApproval(_)
        | AppModal::RewindPicker(_)
        | AppModal::Tools(_)
        | AppModal::RemotePrompt(_)
        // The held message: two rows, no field, and Esc leaves it waiting.
        | AppModal::PeerHeld(_)
        // Answers y/n and nothing else; `q` is not one of them, so it leaves
        // the dialog the same way Esc does.
        | AppModal::AgentDeleteConfirm { .. }
        // `r`, `d`, `c` and `o` are its letters; `q` is free.
        | AppModal::ChatGpt(_) => ModalKeys {
            q_closes: true,
            enter_chooses: true,
            pages: true,
        },
        // Screens that only read: `q` closes, Enter has nothing to choose.
        AppModal::Tool(_) | AppModal::Status(_) | AppModal::Cost(_) => ModalKeys {
            q_closes: true,
            enter_chooses: false,
            pages: true,
        },
    }
}

/// Whether this key is the modal's own «close», before any other meaning.
///
/// Esc always is; `q` only where the table says a letter is not text, and only
/// without Ctrl or Alt, so Ctrl+Q and Alt+Q keep whatever they mean elsewhere.
pub fn closes_modal(modal: &AppModal, key: &KeyEvent) -> bool {
    let keys = modal_keys(modal);
    match key.code {
        KeyCode::Esc => true,
        KeyCode::Char('q') | KeyCode::Char('Q')
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            keys.q_closes
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app_key_entry::KeyEntryModal;
    use crate::tui::app_rewind_picker::RewindPickerModal;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// One reading screen and one form: the two halves of the table.
    fn reading_and_a_form() -> (AppModal, AppModal) {
        let reading = AppModal::RewindPicker(RewindPickerModal {
            entries: Vec::new(),
            selected: 0,
            confirming: None,
            scope: 0,
        });
        let form = AppModal::KeyEntry(KeyEntryModal::new("openai"));
        (reading, form)
    }

    /// Esc leaves every modal, without exception: it is the one key every
    /// reference agrees on, and a modal that needed a step back (a rename, a
    /// borrowed picker) handles that inside its own close.
    #[test]
    fn escape_closes_a_reading_screen_and_a_form_alike() {
        let (reading, form) = reading_and_a_form();
        for modal in [reading, form] {
            assert!(
                closes_modal(&modal, &press(KeyCode::Esc)),
                "Esc must reach {:?}",
                std::mem::discriminant(&modal)
            );
        }
    }

    /// A letter is text in a field, so `q` closes only the screens where it
    /// cannot be typed into.
    #[test]
    fn q_closes_the_screens_with_no_field_and_is_a_letter_everywhere_else() {
        let (reading, form) = reading_and_a_form();
        assert!(
            modal_keys(&reading).q_closes,
            "a screen with no field can answer q"
        );
        assert!(
            closes_modal(&reading, &press(KeyCode::Char('q'))),
            "q closes the reading screen"
        );
        assert!(
            !closes_modal(&form, &press(KeyCode::Char('q'))),
            "in a secret field q is part of the key being typed"
        );
    }

    /// Only the bare key: Ctrl+Q and Alt+Q are somebody else's.
    #[test]
    fn a_modified_q_never_closes() {
        let (reading, _) = reading_and_a_form();
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            let key = KeyEvent::new(KeyCode::Char('q'), modifiers);
            assert!(
                !closes_modal(&reading, &key),
                "{modifiers:?}+q is not the modal's close"
            );
        }
        let shift = KeyEvent::new(KeyCode::Char('Q'), KeyModifiers::SHIFT);
        assert!(closes_modal(&reading, &shift), "Q is the same key");
    }
}
