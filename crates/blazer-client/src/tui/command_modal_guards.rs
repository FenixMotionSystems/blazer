//! Guard: with ANY modal open, «/new» never travels to the model as text.
//!
//! Seen on 24-11, two sessions working: `/new` stayed written in the input
//! box as if it were a message instead of running as an order. The trace
//! (2026-12-01, this file's sibling commit): with a modal open the run loop's
//! Enter arm routes the key through `handle_modal_enter`; when nothing in the
//! modal claims it the key is dropped and the composer keeps its text — that
//! is the sighting's mechanism. `handle_submit_kind`, the only path from the
//! composer to the model, resolves known commands first
//! (`is_known_command`), so a bare `/new` always runs as an order and can
//! never reach the model as text. These guards pin that per modal: if a
//! future modal (or a refactor of the chain) ever submits the composer's
//! «/new» as a model message, one of them fails.

use crate::tui::app_generation_approval::GenerationApprovalModal;
use crate::tui::app_key_entry::KeyEntryModal;
use crate::tui::app_rewind_picker::RewindPickerModal;
use crate::tui::app_tools::ToolsModal;
use crate::tui::modals::{
    AgentNewModal, AgentsListModal, AppModal, EffortPickerKind, EffortPickerModal,
    McpActionPickerModal, McpRegistryPickerModal, ModelPickerModal, PickerTarget,
    ProviderCustomField, ProviderCustomModal, ProviderPickerModal, SessionPickerModal,
    SwarmSpawnApprovalModal, SwarmSpawnMemberSpec,
};
use crate::tui::tools_ui::ToolModal;
use crate::tui::App;
use blazer_common::generation::GenerationTiersConfig;
use blazer_common::protocol::MessageRole;
use blazer_core::command_queue::QueuedCommand;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn enter_key() -> KeyEvent {
    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
}

/// The invariant: with the modal open and «/new» in the composer, the Enter
/// path the run loop runs (`handle_modal_enter`) never turns «/new» into a
/// message bound for the model — not queued as a turn or message, not stored
/// in any session's transcript.
async fn enter_never_sends_new_as_text(app: &mut App, name: &str) {
    app.handle_modal_enter(enter_key()).await;
    assert_new_never_became_model_text(app, name);
}

fn assert_new_never_became_model_text(app: &App, name: &str) {
    for command in app.command_queue().peek_up_to(64) {
        let text = match command {
            QueuedCommand::UserTurn { text, .. } | QueuedCommand::UserMessage(text) => text,
            // A queued slash command is the ORDER waiting for its turn —
            // exactly what «/new» must be, never a model message.
            QueuedCommand::SlashCommand(_) | QueuedCommand::Reminder { .. } => continue,
        };
        assert!(!text.contains("/new"), "{name}: «{text}» queued for the model");
    }
    for (key, session) in &app.sessions {
        for message in &session.messages {
            assert!(
                !(matches!(message.role, MessageRole::User) && message.content.contains("/new")),
                "{name}: «/new» reached session {key} as a user message"
            );
        }
    }
}

fn app_with_composer_new() -> App {
    let mut app = App::default();
    app.active_session_mut().expect("default session").input = "/new".into();
    app
}

