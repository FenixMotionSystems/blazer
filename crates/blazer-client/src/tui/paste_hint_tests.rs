//! Guard: the empty-paste notice is the composer's, and only the composer's.
//!
//! The notice («El pegado llegó vacío…», `paste-empty-hint`) exists because
//! Windows Terminal and VS Code keep Ctrl+V for themselves: with an image and
//! no text on the clipboard they send an empty paste, and the notice names
//! Alt+V as the way out. It is about the *composer* arriving empty.
//!
//! Audit 03-12, #14/#15 and this lot's `paste-hint-only-when-empty`: a paste
//! aimed at a modal must never raise it. On the old chain that was true by
//! accident (the notice was behind `modal.is_none()`), while the paste itself
//! was dropped in silence; with one routing table the rule has to be explicit,
//! or the next modal added to it will tell the person their paste failed when
//! it did not.
//!
//! The table below is deliberately one modal per *shape*: one that takes the
//! paste into a field, one that refuses it, one with no field at all, and the
//! one whose `q`/`Esc` made it look special. `paste_text`'s early return is the
//! same line for every variant, and `paste_per_modal_tests` already pins which
//! field each modal takes the paste into.

use crate::tui::app_tools::ToolsModal;
use crate::tui::modals::{AppModal, HelpModal, ModelPickerModal, PickerTarget};
use crate::tui::paste::Clipboard;
use crate::tui::App;

/// A clipboard with nothing on it, which is what an image-only clipboard looks
/// like to a terminal that swallowed the paste.
struct NoImage;

impl Clipboard for NoImage {
    fn text(&mut self) -> Option<String> {
        None
    }

    fn image(&mut self) -> Result<String, String> {
        Err("no image".to_string())
    }
}

fn model_picker() -> AppModal {
    AppModal::ModelPicker(ModelPickerModal {
        title: String::new(),
        subtitle: String::new(),
        all_models: vec!["gpt-5.1".into()],
        model_labels: vec![None],
        model_capabilities: vec![Vec::new()],
        kind: blazer_common::llm::ModelKind::Chat,
        model_kinds: vec![None],
        show_all: false,
        filtered_indices: vec![0],
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        target: PickerTarget::Active,
        effort: None,
    })
}

fn help_with_an_entry_open() -> AppModal {
    AppModal::Help(HelpModal {
        all: Vec::new(),
        filtered_indices: Vec::new(),
        filter: String::new(),
        regex_error: None,
        selected: 0,
        scroll: 0,
        detail_open: true,
        pending_run: None,
    })
}

fn raised_the_empty_paste_notice(app: &App) -> bool {
    let notice = crate::tui::i18n::t_simple(&app.lang, "paste-empty-hint").to_string();
    app.toasts.iter().any(|toast| toast.body == notice)
}

fn app_with(modal: Option<AppModal>) -> App {
    let mut app = App::default();
    app.active_session_mut().expect("default session");
    app.modal = modal;
    app
}

#[test]
fn an_empty_paste_is_told_about_when_the_composer_is_the_one_receiving_it() {
    let mut app = app_with(None);

    app.paste_text_with("", &mut NoImage);

    assert!(
        raised_the_empty_paste_notice(&app),
        "the composer got nothing: that is exactly what the notice is for"
    );
}

#[test]
fn a_paste_with_text_in_the_composer_is_not_a_failed_paste() {
    let mut app = app_with(None);

    app.paste_text_with("una línea", &mut NoImage);

    assert_eq!(app.active_session().unwrap().input, "una línea");
    assert!(!raised_the_empty_paste_notice(&app));
}

#[test]
fn a_paste_a_modal_takes_into_its_field_raises_no_notice() {
    let mut app = app_with(Some(model_picker()));

    app.paste_text_with("gpt", &mut NoImage);

    let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
        panic!("the modal closed");
    };
    assert_eq!(modal.filter, "gpt", "the field took it");
    assert!(
        !raised_the_empty_paste_notice(&app),
        "the paste went to a modal: there is nothing to tell the composer about"
    );
}

#[test]
fn a_paste_a_modal_refuses_raises_no_notice_either() {
    // An entry is open in /help: there is no filter on screen, so the paste is
    // not the help's — and still not the composer's.
    let mut app = app_with(Some(help_with_an_entry_open()));

    app.paste_text_with("copiar", &mut NoImage);

    assert_eq!(
        app.active_session().unwrap().input,
        "",
        "the composer behind the modal must not take it"
    );
    assert!(!raised_the_empty_paste_notice(&app));
}

#[test]
fn an_empty_paste_with_a_modal_open_raises_no_notice() {
    let modals = [
        ("a picker with a filter", model_picker()),
        ("/help with an entry open", help_with_an_entry_open()),
        ("a panel with no field", AppModal::Tools(ToolsModal { selected: 0 })),
        ("an image preview", AppModal::ImagePreview("/tmp/blazer.png".into())),
    ];
    for (name, modal) in modals {
        let mut app = app_with(Some(modal));

        // An empty paste is what a terminal that keeps Ctrl+V leaves behind.
        app.paste_text_with("", &mut NoImage);

        assert!(
            !raised_the_empty_paste_notice(&app),
            "{name}: the notice is the composer's, not a modal's"
        );
        assert_eq!(
            app.active_session().unwrap().input,
            "",
            "{name}: nothing may fall through to the composer"
        );
    }
}
