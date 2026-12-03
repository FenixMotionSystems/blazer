//! Opening a picker is not news for the chat (lote 70, 03-12).
//!
//! Every `/model`, `/effort` and `/theme` used to leave a «System» row behind —
//! «Selector de modelos abierto. Usa ↑↓ y Enter…», «Selector de effort
//! abierto…» — repeating the legend the picker already wears on its own
//! border, and filling the conversation with noise. What stays in the chat is
//! the outcome of the choice, in one line.

use crate::tui::modals::AppModal;
use blazer_common::MessageRole;
use crate::tui::test_env::HomeGuard;
use crate::tui::App;

fn app() -> App {
    let mut app = App::default();
    app.lang = crate::tui::i18n::lang_es();
    app
}

fn system_notices(app: &App) -> Vec<String> {
    app.active_session()
        .map(|session| {
            session
                .messages
                .iter()
                .filter(|message| matches!(message.role, MessageRole::System))
                .map(|message| message.content.clone())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn opening_the_effort_selector_leaves_nothing_in_the_chat() {
    let _home = HomeGuard::new();
    let mut app = app();
    let before = system_notices(&app);

    app.handle_command("/effort");

    assert!(
        matches!(app.modal, Some(AppModal::EffortPicker(_))),
        "the selector opens"
    );
    assert_eq!(system_notices(&app), before, "and says nothing in the chat");
}

#[test]
fn opening_the_theme_picker_leaves_nothing_in_the_chat() {
    let _home = HomeGuard::new();
    let mut app = app();
    let before = system_notices(&app);

    app.handle_command("/theme");

    assert!(matches!(app.modal, Some(AppModal::ThemePicker(_))));
    assert_eq!(system_notices(&app), before);
}

#[test]
fn opening_the_model_picker_leaves_nothing_in_the_chat() {
    let mut app = app();
    let before = system_notices(&app);

    let said = app.open_model_picker_modal(
        "Modelos",
        "",
        vec!["vendor/alpha".to_string(), "vendor/beta".to_string()],
        None,
    );
    app.push_system_message(said);

    assert!(matches!(app.modal, Some(AppModal::ModelPicker(_))));
    assert_eq!(system_notices(&app), before);
}

/// The choice is what stays: one notice, one line.
#[test]
fn choosing_an_effort_leaves_one_line() {
    let _home = HomeGuard::new();
    let mut app = app();
    app.handle_command("/effort");
    let before = system_notices(&app).len();

    assert!(app.confirm_effort_picker());

    let notices = system_notices(&app);
    assert_eq!(notices.len(), before + 1, "{notices:?}");
    let outcome = notices.last().unwrap();
    assert!(!outcome.trim().contains('\n'), "one line: {outcome:?}");
}

/// Choosing a model opens the effort selector straight after: the model's line
/// stays, the selector's announcement does not.
#[tokio::test]
async fn choosing_a_model_leaves_its_line_and_not_the_effort_selectors() {
    let _home = HomeGuard::new();
    let mut app = app();
    app.open_model_picker_modal(
        "Modelos",
        "",
        vec!["vendor/alpha".to_string(), "vendor/beta".to_string()],
        None,
    );
    let before = system_notices(&app).len();

    assert!(app.confirm_model_picker().await);

    let notices = system_notices(&app);
    let new: Vec<_> = notices[before..].to_vec();
    assert!(
        new.iter().all(|notice| !notice.contains("Selector de")),
        "no picker announcement: {new:?}"
    );
    assert_eq!(new.len(), 1, "only the model's outcome: {new:?}");
}