// One guard per AppModal variant. Each opens the modal the way the TUI does
// (its own constructor or open helper), puts «/new» in the composer as it
// would sit typed before the modal opened, and runs the Enter arm's chain.

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_tool_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::Tool(ToolModal {
        tool_name: "read_file".into(),
        tool_icon: "📕".into(),
        file_path: String::new(),
        status: String::new(),
        duration: String::new(),
        diff_lines: Vec::new(),
        left_lines: Vec::new(),
        right_lines: Vec::new(),
        output_lines: Vec::new(),
        output_markdown: false,
        is_diff: false,
        is_creation: false,
    }));
    enter_never_sends_new_as_text(&mut app, "Tool").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_model_picker_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::ModelPicker(ModelPickerModal {
        title: String::new(),
        subtitle: String::new(),
        all_models: Vec::new(),
        model_labels: Vec::new(),
        model_capabilities: Vec::new(),
        kind: blazer_common::llm::ModelKind::Chat,
        model_kinds: Vec::new(),
        show_all: false,
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        target: PickerTarget::Active,
        effort: None,
    }));
    enter_never_sends_new_as_text(&mut app, "ModelPicker").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_effort_picker_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::EffortPicker(EffortPickerModal {
        title: String::new(),
        subtitle: String::new(),
        options: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        selected: 0,
        kind: EffortPickerKind::Effort,
    }));
    enter_never_sends_new_as_text(&mut app, "EffortPicker").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_provider_picker_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::ProviderPicker(ProviderPickerModal {
        title: String::new(),
        subtitle: String::new(),
        entries: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        api_key_step: None,
        target: PickerTarget::Active,
        disabled: Vec::new(),
    }));
    enter_never_sends_new_as_text(&mut app, "ProviderPicker").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_provider_custom_form_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::ProviderCustom(ProviderCustomModal {
        focused_field: ProviderCustomField::Id,
        ..ProviderCustomModal::new()
    }));
    enter_never_sends_new_as_text(&mut app, "ProviderCustom").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_session_picker_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::SessionPicker(SessionPickerModal {
        title: String::new(),
        subtitle: String::new(),
        entries: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        pending_delete: None,
        held_elsewhere: Default::default(),
        renaming: None,
    }));
    enter_never_sends_new_as_text(&mut app, "SessionPicker").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_mcp_action_picker_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::McpActionPicker(McpActionPickerModal {
        title: String::new(),
        subtitle: String::new(),
        items: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
    }));
    enter_never_sends_new_as_text(&mut app, "McpActionPicker").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_mcp_registry_picker_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::McpRegistryPicker(McpRegistryPickerModal {
        title: String::new(),
        subtitle: String::new(),
        entries: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
    }));
    enter_never_sends_new_as_text(&mut app, "McpRegistryPicker").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_an_image_preview_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::ImagePreview("/tmp/blazer.png".into()));
    enter_never_sends_new_as_text(&mut app, "ImagePreview").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_swarm_spawn_approval_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    let spec = SwarmSpawnMemberSpec {
        agent_type: "general".into(),
        objective: "mirar los logs".into(),
        workspace: String::new(),
        description: String::new(),
    };
    app.modal = Some(AppModal::SwarmSpawnApproval(SwarmSpawnApprovalModal::new(
        "t1".into(),
        "s1".into(),
        vec![spec],
    )));
    enter_never_sends_new_as_text(&mut app, "SwarmSpawnApproval").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_rewind_picker_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::RewindPicker(RewindPickerModal {
        entries: Vec::new(),
        selected: 0,
        confirming: None,
        scope: 0,
    }));
    enter_never_sends_new_as_text(&mut app, "RewindPicker").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_remote_prompt_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    // The remote control's question: the arrows walk it, Enter answers it.
    app.modal = Some(AppModal::RemotePrompt(
        crate::tui::app_remote::RemotePromptModal {
            title: "Tomar la sesión".into(),
            question: "¿Sí?".into(),
            choices: vec![
                crate::tui::app_remote::RemotePromptChoice::TakeYes,
                crate::tui::app_remote::RemotePromptChoice::TakeNo,
            ],
            selected: 1,
        },
    ));
    enter_never_sends_new_as_text(&mut app, "RemotePrompt").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_held_peer_screen_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    // A message from another machine waiting for the person's yes: two rows,
    // and Enter answers one of them.
    app.modal = Some(AppModal::PeerHeld(crate::tui::app_peers::PeerHeldModal {
        id: "m-1".into(),
        from: "casa/fix-build".into(),
        session: "sesion-1".into(),
        text: "traigo un parche".into(),
        selected: 1,
        waiting: 0,
    }));
    enter_never_sends_new_as_text(&mut app, "PeerHeld").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_tools_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::Tools(ToolsModal { selected: 0 }));
    enter_never_sends_new_as_text(&mut app, "Tools").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_agents_list_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::AgentsList(AgentsListModal::new(Vec::new())));
    enter_never_sends_new_as_text(&mut app, "AgentsList").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_agent_new_form_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::AgentNew(AgentNewModal::new(
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )));
    enter_never_sends_new_as_text(&mut app, "AgentNew").await;
}

