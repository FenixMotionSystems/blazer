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
