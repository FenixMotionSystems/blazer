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

/// Encargo 270 (4): the provider → model → effort flow used to push one line
/// per step — provider, then model, then effort. Now the steps say nothing
/// and the flow says ONE line when its last modal closes, with the pair and
/// the effort actually in force.
#[tokio::test]
async fn the_model_to_effort_flow_says_one_line_when_the_last_modal_closes() {
    let _home = HomeGuard::new();
    let mut app = app();
    // «deepseek» in the name gives the hand-written ladder several rungs, so
    // the effort page really opens.
    app.open_model_picker_modal(
        "Modelos",
        "",
        vec!["deepseek-v4-test".to_string()],
        None,
    );
    let before = system_notices(&app).len();

    // The model: applied, said nothing yet, effort page open.
    assert!(app.confirm_model_picker().await);
    assert!(
        matches!(&app.modal, Some(AppModal::ModelPicker(m)) if m.effort.is_some()),
        "the effort page opens after the model"
    );
    assert_eq!(
        system_notices(&app).len(),
        before,
        "no line per step: {:?}",
        system_notices(&app)
    );

    // The effort: choose the «high» rung; the last modal closes and ONE line
    // says the pair and effort actually in force.
    if let Some(AppModal::ModelPicker(m)) = app.modal.as_mut() {
        let step = m.effort.as_mut().expect("the effort page is open");
        step.selected = step
            .options
            .iter()
            .position(|option| option.value.as_deref() == Some("high"))
            .expect("the ladder offers high");
    }
    assert!(app.confirm_model_picker().await);
    assert!(app.modal.is_none(), "the last modal closed");

    let notices = system_notices(&app);
    let new = &notices[before..];
    assert_eq!(new.len(), 1, "exactly one line for the whole flow: {new:?}");
    let line = &new[0];
    assert!(
        line.contains("deepseek-v4-test"),
        "the line names the model really set: {line}"
    );
    let high = app.effort_display_label("high");
    assert!(
        line.contains(&high),
        "the line names the effort really in force ({high}): {line}"
    );
    assert_eq!(
        app.session_model_pair().0.as_deref(),
        Some("deepseek-v4-test"),
        "the model the line names is the one set"
    );
}

/// Encargo 270 (4): cancelling midway does not roll anything back, and what
/// the flow says matches what is really set — one line, not one per step and
/// not silence.
#[tokio::test]
async fn cancelling_the_flow_midway_says_what_is_really_set() {
    let _home = HomeGuard::new();
    let mut app = app();
    app.open_model_picker_modal(
        "Modelos",
        "",
        vec!["deepseek-v4-test".to_string()],
        None,
    );
    let before = system_notices(&app).len();

    // The model is applied and the effort page opens; nothing said yet.
    assert!(app.confirm_model_picker().await);
    assert_eq!(system_notices(&app).len(), before);

    // Esc backs out of the effort page, Esc again closes the picker: the flow
    // ends and says ONE line with what is really set.
    app.close_modal_from_the_key();
    assert!(
        matches!(&app.modal, Some(AppModal::ModelPicker(m)) if m.effort.is_none()),
        "the first Esc only leaves the effort page"
    );
    app.close_modal_from_the_key();
    assert!(app.modal.is_none(), "the second Esc closes the picker");

    let notices = system_notices(&app);
    let new = &notices[before..];
    assert_eq!(new.len(), 1, "one line on cancel, not one per step: {new:?}");
    assert!(
        new[0].contains("deepseek-v4-test"),
        "the cancel line names the model that really remains set: {}",
        new[0]
    );
    assert_eq!(
        app.session_model_pair().0.as_deref(),
        Some("deepseek-v4-test"),
        "the cancel changed nothing: the model stays"
    );
}

/// Encargo 270 (4): the provider step of the flow is held back too — picking
/// a provider in the picker says nothing until the flow ends, and cancelling
/// right after says the one line with the provider that really remains set.
#[tokio::test]
async fn the_provider_step_is_held_back_and_the_cancel_says_what_remains() {
    let _home = HomeGuard::new();
    let mut app = app();
    app.connection_snapshot.mode = Some("server".into());
    app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
    app.server_backend_state = Some(
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "P1",
            "activeProviderLabel": "P1",
            "activeModel": "m1",
            "providers": [
                {"id": "P1", "label": "P1", "provider": "openai", "baseUrl": "http://p1",
                 "activeModel": "m1", "models": ["m1"], "configured": true,
                 "chatSelectable": true, "source": "cloud",
                 "modelContextSizes": {"m1": 128000}},
                {"id": "P2", "label": "P2", "provider": "openai", "baseUrl": "http://p2",
                 "activeModel": "m2", "models": ["m2"], "configured": true,
                 "chatSelectable": true, "source": "cloud",
                 "modelContextSizes": {"m2": 128000}}
            ]
        }))
        .expect("the state parses"),
    );
    {
        let s = app.active_session_mut().expect("a default App has one session");
        s.provider_id = Some("P1".into());
        s.model = Some("m1".into());
    }

    app.open_provider_picker();
    let row = {
        let Some(AppModal::ProviderPicker(m)) = app.modal.as_ref() else {
            panic!("the provider picker opens");
        };
        m.filtered_indices
            .iter()
            .position(|&idx| m.entries[idx].provider_id == "P2")
            .expect("P2 is offered")
    };
    if let Some(AppModal::ProviderPicker(m)) = app.modal.as_mut() {
        m.selected = row;
    }
    let before = system_notices(&app).len();

    assert!(app.confirm_provider_picker().await);

    assert_eq!(
        app.session_model_pair(),
        (Some("m2".to_string()), Some("P2".to_string())),
        "the provider switch applied"
    );
    assert!(
        !system_notices(&app)[before..]
            .iter()
            .any(|notice| notice.contains("Proveedor de esta sesión")),
        "the provider step's own line is held back: {:?}",
        &system_notices(&app)[before..]
    );
    assert!(
        matches!(app.modal, Some(AppModal::ModelPicker(_))),
        "the flow continues into the model picker"
    );

    // Cancel right there: the flow ends and says ONE line with what remains.
    let before_close = system_notices(&app).len();
    app.close_modal_from_the_key();
    assert!(app.modal.is_none());
    let notices = system_notices(&app);
    let new = &notices[before_close..];
    assert_eq!(new.len(), 1, "one line when the flow ends: {new:?}");
    assert!(
        new[0].contains("P2") && new[0].contains("m2"),
        "the line names the pair that really remains set: {}",
        new[0]
    );
}