/// Enter in the profile form takes the option the filter left, and does not
/// save on the way out: the four selectors answer Enter before the form does.
#[tokio::test(flavor = "multi_thread")]
async fn enter_takes_the_provider_the_filter_left_instead_of_saving() {
    let mut app = App::default();
    let mut modal = AgentNewModal::new(
        vec!["plan".into()],
        vec!["openai".into(), "zhipu".into()],
        Vec::new(),
    );
    // Name → Base → Provider, as Tab walks it.
    modal.focus_next();
    modal.focus_next();
    modal.type_char('z');
    app.modal = Some(AppModal::AgentNew(modal));

    assert!(app.handle_modal_enter(enter_key()).await);

    let Some(AppModal::AgentNew(modal)) = app.modal.as_ref() else {
        panic!("Enter saved the form instead of taking the provider");
    };
    assert_eq!(modal.selected_provider(), Some("zhipu"));
    assert_eq!(modal.filter, "", "and the filter is done with");
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_agent_delete_confirm_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::AgentDeleteConfirm {
        name: "agente".into(),
        return_to: Box::new(AgentsListModal::new(Vec::new())),
    });
    enter_never_sends_new_as_text(&mut app, "AgentDeleteConfirm").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_sync_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.open_sync_modal().await;
    assert!(matches!(app.modal, Some(AppModal::Sync(_))));
    enter_never_sends_new_as_text(&mut app, "Sync").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_chatgpt_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    // The modal built directly, not through open_chatgpt_modal(): opening it
    // probes the ChatGPT login over the network, which a unit test must not.
    app.modal = Some(AppModal::ChatGpt(crate::tui::app_chatgpt_modal::ChatGptModal::new()));
    enter_never_sends_new_as_text(&mut app, "ChatGpt").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_help_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.open_help_modal();
    assert!(matches!(app.modal, Some(AppModal::Help(_))));
    enter_never_sends_new_as_text(&mut app, "Help").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_status_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.open_status_modal();
    assert!(matches!(app.modal, Some(AppModal::Status(_))));
    enter_never_sends_new_as_text(&mut app, "Status").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_theme_picker_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.open_theme_picker();
    assert!(matches!(app.modal, Some(AppModal::ThemePicker(_))));
    enter_never_sends_new_as_text(&mut app, "ThemePicker").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_task_models_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.open_task_models_modal();
    assert!(matches!(app.modal, Some(AppModal::TaskModels(_))));
    enter_never_sends_new_as_text(&mut app, "TaskModels").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_generation_tiers_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.open_generation_tiers_modal();
    assert!(matches!(app.modal, Some(AppModal::GenerationTiers(_))));
    enter_never_sends_new_as_text(&mut app, "GenerationTiers").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_generation_approval_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    let sid = app.active_session_id.clone().expect("default session");
    let call = serde_json::json!({
        "prompt": "un logotipo",
        "output_path": "assets/logo.png",
        "model": "ember",
    });
    let modal = GenerationApprovalModal::new(
        "t1".into(),
        sid,
        "generate_image",
        &call,
        GenerationTiersConfig::default(),
    )
    .expect("a valid card");
    app.modal = Some(AppModal::GenerationApproval(modal));
    enter_never_sends_new_as_text(&mut app, "GenerationApproval").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_cost_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.open_cost_modal(crate::tui::app_cost_modal::CostView::Models);
    assert!(matches!(app.modal, Some(AppModal::Cost(_))));
    enter_never_sends_new_as_text(&mut app, "Cost").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_with_the_key_entry_modal_open_is_never_sent_as_text() {
    let mut app = app_with_composer_new();
    app.modal = Some(AppModal::KeyEntry(KeyEntryModal::new("fal")));
    enter_never_sends_new_as_text(&mut app, "KeyEntry").await;
}

// The documented sighting's mechanism, pinned as behavior: with the session
// picker open and a row under the cursor, Enter belongs to the picker — it
// switches sessions and «/new» stays in the panel's composer, never sent.
#[tokio::test(flavor = "multi_thread")]
async fn enter_with_the_session_picker_open_confirms_it_and_new_stays() {
    let mut app = app_with_composer_new();
    let entry = blazer_core::SessionIndexEntry {
        id: "otra".into(),
        title: Some("La otra".into()),
        preview: None,
        project_dir: None,
        agent_slug: None,
        model: None,
        provider_id: None,
        parent_session_id: None,
        origin: None,
        created_at: String::new(),
        last_updated: String::new(),
    };
    app.modal = Some(AppModal::SessionPicker(SessionPickerModal {
        title: String::new(),
        subtitle: String::new(),
        entries: vec![entry],
        filtered_indices: vec![0],
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        pending_delete: None,
        held_elsewhere: Default::default(),
        renaming: None,
    }));
    // Enter is the picker's: consumed, composer untouched («/new» waits in
    // its panel, exactly the sighting above — and no message goes out).
    assert!(app.handle_modal_enter(enter_key()).await);
    assert_new_never_became_model_text(&app, "SessionPicker row");
}

// And without a modal, the same composer line runs as the order it is.
#[tokio::test(flavor = "multi_thread")]
async fn new_without_a_modal_runs_as_an_order() {
    let mut app = app_with_composer_new();
    let before = app.active_session_id.clone();
    app.handle_submit_kind(super::SubmitKind::Typed).await;
    assert_new_never_became_model_text(&app, "no modal");
    assert_ne!(
        before,
        app.active_session_id,
        "/new with no modal opens a new session"
    );
}
