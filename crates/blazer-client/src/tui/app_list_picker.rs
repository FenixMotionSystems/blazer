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
//! click, and the theme and MCP pickers too (seen by the maintainer, 03-12).

use super::app_rewind_picker::RewindScope;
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
        // `/tools` reads its switches live (and from disk), so the length is
        // asked for before the modal is borrowed — and only for that panel.
        let switches = if matches!(self.modal, Some(AppModal::Tools(_))) {
            self.tools_switches().len()
        } else {
            0
        };
        let moved = match self.modal.as_mut() {
            Some(AppModal::EffortPicker(m)) => pick(&mut m.selected, index, m.filtered_indices.len()),
            Some(AppModal::ThemePicker(m)) => pick(&mut m.selected, index, m.filtered_indices.len()),
            Some(AppModal::McpActionPicker(m)) => {
                pick(&mut m.selected, index, m.filtered_indices.len())
            }
            Some(AppModal::McpRegistryPicker(m)) => {
                pick(&mut m.selected, index, m.filtered_indices.len())
            }
            // `/rewind` asks twice: which message, then what goes back. The
            // row under the pointer means whichever of the two lists is drawn.
            Some(AppModal::RewindPicker(m)) => match m.confirming {
                Some(_) => pick(&mut m.scope, index, RewindScope::ALL.len()),
                None => pick(&mut m.selected, index, m.entries.len()),
            },
            Some(AppModal::Tools(m)) => pick(&mut m.selected, index, switches),
            // The agents list highlights a PROFILE, and the filter means the
            // third row is not necessarily the third profile.
            Some(AppModal::AgentsList(m)) => {
                let visible = m.visible();
                match visible.get(index) {
                    Some(profile) => pick(&mut m.selected, *profile, m.profiles.len()),
                    None => false,
                }
            }
            Some(AppModal::TaskModels(m)) => pick(&mut m.selected, index, m.rows.len()),
            // The rest of the audit (lote 73).
            Some(AppModal::RemotePrompt(m)) => pick(&mut m.selected, index, m.choices.len()),
            // A held message: two answers, and the pointer picks one.
            Some(AppModal::PeerHeld(m)) => pick(
                &mut m.selected,
                index,
                crate::tui::app_peers::PeerHeldChoice::ALL.len(),
            ),
            Some(AppModal::GenerationTiers(m)) => {
                let rows = m.rows();
                pick(&mut m.selected, index, rows)
            }
            _ => return false,
        };
        if moved && matches!(self.modal, Some(AppModal::ThemePicker(_))) {
            self.preview_theme_picker_selection();
        }
        moved
    }
}

