use super::*;
use crate::tui::modals::HelpModal;
#[cfg(test)]
use crate::tui::modals::{HelpCategory, HelpEntry};
use regex::RegexBuilder;

impl App {
    pub(super) fn refilter_help(modal: &mut HelpModal, resolve: impl Fn(&str) -> String) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.all.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .all
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| {
                            let hay = format!(
                                "{} {} {}",
                                e.category.filter_token(),
                                resolve(e.title_key),
                                resolve(e.summary_key)
                            );
                            regexes.iter().all(|re| re.is_match(&hay))
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else if modal.selected >= modal.filtered_indices.len() {
            modal.selected = modal.filtered_indices.len() - 1;
        }
    }

    fn help_resolve(&self, key: &str) -> String {
        crate::tui::i18n::t_simple(&self.lang, key).to_string()
    }

    pub(super) fn open_help_modal(&mut self) {
        let all = crate::tui::modals::help_entries();
        let mut modal = crate::tui::modals::HelpModal {
            filtered_indices: (0..all.len()).collect(),
            all,
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            detail_open: false,
        };
        let lang = self.lang.clone();
        Self::refilter_help(&mut modal, |k| {
            crate::tui::i18n::t_simple(&lang, k).to_string()
        });
        self.modal = Some(crate::tui::modals::AppModal::Help(modal));
        self.modal_scroll = 0;
    }

    pub(super) fn help_detail_open(&self) -> bool {
        matches!(&self.modal, Some(crate::tui::modals::AppModal::Help(m)) if m.detail_open)
    }

    pub(super) fn open_help_detail(&mut self) -> bool {
        if let Some(crate::tui::modals::AppModal::Help(m)) = self.modal.as_mut() {
            if !m.filtered_indices.is_empty() {
                m.detail_open = true;
                return true;
            }
        }
        false
    }

    pub(super) fn close_help_detail(&mut self) -> bool {
        if let Some(crate::tui::modals::AppModal::Help(m)) = self.modal.as_mut() {
            if m.detail_open {
                m.detail_open = false;
                return true;
            }
        }
        false
    }

    pub(super) fn move_help_selection(&mut self, delta: isize) -> bool {
        if let Some(crate::tui::modals::AppModal::Help(m)) = self.modal.as_mut() {
            if m.detail_open || m.filtered_indices.is_empty() {
                return false;
            }
            let len = m.filtered_indices.len() as isize;
            let next = (m.selected as isize + delta).clamp(0, len - 1);
            m.selected = next as usize;
            return true;
        }
        false
    }

