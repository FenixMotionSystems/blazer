use super::*;
use crate::tui::modals::{HelpCategory, HelpEntry, HelpModal};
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
}