/// Put `slot` on `value`, if that is a row of a list of `len` and it is not
/// already there. The one rule every picker's highlight follows.
fn pick(slot: &mut usize, value: usize, len: usize) -> bool {
    if value >= len || *slot == value {
        return false;
    }
    *slot = value;
    true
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
        let mut terminal = Terminal::new(TestBackend::new(100, 50)).unwrap();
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
                // The four lote 73 brought in (below).
                Some(AppModal::RewindPicker(_)) => {
                    crate::tui::modals::render_rewind_picker_modal(f, app, &theme)
                }
                Some(AppModal::Tools(_)) => crate::tui::modals::render_tools_modal(f, app, &theme),
                Some(AppModal::AgentsList(_)) => {
                    crate::tui::modals::render_agents_list_modal(f, app, &theme)
                }
                Some(AppModal::TaskModels(_)) => {
                    crate::tui::modals::render_task_models_modal(f, app, &theme)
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

        // Lote 73: the four that took the mouse later close the same way.
        let mut rewind = app_with_a_conversation();
        rewind.handle_command("/rewind");
        draw(&mut rewind);
        assert!(rewind.modal.is_some(), "/rewind opens");
        rewind.handle_click(0, 0);
        assert!(rewind.modal.is_none(), "/rewind: a click outside closes it");

        let mut tools = app();
        tools.handle_command("/tools");
        draw(&mut tools);
        assert!(tools.modal.is_some(), "/tools opens");
        tools.handle_click(0, 0);
        assert!(tools.modal.is_none(), "/tools: a click outside closes it");

        let mut agents = app_with_profiles(0);
        draw(&mut agents);
        agents.handle_click(0, 0);
        assert!(agents.modal.is_none(), "/agents: a click outside closes it");

        let mut models = app_with_task_rows();
        draw(&mut models);
        models.handle_click(0, 0);
        assert!(models.modal.is_none(), "/models: a click outside closes it");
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
            model_capabilities: vec![Vec::new(); 3],
            kind: blazer_common::llm::ModelKind::Chat,
            model_kinds: vec![None; 3],
            show_all: false,
            filtered_indices: vec![0, 1, 2],
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            target: crate::tui::modals::PickerTarget::Active,
            effort: None,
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

    // ---- lote 73: the four pickers lote 70 left behind ---------------------
    //
    // `/rewind`, `/tools`, `/agents` and `/models` are lists of rows that
    // answered neither the pointer nor a click: the wheel moved a
    // `modal_scroll` they never read. From here every modal that is a list of
    // rows takes the mouse, and these four take it the same way as the rest:
    // hover marks the row, a click is Enter, the wheel moves, a click outside
    // closes.

    fn said(role: crate::tui::MessageRole, text: &str, at: i64) -> crate::tui::ChatMessage {
        use chrono::TimeZone;
        crate::tui::ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role,
            content: text.to_string(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc.timestamp_opt(at, 0).unwrap().into(),
        }
    }

    /// `/rewind` with three things said, so the list has rows to point at.
    fn app_with_a_conversation() -> App {
        use crate::tui::MessageRole;
        let mut app = app();
        if let Some(session) = app.active_session_mut() {
            session.messages = vec![
                said(MessageRole::User, "uno", 10),
                said(MessageRole::Assistant, "dos", 20),
                said(MessageRole::User, "tres", 30),
            ];
        }
        app
    }

    fn profile(name: &str) -> crate::tui::agents_config_io::ProfileEntry {
        crate::tui::agents_config_io::ProfileEntry {
            name: name.to_string(),
            display_name: Some(format!("Perfil {name}")),
            base: "general".to_string(),
            provider: None,
            model: None,
            description: None,
        }
    }

    /// `/models` with the seven rows it always has, the first two knowing a
    /// provider so a row can be opened.
    fn app_with_task_rows() -> App {
        let mut app = app();
        let options = vec![
            (
                vec!["(heredado)".to_string(), "local".into(), "otro".into()],
                vec![
                    ("local".to_string(), vec!["m1".into(), "m2".into()]),
                    ("otro".to_string(), vec!["o1".into(), "o2".into()]),
                ],
            ),
            (vec!["(heredado)".to_string(), "sinlista".into()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
        ];
        app.modal = Some(AppModal::TaskModels(crate::tui::modals::TaskModelsModal::new(
            false,
            "configuración local de esta TUI".into(),
            options,
        )));
        app
    }

    /// The precondition of any pointer answer: each of the four says where its
    /// rows landed, and the row it names is the row drawn there.
    #[test]
    fn the_four_pickers_left_behind_say_where_their_rows_were_drawn() {
        let _home = HomeGuard::new();

        let mut rewind = app_with_a_conversation();
        rewind.handle_command("/rewind");
        assert_rows_line_up(&mut rewind, "tres", "rewind picker");

        let mut tools = app();
        tools.handle_command("/tools");
        assert_rows_line_up(&mut tools, "Computer-use", "tools panel");

        let mut agents = app();
        agents.modal = Some(AppModal::AgentsList(
            crate::tui::modals::AgentsListModal::new(vec![profile("uno"), profile("dos")]),
        ));
        draw(&mut agents);
        let geometry = agents
            .modal_list
            .unwrap_or_else(|| panic!("agents list: the list must say where it was drawn"));
        assert_eq!(geometry.index_at(geometry.top), Some(geometry.offset), "agents list");

        let mut models = app_with_task_rows();
        draw(&mut models);
        let geometry = models
            .modal_list
            .unwrap_or_else(|| panic!("/models: the rows must say where they were drawn"));
        assert_eq!(
            geometry.item_height, 3,
            "a `/models` row is its three lines"
        );
        assert_eq!(geometry.index_at(geometry.top), Some(0), "/models");
    }

    /// 03-12: `/rewind` ignored the pointer and the click. The highlight now
    /// follows the pointer, and one click chooses that message — which is the
    /// first of the two steps Enter takes — and a click on a scope row then
    /// finishes the rewind exactly as Enter would.
    #[tokio::test]
    async fn the_rewind_picker_answers_the_pointer_and_one_click_rewinds() {
        let _home = HomeGuard::new();
        let mut app = app_with_a_conversation();
        app.handle_command("/rewind");
        draw(&mut app);
        assert_eq!(rewind_selected(&app), 0);

        // Newest first: row 1 is «dos», which cuts the conversation at it.
        let (x, y) = point_at(&app, 1);
        assert!(
            app.handle_modal_hover(x, y),
            "the highlight follows the pointer"
        );
        assert_eq!(rewind_selected(&app), 1);

        let (x, y) = point_at(&app, 1);
        app.handle_click(x, y);
        app.answer_pending_modal_click().await;
        let Some(AppModal::RewindPicker(modal)) = app.modal.as_ref() else {
            panic!("the click chose the message and the scope question opened");
        };
        assert!(modal.confirming.is_some());
        assert_eq!(modal.confirming, Some(1), "the message under the click");

        // The second step is its own list: row 0 is «only the conversation».
        draw(&mut app);
        let (x, y) = point_at(&app, 1);
        assert!(
            app.handle_modal_hover(x, y),
            "the pointer marks the answer it is over"
        );
        let (x, y) = point_at(&app, 0);
        app.handle_click(x, y);
        app.answer_pending_modal_click().await;

        assert!(app.modal.is_none(), "the choice closes the picker");
        let texts: Vec<String> = app
            .active_session()
            .unwrap()
            .messages
            .iter()
            .map(|message| message.content.clone())
            .collect();
        assert_eq!(
            texts.first().map(String::as_str),
            Some("uno"),
            "the rewind cut where clicked"
        );
        assert_eq!(texts.len(), 2, "and it said what it cut");
    }

    fn rewind_selected(app: &App) -> usize {
        match app.modal.as_ref() {
            Some(AppModal::RewindPicker(modal)) => modal.selected,
            _ => panic!("the rewind picker is not open"),
        }
    }

    /// `/tools`: the pointer marks the switch and one click flips it, which is
    /// what Enter does there.
    #[tokio::test]
    async fn the_tools_panel_answers_the_pointer_and_one_click_flips_the_switch() {
        let _home = HomeGuard::new();
        let mut app = app();
        app.handle_command("/tools");
        draw(&mut app);
        assert_eq!(tools_selected(&app), 0);
        assert!(
            app.active_session().unwrap().show_thinking,
            "it starts on, so a click that does nothing is visible"
        );

        let (x, y) = point_at(&app, 4);
        assert!(app.handle_modal_hover(x, y));
        assert_eq!(tools_selected(&app), 4, "row 4 is the thinking switch");

        let (x, y) = point_at(&app, 4);
        app.handle_click(x, y);
        app.answer_pending_modal_click().await;
        assert!(
            !app.active_session().unwrap().show_thinking,
            "the click flipped the switch under it"
        );
    }

    fn tools_selected(app: &App) -> usize {
        match app.modal.as_ref() {
            Some(AppModal::Tools(modal)) => modal.selected,
            _ => panic!("the tools panel is not open"),
        }
    }

    /// `/agents`: the pointer and a click choose the profile under them, which
    /// is the row Enter would open.
    #[tokio::test]
    async fn the_agents_list_answers_the_pointer_and_one_click_opens_the_row() {
        let _home = HomeGuard::new();
        let mut app = app_with_profiles(0);
        draw(&mut app);
        assert_eq!(agents_selected(&app), 0);

        let (x, y) = point_at(&app, 2);
        assert!(app.handle_modal_hover(x, y));
        assert_eq!(agents_selected(&app), 2, "the third profile, not the third row");

        let (x, y) = point_at(&app, 1);
        app.handle_click(x, y);
        app.answer_pending_modal_click().await;

        // The click must leave the modal exactly where Enter leaves it for the
        // same row: the same status, or the same editor.
        let mut by_key = app_with_profiles(1);
        assert!(by_key
            .handle_modal_enter(crossterm::event::KeyEvent::from(
                crossterm::event::KeyCode::Enter
            ))
            .await);
        assert_eq!(
            describe(&app),
            describe(&by_key),
            "a click on a row is Enter on that row"
        );
    }

    fn app_with_profiles(selected: usize) -> App {
        let mut app = app();
        app.modal = Some(AppModal::AgentsList(
            crate::tui::modals::AgentsListModal::new(vec![
                profile("uno"),
                profile("dos"),
                profile("tres"),
            ]),
        ));
        if let Some(AppModal::AgentsList(list)) = app.modal.as_mut() {
            list.selected = selected;
        }
        app
    }

    fn agents_selected(app: &App) -> usize {
        match app.modal.as_ref() {
            Some(AppModal::AgentsList(modal)) => modal.selected,
            _ => panic!("the agents list is not open"),
        }
    }

    /// What the screen is showing, as one string: enough to tell two states
    /// apart without naming every modal.
    fn describe(app: &App) -> String {
        match app.modal.as_ref() {
            Some(AppModal::AgentsList(modal)) => format!(
                "list selected={} status={:?}",
                modal.selected,
                modal.status.as_deref().unwrap_or_default()
            ),
            Some(AppModal::AgentNew(modal)) => format!("editor for {:?}", modal.name),
            Some(AppModal::ProviderPicker(modal)) => {
                format!("providers of row {:?}", modal.title)
            }
            Some(AppModal::TaskModels(modal)) => {
                format!("rows selected={}", modal.selected)
            }
            other => format!("{:?}", other.map(modal_name).unwrap_or("nothing")),
        }
    }

    fn modal_name(modal: &AppModal) -> &'static str {
        match modal {
            AppModal::AgentsList(_) => "agents-list",
            AppModal::AgentNew(_) => "agent-form",
            AppModal::ProviderPicker(_) => "provider-picker",
            AppModal::TaskModels(_) => "task-models",
            AppModal::RewindPicker(_) => "rewind",
            AppModal::Tools(_) => "tools",
            _ => "other",
        }
    }

    /// `/models`: a row is three lines tall, and clicking anywhere on it opens
    /// that row's provider list, as Enter does.
    #[tokio::test]
    async fn the_models_rows_answer_the_pointer_and_one_click_opens_the_row() {
        let _home = HomeGuard::new();
        let mut app = app_with_task_rows();
        draw(&mut app);
        assert_eq!(task_row(&app), 0);

        // A row is its three lines: pointing at the third one is pointing at
        // the row (the one above, so the highlight has somewhere to move).
        let (x, y) = point_at(&app, 3);
        assert!(app.handle_modal_hover(x, y));
        assert_eq!(task_row(&app), 3);
        let (x, y) = point_at(&app, 2);
        assert!(
            app.handle_modal_hover(x, y + 2),
            "the third line of a row is that row"
        );
        assert_eq!(task_row(&app), 2);

        let (x, y) = point_at(&app, 3);
        app.handle_click(x, y + 1);
        app.answer_pending_modal_click().await;
        assert_eq!(
            describe(&app),
            describe(&app_with_the_row_opened(3)),
            "the click opened the row it landed on"
        );
    }

    /// `/models` with a row already opened by Enter, to compare against.
    fn app_with_the_row_opened(row: usize) -> App {
        let mut app = app_with_task_rows();
        if let Some(AppModal::TaskModels(modal)) = app.modal.as_mut() {
            modal.selected = row;
        }
        app.handle_task_models_key(crossterm::event::KeyEvent::from(
            crossterm::event::KeyCode::Enter,
        ));
        app
    }

    fn task_row(app: &App) -> usize {
        match app.modal.as_ref() {
            Some(AppModal::TaskModels(modal)) => modal.selected,
            _ => panic!("the /models modal is not open"),
        }
    }

    /// The wheel over each of the four: a list that fits moves its highlight
    /// one row per notch instead of moving a `modal_scroll` nobody reads.
    #[test]
    fn the_wheel_moves_the_highlight_of_the_four_pickers() {
        let _home = HomeGuard::new();

        let mut rewind = app_with_a_conversation();
        rewind.handle_command("/rewind");
        draw(&mut rewind);
        assert!(rewind.wheel_modal_list(3), "the rewind list owns the wheel");
        assert_eq!(rewind_selected(&rewind), 1);

        let mut tools = app();
        tools.handle_command("/tools");
        draw(&mut tools);
        assert!(tools.wheel_modal_list(-3), "the tools panel owns the wheel");
        assert_eq!(
            tools_selected(&tools),
            0,
            "the first row is as far up as the wheel goes"
        );

        let mut agents = app_with_profiles(0);
        draw(&mut agents);
        assert!(agents.wheel_modal_list(3), "the agents list owns the wheel");
        assert_eq!(agents_selected(&agents), 1);

        let mut models = app_with_task_rows();
        draw(&mut models);
        assert!(models.wheel_modal_list(3), "/models owns the wheel");
        assert_eq!(task_row(&models), 1);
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
