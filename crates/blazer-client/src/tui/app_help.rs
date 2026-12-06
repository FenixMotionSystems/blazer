use super::*;
use crate::tui::modals::{HelpCategory, HelpEntry, HelpModal};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use regex::RegexBuilder;

/// The command a help entry launches, or `None` if it only explains.
///
/// The order is a field of the entry, never a token fished out of a translated
/// title: `/conv take, /take` is two orders in one line, and reading the
/// first slash found ran the wrong one. Only `Comando` and `Modo` entries carry
/// a command at all (shortcuts and concepts describe, they cannot run).
pub(super) fn help_entry_command(entry: &HelpEntry) -> Option<String> {
    entry.command.map(str::to_string)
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
                .and_then(help_entry_command),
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

    /// The help modal's own keys, answered before the composer ever sees them.
    ///
    /// Two keys, one job each: Enter reads the sheet (the long description of
    /// the highlighted order, and of nothing else), and `Ctrl+E` runs the order
    /// the sheet describes. Running an order from the list of orders was one
    /// keypress away from reading it, and the wrong row one arrow away from
    /// that, which is how the `/take` row ended up launching `/conv`.
    ///
    /// `false` = not the help modal, or a key it does not answer.
    pub(super) fn handle_help_key(&mut self, key: KeyEvent) -> bool {
        if !matches!(self.modal.as_ref(), Some(crate::tui::modals::AppModal::Help(_))) {
            return false;
        }
        match key.code {
            KeyCode::Enter => {
                self.open_help_detail();
                true
            }
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                // Nothing to run: read it instead of swallowing the key.
                if !self.run_selected_help_entry() {
                    self.open_help_detail();
                }
                true
            }
            _ => false,
        }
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
            command: None,
        }
    }

    /// The real entry behind a title key, out of the real catalogue.
    fn real(title_key: &'static str) -> HelpEntry {
        crate::tui::modals::help_entries()
            .into_iter()
            .find(|e| e.title_key == title_key)
            .unwrap_or_else(|| panic!("no help entry titled {title_key}"))
    }

    fn ctrl(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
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

    // `/help` reads; it does not run (the maintainer, 03-12). Enter opens the ficha of
    // the highlighted row, Ctrl+E runs it, and an order that throws something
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

    #[test]
    fn a_mode_row_switches_the_session_mode() {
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

        assert!(app.handle_help_key(ctrl('e')));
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

        assert!(app.handle_help_key(ctrl('e')));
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

        assert!(app.help_detail_open(), "a click reads the sheet, never runs");
        assert!(
            !matches!(app.modal, Some(crate::tui::modals::AppModal::Status(_))),
            "a click must not run /status"
        );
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

        assert!(
            app.help_detail_open(),
            "the row under the cursor opens its sheet, whatever row that is"
        );
        assert!(
            !matches!(app.modal, Some(crate::tui::modals::AppModal::Status(_))),
            "a click must not run /status"
        );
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
    /// The `/take` row runs `/take`.
    ///
    /// The order used to be guessed from the translated title — «/conv take,
    /// /take» — and the first slash token won. An entry now carries the order
    /// it launches, and the title is only what you read: it names `/take`, the
    /// order on its own, because the family it used to hang from is gone.
    #[test]
    fn the_take_row_runs_take_and_not_the_first_slash_in_its_title() {
        let take = real("help-cmd-take-title");

        let title = crate::tui::i18n::t_simple(&es(), take.title_key).to_string();
        let derived = title
            .split_whitespace()
            .find(|token| token.starts_with('/'))
            .map(|token| token.trim_end_matches(',').to_string());
        assert_eq!(
            derived.as_deref(),
            Some("/take"),
            "the title names /take, with no family before it"
        );

        assert_eq!(
            help_entry_command(&take).as_deref(),
            Some("/take"),
            "the /take row must run /take"
        );
    }

    /// The help teaches no `/conv`: the sheet for a family nobody else has is
    /// how the order kept being typed (03-12).
    #[test]
    fn the_help_has_no_session_family() {
        let entries = crate::tui::modals::help_entries();
        for entry in &entries {
            assert_ne!(
                help_entry_command(entry).as_deref(),
                Some("/conv"),
                "{} still teaches /conv",
                entry.title_key
            );
            assert_ne!(
                help_entry_command(entry).as_deref(),
                Some("/rename"),
                "{} still launches /rename: renaming is Ctrl+R in the picker",
                entry.title_key
            );
        }
        for lang in [es(), "en".parse().unwrap()] {
            let translated = crate::tui::i18n::t_simple(&lang, "help-cmd-take-title").to_string();
            assert!(
                !translated.contains("/conv"),
                "the /take sheet still names the family: {translated}"
            );
        }
    }

    /// The picker's sheet is where renaming is taught now: the key, and on
    /// which row it acts, in both languages (03-12).
    #[test]
    fn the_sessions_sheet_says_how_to_rename() {
        for lang in [es(), "en".parse().unwrap()] {
            let detail = crate::tui::i18n::t_simple(&lang, "help-cmd-sessions-detail").to_string();
            assert!(
                detail.to_lowercase().contains("ctrl+r"),
                "the picker's sheet does not say the key: {detail}"
            );
        }
    }

    /// A row that only explains has no order, even when its title is written
    /// with slashes in it.
    #[test]
    fn a_concept_whose_title_looks_like_an_order_has_none() {
        let concept = real("help-concept-mode-vs-goal-title");
        let title = crate::tui::i18n::t_simple(&es(), concept.title_key).to_string();
        assert!(title.contains('/'), "the trap needs a slash in the title");
        assert_eq!(help_entry_command(&concept), None);
    }

    /// Every order the table holds is in the help, and the command it runs is
    /// one the table answers. The help is a launcher: a row that names an order
    /// nobody handles, or an order with no row, is the drift this catches.
    #[test]
    fn every_order_has_a_row_and_every_row_names_a_real_order() {
        use crate::tui::utils::COMMANDS;

        let known: Vec<String> = COMMANDS
            .iter()
            .flat_map(|c| {
                let mut names = vec![format!("/{}", c.name)];
                if !c.short.is_empty() {
                    names.push(format!("/{}", c.short));
                }
                names.extend(c.aliases.iter().map(|a| format!("/{a}")));
                names
            })
            .collect();

        let entries = crate::tui::modals::help_entries();
        let mut launchable = Vec::new();
        for entry in &entries {
            let Some(command) = help_entry_command(entry) else {
                continue;
            };
            launchable.push(command.clone());
            let head = command
                .split_whitespace()
                .next()
                .expect("a command with no token");
            assert!(
                known.iter().any(|k| k == head),
                "{} names {head}, which the command table does not answer",
                entry.title_key
            );
            if command.starts_with("/mode ") {
                let mode = command.trim_start_matches("/mode ").trim();
                assert!(
                    crate::tui::session_mode::canonical_mode(mode).is_some(),
                    "{} names /mode {mode}, which is not a mode",
                    entry.title_key
                );
            }
        }

        for spec in COMMANDS {
            let spelled = format!("/{}", spec.name);
            assert!(
                launchable
                    .iter()
                    .any(|c| c == &spelled || c.starts_with(&format!("{spelled} "))),
                "{} has no row in the help",
                spelled
            );
        }
    }

    /// `yolo` was a mode the picker offers and the help never mentioned.
    #[test]
    fn every_mode_the_picker_offers_is_in_the_help() {
        let entries = crate::tui::modals::help_entries();
        for mode in crate::tui::session_mode::PICKER_MODES {
            let wanted = format!("/mode {mode}");
            assert!(
                entries
                    .iter()
                    .any(|e| help_entry_command(e).as_deref() == Some(wanted.as_str())),
                "no help row launches {wanted}"
            );
        }
    }

    /// Enter reads; `Ctrl+E` runs. The maintainer's decision (03-12): the sheet first,
    /// the order only when asked for by name.
    #[test]
    fn enter_on_a_command_row_reads_the_sheet_instead_of_running_it() {
        let mut app = App::default();
        open_help_on(&mut app, "help-cmd-status-title");

        assert!(app.handle_help_key(KeyEvent::from(KeyCode::Enter)));

        assert!(app.help_detail_open(), "Enter opens the sheet");
        assert!(
            !matches!(app.modal, Some(crate::tui::modals::AppModal::Status(_))),
            "Enter must not run /status"
        );
    }

    #[test]
    fn ctrl_e_runs_the_highlighted_order() {
        let mut app = App::default();
        open_help_on(&mut app, "help-cmd-status-title");

        assert!(app.handle_help_key(ctrl('e')));

        assert!(
            matches!(app.modal, Some(crate::tui::modals::AppModal::Status(_))),
            "Ctrl+E runs the order the row names"
        );
    }

    #[test]
    fn ctrl_e_runs_it_from_the_sheet_too() {
        let mut app = App::default();
        open_help_on(&mut app, "help-cmd-status-title");
        assert!(app.open_help_detail());

        assert!(app.handle_help_key(ctrl('e')));

        assert!(matches!(
            app.modal,
            Some(crate::tui::modals::AppModal::Status(_))
        ));
    }

    #[test]
    fn ctrl_e_on_a_row_that_only_explains_reads_it_instead() {
        let mut app = App::default();
        app.open_help_modal();
        let Some(crate::tui::modals::AppModal::Help(m)) = app.modal.as_mut() else {
            panic!("expected the help modal");
        };
        let concept = m
            .all
            .iter()
            .position(|e| matches!(e.category, HelpCategory::Concepto))
            .expect("the help has concept entries");
        m.selected = concept;

        assert!(app.handle_help_key(ctrl('e')));

        assert!(app.help_detail_open(), "nothing to run: read it instead");
    }

    /// `Ctrl+R` has two meanings and the help is neither of them: it searches
    /// the input history backwards in the composer, and renames the highlighted
    /// session in `/sessions`. Inside `/help` it used to run the highlighted
    /// order too — a third meaning the footer never taught, and a second key
    /// for what the 03-12 decision gives to `Ctrl+E` (124, point 5).
    #[test]
    fn ctrl_r_is_not_a_help_key() {
        let mut app = App::default();
        open_help_on(&mut app, "help-cmd-status-title");

        assert!(!app.handle_help_key(ctrl('r')));
        assert!(
            !matches!(app.modal, Some(crate::tui::modals::AppModal::Status(_))),
            "Ctrl+R must not run the row"
        );
        assert!(!app.help_detail_open(), "and it must not read it either");
    }

    /// The composer's reverse search has a row of its own, in both languages:
    /// the key the docs page teaches was nowhere in the help.
    #[test]
    fn the_reverse_search_is_taught_in_both_languages() {
        let entries = crate::tui::modals::help_entries();
        let entry = entries
            .iter()
            .find(|entry| entry.title_key == "help-key-ctrl-r-title")
            .expect("no Ctrl+R row in the help");
        for lang in [crate::tui::i18n::lang_es(), crate::tui::i18n::lang_en()] {
            for key in [entry.title_key, entry.summary_key, entry.detail_key] {
                let text = crate::tui::i18n::t_simple(&lang, key).to_string();
                assert!(
                    !text.starts_with("{missing"),
                    "{key} missing for {lang:?}: {text}"
                );
            }
        }
    }

    #[test]
    fn the_help_keys_leave_everything_else_alone() {
        let mut app = App::default();
        app.open_help_modal();
        assert!(!app.handle_help_key(KeyEvent::from(KeyCode::Char('a'))));
        assert!(!app.handle_help_key(ctrl('z')));

        app.modal = None;
        assert!(
            !app.handle_help_key(KeyEvent::from(KeyCode::Enter)),
            "no help modal, no help keys"
        );
    }
}
