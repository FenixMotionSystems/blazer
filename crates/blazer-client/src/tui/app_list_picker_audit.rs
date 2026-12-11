//! The rest of the mouse audit (lote 73): every modal of the TUI that is a
//! list of rows, and whether the pointer answers on it.
//!
//! Lote 70 gave the mouse to `/model`, `/sessions`, `/provider`, `/help`,
//! `/effort` (and the four that borrow it), `/theme` and the MCP pickers.
//! Lote 73 took `/rewind`, `/tools`, `/agents` and `/models`. What was left
//! were three panels that are lists too, each with a reason to be missed:
//!
//! * the **remote control's question** (`/take`, `/remote folder`): a
//!   list of orders, drawn as a list, with no mouse at all;
//! * the **generation tiers** (`/gen`): two columns of rows, drawn as
//!   paragraphs — the pointer had nothing to hit-test;
//! * the **swarm-spawn approval**: a checkbox list whose rows wrap, so a screen
//!   row is not an item and the fixed-height geometry of the shared list does
//!   not describe it (see `swarm_row_at`).
//!
//! The held message of the peers (lote 118) joins them: two rows of answers
//! under a body that scrolls, which is exactly the shape the shared list
//! describes.

use super::modals::AppModal;
use super::App;
use crate::tui::test_env::HomeGuard;
use crate::tui::theme::Theme;
use ratatui::{backend::TestBackend, Terminal};

fn bare_app() -> App {
    let mut app = App::default();
    app.lang = crate::tui::i18n::lang_es();
    app
}

fn draw(app: &mut App) {
    let theme = Theme::default();
    let mut terminal = Terminal::new(TestBackend::new(100, 50)).unwrap();
    terminal
        .draw(|f| match app.modal.as_ref() {
            Some(AppModal::RemotePrompt(_)) => {
                crate::tui::modals::render_remote_prompt_modal(f, app, &theme)
            }
            Some(AppModal::GenerationTiers(_)) => {
                crate::tui::app_generation_tiers_modal::render_generation_tiers_modal(f, app, &theme)
            }
            Some(AppModal::PeerHeld(_)) => {
                crate::tui::app_peers::render_peer_held_modal(f, app, &theme)
            }
            _ => panic!("not one of the audited panels"),
        })
        .unwrap();
}

/// Every audit row ends the same way: the panel says where its rows were
/// drawn, and the row it names is the row drawn there.
fn assert_says_where_its_rows_are(app: &mut App, which: &str) -> crate::tui::list_view::ListGeometry {
    draw(app);
    let geometry = app
        .modal_list
        .unwrap_or_else(|| panic!("{which}: the panel must say where its rows were drawn"));
    assert_eq!(
        geometry.index_at(geometry.top),
        Some(geometry.offset),
        "{which}: the row the pointer lands on is the row it says"
    );
    geometry
}

fn point_at(app: &App, index: usize) -> (u16, u16) {
    let geometry = app.modal_list.expect("drawn");
    let slot = (index - geometry.offset) as u16;
    let x = app.modal_rendered_area.expect("drawn").x + 4;
    (x, geometry.top + slot * geometry.item_height)
}

fn remote_prompt() -> AppModal {
    use crate::tui::app_remote::{RemotePromptChoice, RemotePromptModal};
    AppModal::RemotePrompt(RemotePromptModal {
        title: "Control remoto".into(),
        question: "La sesión está en otra máquina.".into(),
        choices: vec![
            RemotePromptChoice::TakeYes,
            RemotePromptChoice::TakeNo,
            RemotePromptChoice::FolderManual,
        ],
        selected: 0,
    })
}

fn held_peer() -> AppModal {
    use crate::tui::app_peers::PeerHeldModal;
    AppModal::PeerHeld(PeerHeldModal {
        id: "m-1".into(),
        from: "casa/fix-build".into(),
        session: "sesion-1".into(),
        text: "traigo un parche".into(),
        selected: 1,
        waiting: 0,
    })
}

fn held_selected(app: &App) -> usize {
    match app.modal.as_ref() {
        Some(AppModal::PeerHeld(modal)) => modal.selected,
        _ => panic!("the held message is not open"),
    }
}

fn remote_selected(app: &App) -> usize {
    match app.modal.as_ref() {
        Some(AppModal::RemotePrompt(modal)) => modal.selected,
        _ => panic!("the remote prompt is not open"),
    }
}

/// The remote control's question is a list of orders drawn as a list. It had
/// no mouse: the pointer moved nothing and a click closed it.
#[test]
fn the_remote_prompt_says_where_its_rows_were_drawn() {
    let mut app = bare_app();
    app.modal = Some(remote_prompt());
    assert_says_where_its_rows_are(&mut app, "remote prompt");
}

#[tokio::test]
async fn the_remote_prompt_answers_the_pointer_and_one_click_runs_the_row() {
    let _home = HomeGuard::new();
    let mut app = bare_app();
    app.modal = Some(remote_prompt());
    draw(&mut app);

    let (x, y) = point_at(&app, 2);
    assert!(app.handle_modal_hover(x, y), "the highlight follows the pointer");
    assert_eq!(remote_selected(&app), 2);

    let (x, y) = point_at(&app, 1);
    app.handle_click(x, y);
    app.answer_pending_modal_click().await;
    assert!(app.modal.is_none(), "the click answered the question");

    // And it answered what Enter answers: the same row, the same words.
    let mut by_key = bare_app();
    by_key.modal = Some(remote_prompt());
    if let Some(AppModal::RemotePrompt(modal)) = by_key.modal.as_mut() {
        modal.selected = 1;
    }
    assert!(by_key
        .handle_modal_enter(crossterm::event::KeyEvent::from(
            crossterm::event::KeyCode::Enter
        ))
        .await);
    assert_eq!(
        last_notice(&app),
        last_notice(&by_key),
        "a click on a row is Enter on that row"
    );
}

