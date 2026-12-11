//! Guard: one paste per modal with a text field, and it lands in that field.
//!
//! Audit 03-12, #14: «Pegar (Ctrl+V o pegado del terminal) no hace nada en los
//! selectores ni en casi ningún formulario». The chain it found only knew the
//! provider API-key step and the custom-provider form, so every other field
//! dropped the text in silence. `App::paste_text` routes with one table now;
//! these tests are that table, one row each, so a modal that grows a field (or
//! a routing line that gets deleted) fails here instead of in someone's hands.

use crate::tui::app_generation_approval::GenerationApprovalModal;
use crate::tui::app_generation_tiers_modal::GenerationTiersModal;
use crate::tui::app_key_entry::KeyEntryModal;
use crate::tui::app_sync_modal::{SyncCategory, SyncModal, SyncScreen};
use crate::tui::modals::{
    AgentFormField, AgentNewModal, AgentsListModal, ApiKeyStep, AppModal, EffortPickerKind,
    EffortPickerModal, EffortPickerOption, HelpModal, McpActionPickerModal,
    McpRegistryPickerModal, ModelPickerModal, PickerTarget, ProviderCustomField,
    ProviderCustomModal, ProviderPickerEntry, ProviderPickerModal, ProviderPickerSource,
    SessionPickerModal, SessionRename, TaskModelsModal, ThemePickerModal,
};
use crate::tui::App;
use blazer_common::generation::GenerationTiersConfig;

/// A draft in the composer, so "the paste went behind the modal" cannot pass by
/// accident: the composer must still say this afterwards.
const DRAFT: &str = "borrador";

fn app_with(modal: AppModal) -> App {
    let mut app = App::default();
    let session = app.active_session_mut().expect("default session");
    session.input = DRAFT.into();
    session.input_cursor = DRAFT.len();
    app.modal = Some(modal);
    app
}

fn assert_composer_kept_its_draft(app: &App, modal: &str) {
    assert_eq!(
        app.active_session().unwrap().input,
        DRAFT,
        "{modal}: the composer behind the modal took the paste"
    );
}

fn model_picker() -> AppModal {
    AppModal::ModelPicker(ModelPickerModal {
        title: String::new(),
        subtitle: String::new(),
        all_models: vec!["claude-sonnet-4".into(), "gpt-5.1".into()],
        model_labels: vec![None, None],
        model_capabilities: vec![Vec::new(), Vec::new()],
        kind: blazer_common::llm::ModelKind::Chat,
        model_kinds: vec![None, None],
        show_all: false,
        filtered_indices: vec![0, 1],
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        target: PickerTarget::Active,
        effort: None,
    })
}

#[test]
fn a_paste_with_the_model_picker_open_narrows_its_filter() {
    let mut app = app_with(model_picker());

    app.paste_text("gpt");

    let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "gpt");
    assert_eq!(modal.filtered_indices, vec![1]);
    assert_composer_kept_its_draft(&app, "ModelPicker");
}

#[test]
fn a_paste_with_the_effort_picker_open_narrows_its_filter() {
    let mut app = app_with(AppModal::EffortPicker(EffortPickerModal {
        title: String::new(),
        subtitle: String::new(),
        options: vec![
            EffortPickerOption {
                label: "bajo".into(),
                value: Some("low".into()),
                detail: String::new(),
            },
            EffortPickerOption {
                label: "alto".into(),
                value: Some("high".into()),
                detail: String::new(),
            },
        ],
        filtered_indices: vec![0, 1],
        filter: String::new(),
        selected: 0,
        kind: EffortPickerKind::Effort,
    }));

    app.paste_text("alto");

    let Some(AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "alto");
    assert_eq!(modal.filtered_indices, vec![1], "the list was re-filtered");
    assert_composer_kept_its_draft(&app, "EffortPicker");
}

fn provider_entry() -> ProviderPickerEntry {
    ProviderPickerEntry {
        label: "Xiaomi".into(),
        detail: String::new(),
        provider_id: "xiaomi".into(),
        current: false,
        source: ProviderPickerSource::Direct,
        api_key_configured: false,
        api_key_env: None,
        provider_kind: None,
        base_url: None,
        model_name: None,
        configured: false,
    }
}

#[test]
fn a_paste_with_the_provider_picker_open_narrows_its_filter() {
    let mut app = app_with(AppModal::ProviderPicker(ProviderPickerModal {
        title: String::new(),
        subtitle: String::new(),
        entries: vec![provider_entry()],
        filtered_indices: vec![0],
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        api_key_step: None,
        target: PickerTarget::Active,
        disabled: Vec::new(),
    }));

    app.paste_text("xiaomi");

    let Some(AppModal::ProviderPicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "xiaomi");
    assert_composer_kept_its_draft(&app, "ProviderPicker");
}

