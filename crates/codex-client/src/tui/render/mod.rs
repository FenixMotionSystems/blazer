pub mod chat;
pub mod input;
pub mod splash;
pub mod utils;

pub use self::chat::*;
pub use self::input::*;
pub use self::splash::*;
pub use self::utils::*;

use crate::tui::chrome::{render_status_bar, render_top_bar};
use crate::tui::modals::AppModal;
use crate::tui::modals::{
    render_mcp_action_picker_modal, render_mcp_registry_picker_modal, render_model_picker_modal,
    render_provider_picker_modal, render_session_picker_modal,
};
use crate::tui::tools_ui::render_tool_modal;
use crate::tui::App;
use ratatui::{
    layout::{Constraint, Direction, Layout},
    Frame,
};

pub fn ui(f: &mut Frame, app: &mut App) {
    let theme = app.theme.clone();

    if !app.startup_complete {
        render_startup(f, app, &theme);
        return;
    }

    let input_height = if app.command_queue.is_empty() { 4 } else { 5 };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(0),
            Constraint::Length(input_height),
            Constraint::Length(1),
        ])
        .split(f.size());

    render_top_bar(f, chunks[0], app, &theme);
    render_chat_area(f, chunks[1], app, &theme);
    render_input_area(f, chunks[2], app, &theme);
    render_status_bar(f, chunks[3], app, &theme);

    if app.modal.is_none() {
        apply_selection_highlight(f, app, &theme);
    }

    // Popups (above input, below modal)
    render_command_menu(f, chunks[2], app, &theme);
    render_mention_popup(f, chunks[2], app, &theme);
    render_mode_popup(f, chunks[2], app, &theme);

    // Render modal on top if open
    match app.modal.as_ref() {
        Some(AppModal::Tool(tool_modal)) => {
            render_tool_modal(f, app, tool_modal, &theme);
        }
        Some(AppModal::ModelPicker(_)) => {
            render_model_picker_modal(f, app, &theme);
        }
        Some(AppModal::ProviderPicker(_)) => {
            render_provider_picker_modal(f, app, &theme);
        }
        Some(AppModal::SessionPicker(_)) => {
            render_session_picker_modal(f, app, &theme);
        }
        Some(AppModal::McpActionPicker(_)) => {
            render_mcp_action_picker_modal(f, app, &theme);
        }
        Some(AppModal::McpRegistryPicker(_)) => {
            render_mcp_registry_picker_modal(f, app, &theme);
        }
        None => {}
    }
}