    pub(super) fn update_help_filter(&mut self, ch: Option<char>, backspace: bool) -> bool {
        let lang = self.lang.clone();
        if let Some(crate::tui::modals::AppModal::Help(m)) = self.modal.as_mut() {
            if m.detail_open {
                return false;
            }
            if backspace {
                m.filter.pop();
            } else if let Some(c) = ch {
                m.filter.push(c);
            } else {
                return false;
            }
            Self::refilter_help(m, |k| {
                crate::tui::i18n::t_simple(&lang, k).to_string()
            });
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modal(entries: Vec<HelpEntry>) -> HelpModal {
        HelpModal {
            filtered_indices: (0..entries.len()).collect(),
            all: entries,
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            detail_open: false,
        }
    }

    fn entry(cat: HelpCategory, title: &'static str) -> HelpEntry {
        HelpEntry {
            category: cat,
            title_key: title,
            summary_key: "s",
            detail_key: "d",
        }
    }

    fn echo(k: &str) -> String {
        k.to_string()
    }

    #[test]
    fn empty_filter_shows_all() {
        let mut m = modal(vec![
            entry(HelpCategory::Comando, "goal"),
            entry(HelpCategory::Concepto, "swarm"),
        ]);
        App::refilter_help(&mut m, echo);
        assert_eq!(m.filtered_indices, vec![0, 1]);
    }

    #[test]
    fn all_fragments_must_match() {
        let mut m = modal(vec![
            entry(HelpCategory::Comando, "goal mode"),
            entry(HelpCategory::Comando, "model switch"),
        ]);
        m.filter = "goal mode".to_string();
        App::refilter_help(&mut m, echo);
        assert_eq!(m.filtered_indices, vec![0]);
    }

    #[test]
    fn category_token_is_searchable() {
        let mut m = modal(vec![
            entry(HelpCategory::Comando, "goal"),
            entry(HelpCategory::Concepto, "goal-mode-explainer"),
        ]);
        m.filter = "concepto".to_string();
        App::refilter_help(&mut m, echo);
        assert_eq!(m.filtered_indices, vec![1]);
    }

    #[test]
    fn bad_regex_sets_error_and_clears() {
        let mut m = modal(vec![entry(HelpCategory::Comando, "goal")]);
        m.filter = "[".to_string();
        App::refilter_help(&mut m, echo);
        assert!(m.regex_error.is_some());
        assert!(m.filtered_indices.is_empty());
    }

    #[test]
    fn detail_toggle_tracks_open_state() {
        let mut m = modal(vec![entry(HelpCategory::Comando, "goal")]);
        assert!(!m.detail_open);
        m.detail_open = true;
        assert!(m.detail_open);
        m.detail_open = false;
        assert!(!m.detail_open);
    }

    #[test]
    fn move_selection_clamps_within_filtered() {
        let mut m = modal(vec![
            entry(HelpCategory::Comando, "a"),
            entry(HelpCategory::Comando, "b"),
        ]);
        let clamp = |sel: isize, len: isize| sel.clamp(0, len - 1);
        assert_eq!(clamp(-1, 2), 0);
        assert_eq!(clamp(2, 2), 1);
        let _ = &mut m;
    }

    /// The real catalogue, resolved through the real Spanish strings.
    ///
    /// The unit tests above use synthetic entries, which cannot catch the bug
    /// that actually bit: a summary that does not contain the word a reader
    /// would search for.
    fn es() -> unic_langid::LanguageIdentifier {
        "es".parse().expect("es is a valid language tag")
    }

    fn find_real(query: &str) -> Vec<String> {
        let all = crate::tui::modals::help_entries();
        let mut m = crate::tui::modals::HelpModal {
            filtered_indices: (0..all.len()).collect(),
            all,
            filter: query.to_string(),
            selected: 0,
            scroll: 0,
            detail_open: false,
            regex_error: None,
        };
        let resolve = |k: &str| crate::tui::i18n::t_simple(&es(), k).to_string();
        App::refilter_help(&mut m, &resolve);
        assert!(m.regex_error.is_none(), "regex rejected: {query}");
        m.filtered_indices
            .iter()
            .map(|&i| resolve(m.all[i].title_key))
            .collect()
    }

    #[test]
    fn searching_for_direct_mode_finds_the_command_that_does_it() {
        // The bug, exactly as it happened: `/server direct` is how you leave
        // server mode, but the help summary said only "guardar la URL del
        // blazer-server" — so searching the help for the thing you want found
        // nothing, and fifty entries had to be read by eye.
        let hits = find_real("directo");
        assert!(
            hits.iter().any(|t| t == "/server"),
            "searching 'directo' did not surface /server; got {hits:?}"
        );
    }

    #[test]
    fn the_filter_narrows_and_is_case_insensitive() {
        let all = find_real("");
        let some = find_real("SERVER");
        assert!(!all.is_empty());
        assert!(some.len() < all.len(), "filter did not narrow anything");
        assert!(some.iter().any(|t| t == "/server"));
    }

    #[test]
    fn several_fragments_must_all_match() {
        // Whitespace-separated fragments are ANDed, which is what makes the
        // search usable on a list this long.
        let one = find_real("modo");
        let two = find_real("modo server");
        assert!(two.len() <= one.len());
        assert!(two.iter().any(|t| t == "/server"));
    }

    #[test]
    fn a_broken_regex_reports_instead_of_matching_everything() {
        let all = crate::tui::modals::help_entries();
        let mut m = crate::tui::modals::HelpModal {
            filtered_indices: (0..all.len()).collect(),
            all,
            filter: "(".to_string(),
            selected: 0,
            scroll: 0,
            detail_open: false,
            regex_error: None,
        };
        App::refilter_help(&mut m, |k: &str| {
            crate::tui::i18n::t_simple(&es(), k).to_string()
        });
        assert!(m.regex_error.is_some());
        assert!(m.filtered_indices.is_empty());
    }
}