fn last_notice(app: &App) -> String {
    app.active_session()
        .and_then(|session| session.messages.last())
        .map(|message| message.content.clone())
        .unwrap_or_default()
}

fn generation_tiers() -> AppModal {
    AppModal::GenerationTiers(
        crate::tui::app_generation_tiers_modal::GenerationTiersModal::new(
            Default::default(),
            Vec::new(),
        ),
    )
}

fn tiers_row(app: &App) -> usize {
    match app.modal.as_ref() {
        Some(AppModal::GenerationTiers(modal)) => modal.selected,
        _ => panic!("the generation tiers are not open"),
    }
}

fn tiers_column(app: &App) -> crate::tui::app_generation_tiers_modal::TierColumn {
    match app.modal.as_ref() {
        Some(AppModal::GenerationTiers(modal)) => modal.column,
        _ => panic!("the generation tiers are not open"),
    }
}

/// `/gen` draws its rows itself (two columns and a marker per row), so it has
/// to say where they landed before the pointer can answer; one row is two
/// lines.
#[test]
fn the_generation_tiers_say_where_their_rows_were_drawn() {
    let mut app = bare_app();
    app.modal = Some(generation_tiers());
    let geometry = assert_says_where_its_rows_are(&mut app, "generation tiers");
    assert_eq!(geometry.item_height, 2, "a tier row is its two lines");
}

#[tokio::test]
async fn the_generation_tiers_answer_the_pointer_and_one_click_changes_the_column() {
    let _home = HomeGuard::new();
    let mut app = bare_app();
    app.modal = Some(generation_tiers());
    draw(&mut app);
    assert_eq!(tiers_row(&app), 0);
    assert_eq!(
        tiers_column(&app),
        crate::tui::app_generation_tiers_modal::TierColumn::Model
    );

    let (x, y) = point_at(&app, 3);
    assert!(app.handle_modal_hover(x, y), "the highlight follows the pointer");
    assert_eq!(tiers_row(&app), 3);

    let (x, y) = point_at(&app, 3);
    app.handle_click(x, y);
    app.answer_pending_modal_click().await;
    assert_eq!(
        tiers_column(&app),
        crate::tui::app_generation_tiers_modal::TierColumn::Effort,
        "the click is Enter: it moves to the other column of that row"
    );
    assert_eq!(tiers_row(&app), 3, "and it did not move the row off the click");
}

/// The held message says where its two rows were drawn, the pointer picks one,
/// and a click answers what Enter answers.
#[test]
fn the_held_message_says_where_its_rows_were_drawn() {
    let mut app = bare_app();
    app.modal = Some(held_peer());
    assert_says_where_its_rows_are(&mut app, "held message");
}

#[tokio::test]
async fn the_held_message_answers_the_pointer_and_one_click_runs_the_row() {
    let _home = HomeGuard::new();
    let mut app = bare_app();
    app.modal = Some(held_peer());
    draw(&mut app);

    let (x, y) = point_at(&app, 0);
    assert!(app.handle_modal_hover(x, y), "the highlight follows the pointer");
    assert_eq!(held_selected(&app), 0, "the accepting row");

    let (x, y) = point_at(&app, 1);
    app.handle_click(x, y);
    app.answer_pending_modal_click().await;
    assert!(app.modal.is_none(), "the click answered it");

    // And it answered what Enter answers: the same row, the same words.
    let mut by_key = bare_app();
    by_key.modal = Some(held_peer());
    assert!(by_key
        .handle_modal_enter(crossterm::event::KeyEvent::from(
            crossterm::event::KeyCode::Enter
        ))
        .await);
    assert_eq!(
        last_notice(&app),
        last_notice(&by_key),
        "a click on a row is Enter on that row"
    );
}

/// A long list is scrolled by the wheel; these two fit, so the notch steps the
/// highlight instead of moving a `modal_scroll` nobody read.
#[test]
fn the_wheel_moves_the_highlight_of_the_audited_panels() {
    let _home = HomeGuard::new();

    let mut prompt = bare_app();
    prompt.modal = Some(remote_prompt());
    draw(&mut prompt);
    assert!(prompt.wheel_modal_list(3), "the question owns the wheel");
    assert_eq!(remote_selected(&prompt), 1);

    let mut tiers = bare_app();
    tiers.modal = Some(generation_tiers());
    draw(&mut tiers);
    assert!(tiers.wheel_modal_list(3), "the tiers own the wheel");
    assert_eq!(tiers_row(&tiers), 1);

    let mut held = bare_app();
    held.modal = Some(held_peer());
    draw(&mut held);
    assert!(held.wheel_modal_list(-3), "the held message owns the wheel");
    assert_eq!(held_selected(&held), 0, "and the notch steps its answers");
}

/// A click outside is the way out of both, as it is of every other picker.
#[test]
fn a_click_outside_closes_the_audited_panels() {
    let _home = HomeGuard::new();

    let mut prompt = bare_app();
    prompt.modal = Some(remote_prompt());
    draw(&mut prompt);
    prompt.handle_click(0, 0);
    assert!(prompt.modal.is_none(), "remote prompt: a click outside closes it");

    let mut tiers = bare_app();
    tiers.modal = Some(generation_tiers());
    draw(&mut tiers);
    tiers.handle_click(0, 0);
    assert!(
        tiers.modal.is_none(),
        "generation tiers: a click outside saves and closes"
    );

    let mut held = bare_app();
    held.modal = Some(held_peer());
    draw(&mut held);
    held.handle_click(0, 0);
    assert!(
        held.modal.is_none(),
        "held message: a click outside closes it and answers nothing"
    );
}
