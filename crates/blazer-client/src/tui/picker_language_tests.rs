//! Lote 73, third task: opening one of the pickers the lot brought in says
//! nothing in the chat, and the four of them speak one language at a time.
//!
//! Lote 70 made "opening a picker is not a chat notice" a rule: the answer
//! belongs on the picker's own border, not in the transcript the person is
//! reading. And every line of screen text is born in both languages — a row
//! that says «(heredado)» in the middle of an English session is a bug of the
//! same kind as a missing word.

use super::modals::AppModal;
use super::App;
use crate::tui::test_env::HomeGuard;
use crate::tui::theme::Theme;
use ratatui::{backend::TestBackend, Terminal};

fn app_in(lang: unic_langid::LanguageIdentifier) -> App {
    let mut app = App::default();
    app.lang = lang;
    app
}

fn said(role: crate::tui::MessageRole, text: &str) -> crate::tui::ChatMessage {
    crate::tui::ChatMessage {
        id: uuid::Uuid::new_v4().to_string(),
        role,
        content: text.to_string(),
        thinking: None,
        tools: vec![],
        attachments: vec![],
        kind: None,
        timestamp: chrono::Utc::now().into(),
    }
}

fn app_with_a_conversation(lang: unic_langid::LanguageIdentifier) -> App {
    use crate::tui::MessageRole;
    let mut app = app_in(lang);
    if let Some(session) = app.active_session_mut() {
        session.messages = vec![
            said(MessageRole::User, "uno"),
            said(MessageRole::Assistant, "dos"),
        ];
    }
    app
}

fn profile(name: &str) -> crate::tui::agents_config_io::ProfileEntry {
    crate::tui::agents_config_io::ProfileEntry {
        name: name.to_string(),
        display_name: Some(format!("Perfil {name}")),
        base: "general".to_string(),
        provider: Some("local".to_string()),
        model: Some("m1".to_string()),
        description: None,
    }
}

fn app_with_the_agents_list(lang: unic_langid::LanguageIdentifier) -> App {
    let mut app = app_in(lang);
    app.modal = Some(AppModal::AgentsList(
        crate::tui::modals::AgentsListModal::new(vec![profile("uno"), profile("dos")]),
    ));
    app
}

fn app_with_the_task_rows(lang: unic_langid::LanguageIdentifier) -> App {
    let mut app = app_in(lang);
    let options = (0..7)
        .map(|_| {
            (
                vec!["(heredado)".to_string(), "local".to_string()],
                vec![("local".to_string(), vec!["m1".to_string()])],
            )
        })
        .collect();
    app.modal = Some(AppModal::TaskModels(
        crate::tui::modals::TaskModelsModal::new(false, "TUI local".into(), options),
    ));
    app
}

/// Every notice the chat has shown, one per line.
fn notices(app: &App) -> String {
    app.active_session()
        .map(|session| {
            session
                .messages
                .iter()
                .filter(|message| matches!(message.role, crate::tui::MessageRole::System))
                .map(|message| message.content.clone())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Lote 70's rule, for the four this lot brought in: opening one of them is
/// not news, and the chat must not scroll for it.
#[test]
fn opening_a_picker_says_nothing_in_the_chat() {
    let _home = HomeGuard::new();
    let lang = crate::tui::i18n::lang_es();

    for open in ["/tools", "/models"] {
        let mut app = app_in(lang.clone());
        let before = notices(&app);
        app.handle_command(open);
        assert!(app.modal.is_some(), "{open} opens");
        assert_eq!(notices(&app), before, "{open}: opening it is not a chat notice");
    }

    let mut rewind = app_with_a_conversation(lang.clone());
    let before = notices(&rewind);
    rewind.handle_command("/rewind");
    assert!(matches!(rewind.modal, Some(AppModal::RewindPicker(_))), "/rewind opens");
    assert_eq!(notices(&rewind), before, "/rewind: opening it is not a chat notice");

    let mut agents = app_in(lang);
    let before = notices(&agents);
    agents.handle_command("/agents");
    assert!(
        matches!(agents.modal, Some(AppModal::AgentsList(_))),
        "/agents opens"
    );
    assert_eq!(notices(&agents), before, "/agents: opening it is not a chat notice");
}

/// Paint whichever of the four is open and return the screen as one string.
fn screen(app: &mut App) -> String {
    let theme = Theme::default();
    let mut terminal = Terminal::new(TestBackend::new(110, 50)).unwrap();
    terminal
        .draw(|f| match app.modal.as_ref() {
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
            _ => panic!("not one of the four"),
        })
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The four panels, painted in both languages, with the words of the other
/// one looked for as whole tokens. A row that leaks the other language is a
/// mixed screen, whatever the rest of it says.
#[test]
fn the_four_panels_speak_one_language_at_a_time() {
    let _home = HomeGuard::new();
    let foreign_in_es = [
        "inherited",
        "provider",
        "prepared",
        "written",
        "reviewer",
        "model",
        "effort",
        "main",
    ];
    let foreign_in_en = [
        "heredado",
        "proveedor",
        "preparado",
        "escrito",
        "revisor",
        "modelo",
        "esfuerzo",
        "título",
        "filtro",
        "visión",
        "decida",
        "principal",
    ];

    let mut leaks: Vec<String> = Vec::new();
    for (lang, foreign) in [
        (crate::tui::i18n::lang_es(), &foreign_in_es[..]),
        (crate::tui::i18n::lang_en(), &foreign_in_en[..]),
    ] {
        let mut panels: Vec<(&str, App)> = Vec::new();

        let mut rewind = app_with_a_conversation(lang.clone());
        rewind.handle_command("/rewind");
        panels.push(("/rewind", rewind));

        let mut tools = app_in(lang.clone());
        tools.handle_command("/tools");
        panels.push(("/tools", tools));

        panels.push(("/agents", app_with_the_agents_list(lang.clone())));
        panels.push(("/models", app_with_the_task_rows(lang.clone())));

        for (name, mut app) in panels {
            let text = screen(&mut app).to_lowercase();
            let found: Vec<&str> = foreign
                .iter()
                .copied()
                .filter(|word| {
                    text.split(|c: char| !c.is_alphanumeric())
                        .any(|token| token == *word)
                })
                .collect();
            if !found.is_empty() {
                leaks.push(format!("{lang:?}/{name}: {found:?}"));
            }
        }
    }
    assert!(
        leaks.is_empty(),
        "mixed languages on the pickers of lote 73: {leaks:#?}"
    );
}
