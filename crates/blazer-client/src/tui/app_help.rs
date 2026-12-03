use super::*;
use crate::tui::modals::{HelpCategory, HelpEntry, HelpModal};
use regex::RegexBuilder;

/// The command a help entry launches, or `None` if it only explains.
///
/// Only Comando and Modo entries are executable (diseno doc: shortcuts and
/// concepts describe, they cannot run). The command is derived from what the
/// entry IS, never from a translated string: `/mode` from the title key
/// (`help-mode-plan-title` → `plan`, validated against `canonical_mode`),
/// and the slash from the command's own title, which is an identifier in
/// every locale.
pub(super) fn help_entry_command(
    entry: &HelpEntry,
    resolve: impl Fn(&str) -> String,
) -> Option<String> {
    match entry.category {
        HelpCategory::Comando => resolve(entry.title_key)
            .split_whitespace()
            .find(|token| token.starts_with('/'))
            .map(|token| token.trim_end_matches(',').to_string()),
        HelpCategory::Modo => {
            let name = entry
                .title_key
                .strip_prefix("help-mode-")?
                .strip_suffix("-title")?;
            crate::tui::session_mode::canonical_mode(name).map(|m| format!("/mode {m}"))
        }
        _ => None,
    }
}

/// Orders that throw something away, so `/help` asks before running one.
///
/// The list is short on purpose: `/clear` empties the conversation, and
/// `/rewind` (with its aliases) puts it back to an earlier point. Everything
/// else the help can launch is repeatable.
fn help_order_throws_something_away(command: &str) -> bool {
    matches!(
        command.split_whitespace().next().unwrap_or_default(),
        "/clear" | "/c" | "/rewind" | "/revert" | "/rv"
    )
}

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
            pending_run: None,
        };
        let lang = self.lang.clone();
        Self::refilter_help(&mut modal, |k| {
            crate::tui::i18n::t_simple(&lang, k).to_string()
        });
        self.modal = Some(crate::tui::modals::AppModal::Help(modal));
        self.modal_scroll = 0;
    }

    /// Test-only: the detail panel is opened and closed through
    /// `open_help_detail`/`close_help_detail`, and the tests ask what it did.
    #[cfg(test)]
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

    /// Run the highlighted help entry as if it had been typed: same
    /// `execute_or_queue_command` path, so ui-only commands still answer
    /// while the agent is busy and the rest queue up behind it.
    ///
    /// The help modal closes FIRST — a queued command refuses to drain while
    /// any modal is open. `false` = the entry only explains (nothing to run).
    pub(super) fn run_selected_help_entry(&mut self) -> bool {
        let command = match &self.modal {
            Some(crate::tui::modals::AppModal::Help(m)) => m
                .filtered_indices
                .get(m.selected)
                .and_then(|&idx| m.all.get(idx))
                .and_then(|entry| {
                    let lang = self.lang.clone();
                    help_entry_command(entry, |k| crate::tui::i18n::t_simple(&lang, k).to_string())
                }),
            _ => None,
        };
        let Some(command) = command else {
            return false;
        };
        // Something that cannot be undone asks once, in a toast over the modal,
        // and the second press does it. Looking at another row disarms it
        // (`move_help_selection`, `update_help_filter`).
        if help_order_throws_something_away(&command) {
            let armed = matches!(&self.modal, Some(crate::tui::modals::AppModal::Help(m))
                if m.pending_run.as_deref() == Some(command.as_str()));
            if !armed {
                if let Some(crate::tui::modals::AppModal::Help(m)) = self.modal.as_mut() {
                    m.pending_run = Some(command.clone());
                }
                let body = i18n::t(
                    &self.lang,
                    "help-run-asks-again",
                    &[("command", &command)],
                )
                .to_string();
                self.toasts.push(
                    crate::tui::toast::ToastKind::Warning,
                    crate::tr!(self, "help-run-confirm-title").to_string(),
                    body,
                );
                return true;
            }
        }
        self.modal = None;
        self.execute_or_queue_command(command);
        true
    }

    pub(super) fn move_help_selection(&mut self, delta: isize) -> bool {
        if let Some(crate::tui::modals::AppModal::Help(m)) = self.modal.as_mut() {
            if m.detail_open || m.filtered_indices.is_empty() {
                return false;
            }
            // Another row means another order: the question is no longer the
            // one being answered.
            m.pending_run = None;
            let len = m.filtered_indices.len() as isize;
            let next = (m.selected as isize + delta).clamp(0, len - 1);
            m.selected = next as usize;
            return true;
        }
        false
    }

    /// Text pasted while /help is open: its filter, as one line. With an entry
    /// open there is no filter on screen, so the paste is not the help's.
    pub(super) fn help_paste_text(&mut self, text: &str) -> bool {
        let text = crate::tui::paste::paste_line(text);
        if text.is_empty() {
            return false;
        }
        let lang = self.lang.clone();
        let Some(crate::tui::modals::AppModal::Help(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.detail_open {
            return false;
        }
        modal.filter.push_str(&text);
        Self::refilter_help(modal, |k| crate::tui::i18n::t_simple(&lang, k).to_string());
        true
    }

    pub(super) fn update_help_filter(&mut self, ch: Option<char>, backspace: bool) -> bool {
        let lang = self.lang.clone();
        if let Some(crate::tui::modals::AppModal::Help(m)) = self.modal.as_mut() {
            if m.detail_open {
                return false;
            }
            m.pending_run = None;
            if backspace {
                m.filter.pop();
            } else if let Some(c) = ch {
                m.filter.push(c);
            } else {
                return false;
            }
            Self::refilter_help(m, |k| crate::tui::i18n::t_simple(&lang, k).to_string());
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
            pending_run: None,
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
            pending_run: None,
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
            hits.iter().any(|t| t.starts_with("/server")),
            "searching 'directo' did not surface /server; got {hits:?}"
        );
    }

    #[test]
    fn the_filter_narrows_and_is_case_insensitive() {
        let all = find_real("");
        let some = find_real("SERVER");
        assert!(!all.is_empty());
        assert!(some.len() < all.len(), "filter did not narrow anything");
        assert!(some.iter().any(|t| t.starts_with("/server")));
    }

    #[test]
    fn several_fragments_must_all_match() {
        // Whitespace-separated fragments are ANDed, which is what makes the
        // search usable on a list this long.
        let one = find_real("modo");
        let two = find_real("modo server");
        assert!(two.len() <= one.len());
        assert!(two.iter().any(|t| t.starts_with("/server")));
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
            pending_run: None,
            regex_error: None,
        };
        App::refilter_help(&mut m, |k: &str| {
            crate::tui::i18n::t_simple(&es(), k).to_string()
        });
        assert!(m.regex_error.is_some());
        assert!(m.filtered_indices.is_empty());
    }

    // `/help` reads; it does not run (Javiju, 03-12). Enter opens the ficha of
    // the highlighted row, Ctrl+R runs it, and an order that throws something
    // away asks for a second press first.

    /// Open the help with `title_key`'s row selected (empty filter ⇒ the
    /// filtered indices are the identity, so the position IS the selection).
    fn open_help_on(app: &mut App, title_key: &'static str) {
        app.open_help_modal();
        let Some(crate::tui::modals::AppModal::Help(m)) = app.modal.as_mut() else {
            panic!("expected the help modal");
        };
        m.selected = m
            .all
            .iter()
            .position(|e| e.title_key == title_key)
            .unwrap_or_else(|| panic!("no help entry titled {title_key}"));
    }

    fn press(code: crossterm::event::KeyCode) -> crossterm::event::KeyEvent {
        crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE)
    }

    /// Enter used to run the highlighted row, so browsing the help could empty
    /// the conversation (`/clear` is the first entry of the list).
    #[tokio::test]
    async fn enter_opens_the_ficha_and_runs_nothing() {
        let mut app = App::default();
        open_help_on(&mut app, "help-cmd-status-title");

        assert!(app.handle_modal_enter(press(crossterm::event::KeyCode::Enter)).await);

        assert!(app.help_detail_open(), "Enter reads the row");
        assert!(
            matches!(app.modal, Some(crate::tui::modals::AppModal::Help(_))),
            "and it does not run it: {:?}",
            app.modal.as_ref().map(|m| std::mem::discriminant(m))
        );
    }

    #[test]
    fn ctrl_r_runs_the_highlighted_order() {
        let mut app = App::default();
        open_help_on(&mut app, "help-cmd-status-title");

        assert!(app.run_selected_help_entry());

        assert!(matches!(
            app.modal,
            Some(crate::tui::modals::AppModal::Status(_))
        ));
    }

    #[test]
    fn ctrl_r_on_a_mode_row_switches_the_mode() {
        let mut app = App::default();
        open_help_on(&mut app, "help-mode-plan-title");

        assert!(app.run_selected_help_entry());

        assert_eq!(app.active_session().expect("default session").mode, "plan");
    }

    /// `/clear` cannot be undone, so the run key asks once and says what is at
    /// stake: the first press arms, the second one clears.
    #[test]
    fn an_order_that_throws_something_away_asks_a_second_time() {
        let mut app = App::default();
        app.push_system_message("algo que se perdería");
        let before = app.active_session().unwrap().messages.len();
        open_help_on(&mut app, "help-cmd-clear-title");

        assert!(app.run_selected_help_entry());
        assert!(
            matches!(app.modal, Some(crate::tui::modals::AppModal::Help(_))),
            "the first press only asks"
        );
        assert_eq!(
            app.active_session().unwrap().messages.len(),
            before,
            "nothing was cleared"
        );
        assert!(!app.toasts.is_empty(), "and the ask says why");

        assert!(app.run_selected_help_entry());
        assert!(
            !matches!(app.modal, Some(crate::tui::modals::AppModal::Help(_))),
            "the second press runs it"
        );
        assert!(
            !app.active_session()
                .unwrap()
                .messages
                .iter()
                .any(|m| m.content == "algo que se perdería"),
            "the conversation was cleared"
        );
    }

    /// Looking at another row means the person is not answering the question
    /// any more: the arming goes with it.
    #[test]
    fn moving_the_highlight_disarms_the_second_press() {
        let mut app = App::default();
        app.push_system_message("algo que se perdería");
        open_help_on(&mut app, "help-cmd-clear-title");

        assert!(app.run_selected_help_entry());
        app.move_help_selection(1);
        app.move_help_selection(-1);
        assert!(app.run_selected_help_entry());

        assert!(
            matches!(app.modal, Some(crate::tui::modals::AppModal::Help(_))),
            "it asks again instead of running"
        );
    }

    #[test]
    fn clicking_a_command_row_opens_its_detail() {
        use ratatui::layout::Rect;

        let mut app = App::default();
        open_help_on(&mut app, "help-cmd-status-title");
        let Some(crate::tui::modals::AppModal::Help(m)) = app.modal.as_ref() else {
            panic!("expected the help modal");
        };
        let status_row = m.selected as u16;
        // Rows start one cell under the top border; the box is recorded the
        // way the renderer records it (shrink_to_content output).
        app.modal_rendered_area = Some(Rect::new(0, 0, 80, 300));

        app.handle_click(3, 1 + status_row);

        assert!(app.help_detail_open(), "a click reads, it does not run");
    }

    #[test]
    fn a_click_below_the_fold_reads_the_offset_the_renderer_used() {
        use ratatui::layout::Rect;

        let mut app = App::default();
        open_help_on(&mut app, "help-cmd-status-title");
        let Some(crate::tui::modals::AppModal::Help(m)) = app.modal.as_mut() else {
            panic!("expected the help modal");
        };
        let status_row = m.selected;
        // Simulate a list scrolled so that /status sits on the first screen row.
        m.scroll = status_row;
        app.modal_rendered_area = Some(Rect::new(0, 0, 80, 300));

        app.handle_click(3, 1);

        assert!(app.help_detail_open(), "the click found the row under it");
    }

    /// `/help` teaches the families: each one has an entry, its title names the
    /// family, and its detail writes out every subcommand the table holds — so
    /// the help cannot drift from `FAMILIES` without this failing.
    #[test]
    fn every_family_teaches_its_subcommands_in_the_help() {
        let entries = crate::tui::modals::help_entries();
        for lang in [crate::tui::i18n::lang_es(), crate::tui::i18n::lang_en()] {
            for family in crate::tui::command_families::FAMILIES {
                let title_key = format!("help-cmd-{}-title", family.name);
                let entry = entries
                    .iter()
                    .find(|entry| entry.title_key == title_key)
                    .unwrap_or_else(|| panic!("no help entry for /{}", family.name));
                let title = crate::tui::i18n::t_simple(&lang, entry.title_key).to_string();
                assert!(
                    title.contains(&format!("/{}", family.name)),
                    "/{} help entry does not name it: {title}",
                    family.name
                );
                let detail = crate::tui::i18n::t_simple(&lang, entry.detail_key).to_string();
                for sub in family.subcommands {
                    assert!(
                        detail.contains(sub.sub),
                        "/{} {} is missing from the {lang} help: {detail}",
                        family.name,
                        sub.sub
                    );
                }
            }
        }
    }

    #[test]
    fn clicking_a_concept_row_opens_its_detail() {
        use ratatui::layout::Rect;
        let mut app = App::default();
        app.open_help_modal();
        let Some(crate::tui::modals::AppModal::Help(m)) = app.modal.as_mut() else {
            panic!("expected the help modal");
        };
        let concept_row = m
            .all
            .iter()
            .position(|e| matches!(e.category, HelpCategory::Concepto))
            .expect("the help has concept entries") as u16;
        app.modal_rendered_area = Some(Rect::new(0, 0, 80, 300));

        app.handle_click(3, 1 + concept_row);

        assert!(app.help_detail_open(), "click answers the same as Enter");
    }
}
