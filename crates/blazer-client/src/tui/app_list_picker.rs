//! The TUI's list pickers, as the mouse sees them.
//!
//! Every picker that is a filtered list of rows draws through
//! `list_view::draw`, which records where each row landed (`App::modal_list`).
//! From that one record the pointer is answered the same way everywhere:
//!
//! * the **wheel** scrolls a long list and steps the highlight of one that fits
//!   (`list_view::wheel_list`);
//! * the **pointer** moves the highlight once it actually moves over a row;
//! * a **click** on a row chooses it, exactly as Enter would;
//! * a click **outside** the picker closes it (`App::handle_click`).
//!
//! Before this, the model, session, provider and `/help` lists had the mouse
//! and the rest did not: the `/effort` selector — and the four orders that
//! borrow it, `/toolmode`, `/apiformat`, `/extras`, `/permisos` — ignored the
//! click, and the theme and MCP pickers too (seen by Javiju, 03-12).

use super::models::ClickAction;
use super::modals::AppModal;
use super::App;

impl App {
    /// Answer the click the pointer left on a modal, between frames: the
    /// choices that need an async handler run here, not inside the mouse
    /// event. Called once per run-loop turn.
    pub(super) async fn answer_pending_modal_click(&mut self) {
        let Some(action) = self.pending_modal_click.take() else {
            return;
        };
        match action {
            ClickAction::SelectModelEntry(_) => {
                let _ = self.confirm_model_picker().await;
            }
            ClickAction::SelectProviderEntry(_) => {
                let _ = self.confirm_provider_picker().await;
            }
            ClickAction::SelectSessionEntry(_) => {
                let _ = self.confirm_session_picker().await;
            }
            ClickAction::SyncSetPush => {
                self.sync_set_action(crate::tui::app_sync_modal::SyncAction::Push);
            }
            ClickAction::SyncSetPull => {
                self.sync_set_action(crate::tui::app_sync_modal::SyncAction::Pull);
            }
            ClickAction::SyncConfirm => {
                self.sync_modal_advance_or_confirm().await;
            }
            // The row is already highlighted (`select_list_row`); the click
            // is then exactly Enter, so what the mouse chooses and what the
            // keyboard chooses can never drift apart.
            ClickAction::PickListRow(_) => {
                let enter = crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Enter);
                let _ = self.handle_modal_enter(enter).await;
            }
            _ => {}
        }
    }

    /// Put the highlight of the open list picker on visual row `index`.
    /// `true` when it moved. The theme picker previews the row it lands on,
    /// as the arrows do.
    pub(super) fn select_list_row(&mut self, index: usize) -> bool {
        let (selected, len) = match self.modal.as_mut() {
            Some(AppModal::EffortPicker(m)) => (&mut m.selected, m.filtered_indices.len()),
            Some(AppModal::ThemePicker(m)) => (&mut m.selected, m.filtered_indices.len()),
            Some(AppModal::McpActionPicker(m)) => (&mut m.selected, m.filtered_indices.len()),
            Some(AppModal::McpRegistryPicker(m)) => (&mut m.selected, m.filtered_indices.len()),
            // The rest of the audit (lote 73).
            Some(AppModal::RemotePrompt(m)) => (&mut m.selected, m.choices.len()),
            Some(AppModal::GenerationTiers(m)) => {
                let rows = m.rows();
                (&mut m.selected, rows)
            }
            _ => return false,
        };
        if index >= len || *selected == index {
            return false;
        }
        *selected = index;
        if matches!(self.modal, Some(AppModal::ThemePicker(_))) {
            self.preview_theme_picker_selection();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::modals::{AppModal, McpActionPickerItem, McpActionPickerKind, McpActionPickerModal};
    use crate::tui::test_env::HomeGuard;
    use crate::tui::theme::Theme;
    use crate::tui::App;
    use ratatui::{backend::TestBackend, Terminal};

    fn app() -> App {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app
    }

    /// Draw whatever modal is open, through the same dispatcher the TUI uses,
    /// and return the screen as text rows.
    fn draw(app: &mut App) -> Vec<String> {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        terminal
            .draw(|f| match app.modal.as_ref() {
                Some(AppModal::EffortPicker(_)) => {
                    crate::tui::modals::render_effort_picker_modal(f, app, &theme)
                }
                Some(AppModal::ThemePicker(_)) => {
                    crate::tui::modals::render_theme_picker_modal(f, app, &theme)
                }
                Some(AppModal::McpActionPicker(_)) => {
                    crate::tui::modals::render_mcp_action_picker_modal(f, app, &theme)
                }
                Some(AppModal::McpRegistryPicker(_)) => {
                    crate::tui::modals::render_mcp_registry_picker_modal(f, app, &theme)
                }
                _ => panic!("not a list picker"),
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    fn mcp_actions(count: usize) -> AppModal {
        let items: Vec<McpActionPickerItem> = (0..count)
            .map(|i| McpActionPickerItem {
                label: format!("accion-{i:02}"),
                detail: format!("detalle {i}"),
                action: McpActionPickerKind::ShowStatus,
            })
            .collect();
        AppModal::McpActionPicker(McpActionPickerModal {
            title: "MCP".into(),
            subtitle: String::new(),
            filtered_indices: (0..items.len()).collect(),
            items,
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
        })
    }

    /// The row the geometry names is the row drawn there: the precondition of
    /// every pointer answer.
    fn assert_rows_line_up(app: &mut App, first_label: &str, which: &str) {
        let rows = draw(app);
        let geometry = app
            .modal_list
            .unwrap_or_else(|| panic!("{which}: the list must say where it was drawn"));
        assert_eq!(geometry.index_at(geometry.top), Some(geometry.offset), "{which}");
        assert!(
            rows[geometry.top as usize].contains(first_label),
            "{which}: row {} is {:?}",
            geometry.top,
            rows[geometry.top as usize]
        );
    }

    #[test]
    fn every_list_picker_says_where_its_rows_were_drawn() {
        let _home = HomeGuard::new();

        let mut effort = app();
        effort.handle_command("/apiformat");
        let first = match effort.modal.as_ref() {
            Some(AppModal::EffortPicker(m)) => m.options[m.filtered_indices[0]].label.clone(),
            _ => panic!("/apiformat opens the shared selector"),
        };
        assert_rows_line_up(&mut effort, &first, "effort selector");

        let mut themes = app();
        themes.open_theme_picker();
        let first = themes.available_themes[0].0.clone();
        assert_rows_line_up(&mut themes, &first, "theme picker");

        let mut mcp = app();
        mcp.modal = Some(mcp_actions(3));
        assert_rows_line_up(&mut mcp, "accion-00", "MCP actions");
    }

    /// The `/effort` list fits whole: there is no window to scroll, so the
    /// wheel steps the highlight. It used to fall through to the generic modal
    /// scroll, which this list never read.
    #[test]
    fn the_wheel_over_the_effort_selector_moves_its_highlight() {
        let _home = HomeGuard::new();
        let mut app = app();
        app.handle_command("/apiformat");
        draw(&mut app);
        let before = match app.modal.as_ref() {
            Some(AppModal::EffortPicker(m)) => m.selected,
            _ => unreachable!(),
        };
        assert!(
            app.wheel_modal_list(3),
            "the selector is a list: the wheel belongs to it"
        );
        let after = match app.modal.as_ref() {
            Some(AppModal::EffortPicker(m)) => m.selected,
            _ => unreachable!(),
        };
        assert_eq!(after, before + 1, "one notch, one row");
    }

    fn effort_selected(app: &App) -> usize {
        match app.modal.as_ref() {
            Some(AppModal::EffortPicker(m)) => m.selected,
            _ => panic!("the effort selector is not open"),
        }
    }

    /// The screen position of visual row `index` of the list drawn last.
    fn point_at(app: &App, index: usize) -> (u16, u16) {
        let geometry = app.modal_list.expect("drawn");
        let slot = (index - geometry.offset) as u16;
        let x = app.modal_rendered_area.expect("drawn").x + 4;
        (x, geometry.top + slot * geometry.item_height)
    }

    /// 03-12: the `/effort` selector ignored the pointer. The highlight now
    /// follows it, and one click chooses the row, as in the model picker.
    #[tokio::test]
    async fn the_effort_selector_answers_the_pointer_and_one_click_chooses() {
        let _home = HomeGuard::new();
        let mut app = app();
        // `/extras` borrows the selector: its first choice opens a second list
        // (on/off), which shows the click was taken as a choice.
        app.handle_command("/extras");
        draw(&mut app);
        assert_eq!(effort_selected(&app), 0);

        let (x, y) = point_at(&app, 1);
        assert!(app.handle_modal_hover(x, y), "the highlight follows the pointer");
        assert_eq!(effort_selected(&app), 1);

        let (x, y) = point_at(&app, 0);
        app.handle_click(x, y);
        app.answer_pending_modal_click().await;
        let Some(AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the click chose the connector and its on/off list opened");
        };
        let values: Vec<_> = modal.options.iter().filter_map(|o| o.value.clone()).collect();
        assert_eq!(values, vec!["on".to_string(), "off".to_string()]);
    }

    /// The `/effort` order itself: a click on a rung sets it, like Enter.
    #[tokio::test]
    async fn a_click_on_an_effort_rung_sets_it() {
        let _home = HomeGuard::new();
        let mut app = app();
        app.handle_command("/effort");
        draw(&mut app);
        let (wanted_index, wanted) = match app.modal.as_ref() {
            Some(AppModal::EffortPicker(m)) => {
                let index = m.filtered_indices.len() - 1;
                (index, m.options[m.filtered_indices[index]].value.clone())
            }
            _ => panic!("/effort opens its selector"),
        };
        let (x, y) = point_at(&app, wanted_index);
        app.handle_click(x, y);
        app.answer_pending_modal_click().await;
        assert!(app.modal.is_none(), "the choice closes the selector");
        assert_eq!(
            app.connection_snapshot.reasoning_effort,
            wanted,
            "and the rung under the click is the one in force"
        );
    }

    /// A click outside any picker closes it, whatever picker it is.
    #[test]
    fn a_click_outside_closes_every_picker() {
        let _home = HomeGuard::new();
        for open in ["/effort", "/apiformat", "/theme"] {
            let mut app = app();
            app.handle_command(open);
            draw(&mut app);
            assert!(app.modal.is_some(), "{open} opens");
            app.handle_click(0, 0);
            assert!(app.modal.is_none(), "{open}: a click outside closes it");
        }
        let mut mcp = app();
        mcp.modal = Some(mcp_actions(3));
        draw(&mut mcp);
        mcp.handle_click(0, 0);
        assert!(mcp.modal.is_none(), "MCP actions: a click outside closes it");
    }

    /// The session picker, with the same synthetic pointer: hover moves, a
    /// click chooses, the wheel moves through a list that fits.
    #[test]
    fn the_session_picker_answers_the_pointer_and_the_wheel() {
        use crate::tui::models::ClickAction;
        let mut app = app();
        app.modal = Some(AppModal::SessionPicker(sessions(&["a", "b", "c"])));
        draw_sessions(&mut app);

        let (x, y) = point_at(&app, 2);
        assert!(app.handle_modal_hover(x, y));
        assert_eq!(session_selected(&app), 2);

        assert!(app.wheel_modal_list(-3), "the wheel belongs to the list");
        assert_eq!(session_selected(&app), 1, "a list that fits: the wheel steps");

        let (x, y) = point_at(&app, 0);
        app.handle_click(x, y);
        assert!(
            matches!(app.pending_modal_click, Some(ClickAction::SelectSessionEntry(0))),
            "one click chooses the row under it"
        );
        assert_eq!(session_selected(&app), 0);
    }

    /// And the model picker: a list that fits steps with the wheel too.
    #[test]
    fn the_wheel_over_a_short_model_list_steps_the_highlight() {
        let mut app = app();
        app.modal = Some(AppModal::ModelPicker(crate::tui::modals::ModelPickerModal {
            title: "Modelos".into(),
            subtitle: String::new(),
            all_models: vec!["a".into(), "b".into(), "c".into()],
            model_labels: vec![None; 3],
            filtered_indices: vec![0, 1, 2],
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            target: crate::tui::modals::PickerTarget::Active,
        }));
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        terminal
            .draw(|f| crate::tui::modals::render_model_picker_modal(f, &mut app, &theme))
            .unwrap();
        assert!(app.wheel_modal_list(3));
        match app.modal.as_ref() {
            Some(AppModal::ModelPicker(m)) => assert_eq!(m.selected, 1),
            _ => unreachable!(),
        }
    }

    fn sessions(ids: &[&str]) -> crate::tui::modals::SessionPickerModal {
        let entries: Vec<blazer_core::SessionIndexEntry> = ids
            .iter()
            .map(|id| blazer_core::SessionIndexEntry {
                id: id.to_string(),
                title: Some(format!("titulo {id}")),
                preview: None,
                project_dir: None,
                agent_slug: None,
                model: None,
                provider_id: None,
                parent_session_id: None,
                origin: None,
                created_at: String::new(),
                last_updated: String::new(),
            })
            .collect();
        crate::tui::modals::SessionPickerModal {
            title: String::new(),
            subtitle: String::new(),
            filtered_indices: (0..entries.len()).collect(),
            entries,
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            pending_delete: None,
            held_elsewhere: Default::default(),
            renaming: None,
        }
    }

    fn draw_sessions(app: &mut App) {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        terminal
            .draw(|f| crate::tui::modals::render_session_picker_modal(f, app, &theme))
            .unwrap();
    }

    fn session_selected(app: &App) -> usize {
        match app.modal.as_ref() {
            Some(AppModal::SessionPicker(m)) => m.selected,
            _ => panic!("no session picker"),
        }
    }

    /// A long MCP list scrolls its window and keeps the highlight, like the
    /// model list.
    #[test]
    fn the_wheel_over_a_long_list_scrolls_it() {
        let mut app = app();
        app.modal = Some(mcp_actions(60));
        draw(&mut app);
        assert!(app.wheel_modal_list(3));
        draw(&mut app);
        let geometry = app.modal_list.expect("drawn");
        assert!(geometry.offset > 0, "the window moved: {geometry:?}");
        match app.modal.as_ref() {
            Some(AppModal::McpActionPicker(m)) => assert_eq!(m.selected, 0, "the highlight did not"),
            _ => unreachable!(),
        }
    }
}