#[test]
fn a_paste_with_the_provider_key_step_open_lands_in_the_key_field() {
    let mut app = app_with(AppModal::ProviderPicker(ProviderPickerModal {
        title: String::new(),
        subtitle: String::new(),
        entries: vec![provider_entry()],
        filtered_indices: vec![0],
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        api_key_step: Some(ApiKeyStep {
            provider_id: "xiaomi".into(),
            label: "Xiaomi".into(),
            api_key_env: None,
            provider_kind: None,
            base_url: None,
            model_name: None,
            source: ProviderPickerSource::Direct,
            input: String::new(),
            cursor: 0,
            show_key: false,
        }),
        target: PickerTarget::Active,
        disabled: Vec::new(),
    }));

    app.paste_text("  sk-abc\n");

    let Some(AppModal::ProviderPicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    let step = modal.api_key_step.as_ref().expect("still asking for the key");
    assert_eq!(step.input, "sk-abc", "one line, no stray blanks");
    assert_eq!(step.cursor, "sk-abc".len());
    assert_composer_kept_its_draft(&app, "ProviderPicker key step");
}

#[test]
fn a_paste_with_the_custom_provider_form_open_lands_in_the_focused_field() {
    let mut modal = ProviderCustomModal::new();
    modal.focused_field = ProviderCustomField::BaseUrl;
    let mut app = app_with(AppModal::ProviderCustom(modal));

    app.paste_text("https://api.x.test/v1\n");

    let Some(AppModal::ProviderCustom(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.base_url, "https://api.x.test/v1");
    assert_composer_kept_its_draft(&app, "ProviderCustom");
}

#[test]
fn a_paste_with_the_session_picker_open_narrows_its_filter() {
    let mut app = app_with(AppModal::SessionPicker(SessionPickerModal {
        title: String::new(),
        subtitle: String::new(),
        entries: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        pending_delete: Some("s1".into()),
        held_elsewhere: Default::default(),
        renaming: None,
    }));

    app.paste_text("ayer");

    let Some(AppModal::SessionPicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "ayer");
    assert!(
        modal.pending_delete.is_none(),
        "typing is not confirming: an armed delete must be disarmed"
    );
    assert_composer_kept_its_draft(&app, "SessionPicker");
}

#[test]
fn a_paste_with_a_session_title_being_typed_lands_in_the_title() {
    let mut app = app_with(AppModal::SessionPicker(SessionPickerModal {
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
        renaming: Some(SessionRename {
            session_id: "s1".into(),
            input: String::new(),
        }),
    }));

    app.paste_text("nuevo título\n");

    let Some(AppModal::SessionPicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    let rename = modal.renaming.as_ref().expect("still renaming");
    assert_eq!(rename.input, "nuevo título");
    assert_eq!(modal.filter, "", "the title is not the filter");
    assert_composer_kept_its_draft(&app, "SessionPicker rename");
}

#[test]
fn a_paste_with_the_mcp_action_picker_open_narrows_its_filter() {
    let mut app = app_with(AppModal::McpActionPicker(McpActionPickerModal {
        title: String::new(),
        subtitle: String::new(),
        items: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
    }));

    app.paste_text("docker");

    let Some(AppModal::McpActionPicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "docker");
    assert_composer_kept_its_draft(&app, "McpActionPicker");
}

#[test]
fn a_paste_with_the_mcp_registry_picker_open_narrows_its_filter() {
    let mut app = app_with(AppModal::McpRegistryPicker(McpRegistryPickerModal {
        title: String::new(),
        subtitle: String::new(),
        entries: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
    }));

    app.paste_text("github\n");

    let Some(AppModal::McpRegistryPicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "github");
    assert_composer_kept_its_draft(&app, "McpRegistryPicker");
}

#[test]
fn a_paste_with_the_agents_list_open_narrows_its_filter() {
    let mut app = app_with(AppModal::AgentsList(AgentsListModal::new(Vec::new())));

    // `d` is the delete key while the filter is empty; a paste is never a key.
    app.paste_text("desktop");

    let Some(AppModal::AgentsList(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "desktop");
    assert_composer_kept_its_draft(&app, "AgentsList");
}

#[test]
fn a_paste_with_the_profile_form_open_lands_in_the_focused_field() {
    let mut form = AgentNewModal::new(Vec::new(), Vec::new(), Vec::new());
    form.focused_field = AgentFormField::Description;
    let mut app = app_with(AppModal::AgentNew(form));

    app.paste_text("revisa\nlos parches");

    let Some(AppModal::AgentNew(form)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(form.description, "revisa los parches");
    assert_eq!(form.name, "", "the paste went to the wrong field");
    assert_composer_kept_its_draft(&app, "AgentNew");
}

#[test]
fn a_paste_with_the_sync_slug_field_open_lands_in_the_name() {
    let mut app = app_with(AppModal::Sync(SyncModal {
        screen: SyncScreen::Target,
        available_slugs: Vec::new(),
        target_index: usize::MAX,
        new_slug_name: String::new(),
        category: SyncCategory::Memory,
        action: None,
        diff: Vec::new(),
        memory_diff: Vec::new(),
        selected_session_ids: Default::default(),
        selected_memory_names: Default::default(),
        error: None,
        sessions_cursor: 0,
        memory_cursor: 0,
        focused_list: crate::tui::app_sync_modal::ListFocus::Sessions,
        memory_bind_targets: Vec::new(),
        memory_bind_cursor: 0,
        memory_bind_choice: None,
        pending_pull: None,
    }));

    app.paste_text("blazer-58\n");

    let Some(AppModal::Sync(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.new_slug_name, "blazer-58", "a slug is one token");
    assert_composer_kept_its_draft(&app, "Sync");
}

#[test]
fn a_paste_with_help_open_narrows_its_filter() {
    let mut app = app_with(AppModal::Help(HelpModal {
        all: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        detail_open: false,
        pending_run: None,
    }));

    app.paste_text("copiar");

    let Some(AppModal::Help(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "copiar");
    assert_composer_kept_its_draft(&app, "Help");
}

#[test]
fn a_paste_with_the_theme_picker_open_narrows_its_filter() {
    let mut app = app_with(AppModal::ThemePicker(ThemePickerModal {
        title: String::new(),
        subtitle: String::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        original_theme_name: String::new(),
    }));

    app.paste_text("nord");

    let Some(AppModal::ThemePicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "nord");
    assert_composer_kept_its_draft(&app, "ThemePicker");
}

#[test]
fn a_paste_with_the_task_models_open_lands_in_the_model_cell() {
    let mut app = app_with(AppModal::TaskModels(TaskModelsModal::new(
        false,
        String::new(),
        Vec::new(),
    )));

    app.paste_text("openrouter:google/veo-3.1\n");

    let Some(AppModal::TaskModels(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(
        modal.model_text[modal.selected], "openrouter:google/veo-3.1",
        "a model id is one token"
    );
    assert_composer_kept_its_draft(&app, "TaskModels");
}

#[test]
fn a_paste_with_the_generation_tiers_open_lands_in_the_model_cell() {
    let mut app = app_with(AppModal::GenerationTiers(GenerationTiersModal::new(
        GenerationTiersConfig::default(),
        Vec::new(),
    )));

    app.paste_text("fal-ai/ltx-video\n");

    let Some(AppModal::GenerationTiers(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.typing.as_deref(), Some("fal-ai/ltx-video"));
    assert_composer_kept_its_draft(&app, "GenerationTiers");
}

#[test]
fn a_paste_with_the_generation_card_open_lands_in_the_prompt() {
    let mut modal = GenerationApprovalModal::new(
        "t1".into(),
        "s1".into(),
        "generate_image",
        &serde_json::json!({"prompt": "un gato", "output_path": "/tmp/gato.png"}),
        GenerationTiersConfig::default(),
    )
    .expect("a valid image proposal");
    modal.focus = crate::tui::app_generation_approval::Field::Prompt;
    let mut app = app_with(AppModal::GenerationApproval(modal));

    app.paste_text("y un perro");

    let Some(AppModal::GenerationApproval(modal)) = app.modal.as_ref() else {
        panic!("the card closed");
    };
    assert!(
        modal.proposal.prompt.ends_with("y un perro"),
        "the prompt took the paste: {}",
        modal.proposal.prompt
    );
    assert_composer_kept_its_draft(&app, "GenerationApproval");
}

#[test]
fn a_paste_with_the_key_field_open_lands_in_the_secret() {
    let mut app = app_with(AppModal::KeyEntry(KeyEntryModal::new("fal")));

    app.paste_text("  abc\ndef  \n");

    let Some(AppModal::KeyEntry(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.input, "abcdef", "a key is one token");
    assert_composer_kept_its_draft(&app, "KeyEntry");
}
