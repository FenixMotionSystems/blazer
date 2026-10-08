//! The part every filterable list in the TUI has in common: a text box above a
//! list. Each picker (providers, models, effort, sessions, MCP, themes) used to
//! carry its own copy of "push or pop a character, re-filter, clamp the
//! selection", and the copies drifted:
//!
//! * the provider picker kept its old scroll offset after a re-filter, so
//!   typing "xiaomi" showed only the LAST match with the others scrolled out of
//!   sight above (Javiju, 2026-10-03);
//! * Ctrl+Backspace deleted a word in the session picker, one letter at a time
//!   in the model picker, and nothing at all in the provider picker.
//!
//! One implementation of each, here, so the next fix lands everywhere.

use super::text_utils::{delete_range, previous_word_boundary};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FilterEdit {
    Push(char),
    Backspace,
    /// Ctrl+Backspace / Ctrl+Delete: the last word.
    DeleteWord,
}

impl FilterEdit {
    /// The `(push, backspace)` pair every picker's key handler already passes.
    pub(super) fn from_keys(push: Option<char>, backspace: bool) -> Option<Self> {
        match (push, backspace) {
            (Some(ch), _) => Some(Self::Push(ch)),
            (None, true) => Some(Self::Backspace),
            (None, false) => None,
        }
    }
}

/// Apply `edit` to the filter text. `true` when the text changed, so the caller
/// knows whether to re-filter at all.
pub(super) fn edit_filter(filter: &mut String, edit: FilterEdit) -> bool {
    match edit {
        FilterEdit::Push(ch) => {
            filter.push(ch);
            true
        }
        FilterEdit::Backspace => filter.pop().is_some(),
        FilterEdit::DeleteWord => {
            if filter.is_empty() {
                return false;
            }
            let end = filter.len();
            let start = previous_word_boundary(filter, end);
            // A boundary that did not move would make the key do nothing at
            // all; fall back to a single character so it always bites.
            if start >= end {
                filter.pop();
            } else {
                delete_range(filter, start, end);
            }
            true
        }
    }
}

/// After the filter text changed: highlight the first match and show the list
/// from the top. Keeping the old position is what hid results — a shorter list
/// with the old scroll offset starts partway down it.
pub(super) fn show_first_match(selected: &mut usize, scroll: &mut usize) {
    *selected = 0;
    *scroll = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_backspace_edit_the_text() {
        let mut f = String::new();
        assert!(edit_filter(&mut f, FilterEdit::Push('a')));
        assert!(edit_filter(&mut f, FilterEdit::Push('b')));
        assert_eq!(f, "ab");
        assert!(edit_filter(&mut f, FilterEdit::Backspace));
        assert_eq!(f, "a");
    }

    #[test]
    fn backspace_on_an_empty_filter_changes_nothing() {
        let mut f = String::new();
        assert!(!edit_filter(&mut f, FilterEdit::Backspace));
        assert!(!edit_filter(&mut f, FilterEdit::DeleteWord));
    }

    #[test]
    fn deleting_a_word_takes_the_last_word_only() {
        let mut f = "xiaomi token plan".to_string();
        assert!(edit_filter(&mut f, FilterEdit::DeleteWord));
        assert_eq!(f, "xiaomi token ");
        assert!(edit_filter(&mut f, FilterEdit::DeleteWord));
        assert_eq!(f, "xiaomi ");
    }

    #[test]
    fn deleting_a_word_in_a_single_word_empties_the_box() {
        let mut f = "xiaomi".to_string();
        edit_filter(&mut f, FilterEdit::DeleteWord);
        assert_eq!(f, "");
    }

    #[test]
    fn accented_text_is_cut_on_character_boundaries() {
        let mut f = "suscripción añadida".to_string();
        edit_filter(&mut f, FilterEdit::DeleteWord);
        assert_eq!(f, "suscripción ");
    }

    #[test]
    fn the_key_pair_the_handlers_pass_maps_to_one_edit() {
        assert_eq!(
            FilterEdit::from_keys(Some('x'), false),
            Some(FilterEdit::Push('x'))
        );
        assert_eq!(
            FilterEdit::from_keys(None, true),
            Some(FilterEdit::Backspace)
        );
        assert_eq!(FilterEdit::from_keys(None, false), None);
    }

    #[test]
    fn a_changed_filter_goes_back_to_the_top() {
        let (mut selected, mut scroll) = (50usize, 45usize);
        show_first_match(&mut selected, &mut scroll);
        assert_eq!((selected, scroll), (0, 0));
    }
}
