//! The orders whose argument is a closed list — `/toolmode`, `/apiformat`,
//! `/extras` and `/permisos` — open the TUI's plain list-of-values modal when
//! they get no argument. That is the selector `/effort` uses
//! (`AppModal::EffortPicker`), borrowed here instead of a new widget: same
//! frame, same filter, same keys.
//!
//! Every choice ends up running the order it stands for, so what the picker
//! does and what typing the command does can never drift apart.

use super::modals::{
    AppModal, EffortPickerKind, EffortPickerModal, EffortPickerOption, PermissionLevel,
    PermissionRuleEntry,
};
use super::{App, CommandPriority, QueuedCommand};
use blazer_common::connectors::{ConnectorsConfig, CONNECTORS};
use blazer_common::llm::ToolMode;
use blazer_common::permission_rules::{PermissionRules, RuleKind};
use std::path::PathBuf;

impl App {
    /// Borrow `/effort`'s selector for a closed list.
    fn open_choice_picker(
        &mut self,
        kind: EffortPickerKind,
        title: String,
        subtitle: String,
        options: Vec<EffortPickerOption>,
    ) {
        self.modal = Some(AppModal::EffortPicker(EffortPickerModal {
            title,
            subtitle,
            filtered_indices: (0..options.len()).collect(),
            options,
            filter: String::new(),
            selected: 0,
            kind,
        }));
        self.modal_scroll = 0;
    }

    /// One row of a closed list: what it is called, the word the order takes,
    /// what it means, and a mark when it is the one in force.
    fn choice_option(
        &self,
        label: &str,
        value: &str,
        detail: &str,
        current: bool,
    ) -> EffortPickerOption {
        let mut detail = detail.to_string();
        if current {
            detail.push_str(" · ");
            detail.push_str(&crate::tr!(self, "choice-current"));
        }
        EffortPickerOption {
            label: label.to_string(),
            value: Some(value.to_string()),
            detail,
        }
    }

    /// `/toolmode` with no argument: the three modes, the one in force marked.
    pub(super) fn open_toolmode_picker(&mut self) {
        let current = self.current_tool_mode().map(tool_mode_word);
        let options = vec![
            self.choice_option(
                &crate::tr!(self, "toolmode-native"),
                "native",
                &crate::tr!(self, "toolmode-native-hint"),
                current == Some("native"),
            ),
            self.choice_option(
                &crate::tr!(self, "toolmode-text"),
                "text",
                &crate::tr!(self, "toolmode-text-hint"),
                current == Some("text"),
            ),
            self.choice_option(
                &crate::tr!(self, "toolmode-auto"),
                "auto",
                &crate::tr!(self, "toolmode-auto-hint"),
                current == Some("auto"),
            ),
        ];
        self.open_choice_picker(
            EffortPickerKind::ToolMode,
            crate::tr!(self, "toolmode-picker-title").into_owned(),
            crate::tr!(self, "toolmode-picker-subtitle").into_owned(),
            options,
        );
    }

    /// `/apiformat` with no argument: the wire formats this build speaks.
    pub(super) fn open_api_format_picker(&mut self) {
        let current = self.resolved_api_format_snapshot();
        let options = vec![
            self.choice_option(
                "openai",
                "openai",
                &crate::tr!(self, "apiformat-openai-hint"),
                current == "openai",
            ),
            self.choice_option(
                "anthropic",
                "anthropic",
                &crate::tr!(self, "apiformat-anthropic-hint"),
                current == "anthropic",
            ),
            self.choice_option(
                "responses",
                "responses",
                &crate::tr!(self, "apiformat-responses-hint"),
                current == "responses",
            ),
        ];
        self.open_choice_picker(
            EffortPickerKind::ApiFormat,
            crate::tr!(self, "apiformat-picker-title").into_owned(),
            crate::tr!(self, "apiformat-current", format = current).into_owned(),
            options,
        );
    }

    /// `/extras` with no argument: the connectors, each with its state. Picking
    /// one asks for its value, which is the `on|off` that used to be typed.
    pub(super) fn open_extras_picker(&mut self) {
        let Some(path) = ConnectorsConfig::home_path() else {
            let message = crate::tr!(self, "extras-no-home").into_owned();
            self.push_system_message(message);
            return;
        };
        let config = ConnectorsConfig::load_from(&path);
        let options: Vec<EffortPickerOption> = CONNECTORS
            .iter()
            .map(|connector| EffortPickerOption {
                label: connector.name.to_string(),
                value: Some(connector.id.to_string()),
                detail: format!(
                    "{} · {}",
                    connector.id,
                    connector_state_label(&self.lang, config.is_enabled(connector.id))
                ),
            })
            .collect();
        self.open_choice_picker(
            EffortPickerKind::ExtrasConnector,
            crate::tr!(self, "extras-picker-title").into_owned(),
            crate::tr!(self, "extras-picker-subtitle").into_owned(),
            options,
        );
    }

    fn open_extras_toggle_picker(&mut self, id: &str, name: &str) {
        let Some(path) = ConnectorsConfig::home_path() else {
            let message = crate::tr!(self, "extras-no-home").into_owned();
            self.push_system_message(message);
            return;
        };
        let on = ConnectorsConfig::load_from(&path).is_enabled(id);
        let options = vec![
            self.choice_option(
                &connector_state_label(&self.lang, true),
                "on",
                &crate::tr!(self, "extras-on-hint"),
                on,
            ),
            self.choice_option(
                &connector_state_label(&self.lang, false),
                "off",
                &crate::tr!(self, "extras-off-hint"),
                !on,
            ),
        ];
        self.open_choice_picker(
            EffortPickerKind::ExtrasToggle { id: id.to_string() },
            name.to_string(),
            crate::tr!(self, "extras-toggle-subtitle").into_owned(),
            options,
        );
    }

    /// `/permisos` with no argument: the rules already in place, each with the
    /// list it belongs to. Picking one asks which list it should be in.
    pub(super) fn open_permission_picker(&mut self) {
        let entries = self.permission_rule_entries();
        if entries.is_empty() {
            // Nothing to change yet: the listing says where rules come from.
            let message = self.permissions_command("");
            self.push_system_message(message);
            return;
        }
        let options: Vec<EffortPickerOption> = entries
            .iter()
            .map(|entry| EffortPickerOption {
                label: entry.rule.clone(),
                value: Some(entry.rule.clone()),
                detail: format!(
                    "{} · {}",
                    permission_level_label(&self.lang, entry.level),
                    permission_kind_label(&self.lang, entry.kind)
                ),
            })
            .collect();
        self.open_choice_picker(
            EffortPickerKind::PermissionRule { entries },
            crate::tr!(self, "perm-picker-title").into_owned(),
            crate::tr!(self, "perm-picker-subtitle").into_owned(),
            options,
        );
    }

    fn open_permission_kind_picker(&mut self, level: PermissionLevel, rule: &str) {
        let current = Self::permission_path(level)
            .map(|path| PermissionRules::load_from(&path))
            .and_then(|rules| {
                [RuleKind::Deny, RuleKind::Ask, RuleKind::Allow]
                    .into_iter()
                    .find(|kind| rules.list(*kind).iter().any(|known| known == rule))
            });
        let options = vec![
            self.choice_option(
                &permission_kind_label(&self.lang, RuleKind::Deny),
                "deny",
                &crate::tr!(self, "perm-deny-hint"),
                current == Some(RuleKind::Deny),
            ),
            self.choice_option(
                &permission_kind_label(&self.lang, RuleKind::Ask),
                "ask",
                &crate::tr!(self, "perm-ask-hint"),
                current == Some(RuleKind::Ask),
            ),
            self.choice_option(
                &permission_kind_label(&self.lang, RuleKind::Allow),
                "allow",
                &crate::tr!(self, "perm-allow-hint"),
                current == Some(RuleKind::Allow),
            ),
        ];
        self.open_choice_picker(
            EffortPickerKind::PermissionKind {
                level,
                rule: rule.to_string(),
            },
            crate::tr!(self, "perm-kind-title", rule = rule).into_owned(),
            crate::tr!(self, "perm-kind-subtitle").into_owned(),
            options,
        );
    }

    /// Every rule on this machine: the person's own file first, then the
    /// project's.
    fn permission_rule_entries(&self) -> Vec<PermissionRuleEntry> {
        let mut entries = Vec::new();
        for (level, path) in [
            (PermissionLevel::User, PermissionRules::user_path()),
            (
                PermissionLevel::Project,
                Some(PermissionRules::project_path(&Self::current_workspace_dir())),
            ),
        ] {
            let Some(path) = path else {
                continue;
            };
            let rules = PermissionRules::load_from(&path);
            for kind in [RuleKind::Deny, RuleKind::Ask, RuleKind::Allow] {
                for rule in rules.list(kind) {
                    entries.push(PermissionRuleEntry {
                        level,
                        rule: rule.clone(),
                        kind,
                    });
                }
            }
        }
        entries
    }

    fn permission_path(level: PermissionLevel) -> Option<PathBuf> {
        match level {
            PermissionLevel::User => PermissionRules::user_path(),
            PermissionLevel::Project => Some(PermissionRules::project_path(
                &Self::current_workspace_dir(),
            )),
        }
    }

    /// What the borrowed selector settled on. Each choice runs the order it
    /// stands for: the picker never has a second opinion to drift from.
    pub(super) fn confirm_choice_picker(&mut self) -> bool {
        let Some(AppModal::EffortPicker(modal)) = self.modal.as_ref() else {
            return false;
        };
        let Some(&option_index) = modal.filtered_indices.get(modal.selected) else {
            let message = crate::tr!(self, "choice-none-match-filter").into_owned();
            self.push_system_message(message);
            return true;
        };
        let kind = modal.kind.clone();
        let value = modal.options[option_index].value.clone();
        match kind {
            EffortPickerKind::Effort => return self.confirm_effort_choice(),
            EffortPickerKind::ToolMode => {
                self.close_modal();
                let Some(value) = value else { return true };
                // Its handler is async (and posts to the server in server mode),
                // so the order the person would have typed is what gets run.
                self.command_queue().push(
                    QueuedCommand::SlashCommand(format!("/toolmode {value}")),
                    CommandPriority::High,
                );
            }
            EffortPickerKind::ApiFormat => {
                self.close_modal();
                let Some(value) = value else { return true };
                self.handle_command(&format!("/apiformat {value}"));
            }
            EffortPickerKind::ExtrasConnector => {
                let Some(connector) = CONNECTORS.iter().find(|connector| {
                    Some(connector.id.to_string()) == value
                }) else {
                    self.close_modal();
                    return true;
                };
                let (id, name) = (connector.id.to_string(), connector.name.to_string());
                self.open_extras_toggle_picker(&id, &name);
            }
            EffortPickerKind::ExtrasToggle { id } => {
                self.close_modal();
                let Some(value) = value else { return true };
                self.handle_command(&format!("/extras {id} {value}"));
            }
            EffortPickerKind::PermissionRule { entries } => {
                let Some(entry) = entries.get(option_index) else {
                    self.close_modal();
                    return true;
                };
                let (level, rule) = (entry.level, entry.rule.clone());
                self.open_permission_kind_picker(level, &rule);
            }
            EffortPickerKind::PermissionKind { level, rule } => {
                self.close_modal();
                let Some(value) = value else { return true };
                let project = if level == PermissionLevel::Project {
                    "proyecto "
                } else {
                    ""
                };
                self.handle_command(&format!("/permisos {project}{value} {rule}"));
            }
        }
        true
    }
}

fn tool_mode_word(mode: ToolMode) -> &'static str {
    match mode {
        ToolMode::Native => "native",
        ToolMode::Text => "text",
        ToolMode::Auto => "auto",
    }
}

fn connector_state_label(lang: &unic_langid::LanguageIdentifier, on: bool) -> String {
    let key = if on {
        "extras-state-on"
    } else {
        "extras-state-off"
    };
    crate::tui::i18n::t_simple(lang, key).into_owned()
}

fn permission_kind_label(lang: &unic_langid::LanguageIdentifier, kind: RuleKind) -> String {
    let key = match kind {
        RuleKind::Deny => "perm-deny",
        RuleKind::Ask => "perm-ask",
        RuleKind::Allow => "perm-allow",
    };
    crate::tui::i18n::t_simple(lang, key).into_owned()
}

fn permission_level_label(
    lang: &unic_langid::LanguageIdentifier,
    level: PermissionLevel,
) -> String {
    let key = match level {
        PermissionLevel::User => "perm-user",
        PermissionLevel::Project => "perm-project",
    };
    crate::tui::i18n::t_simple(lang, key).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::lang_es;
    use crate::tui::test_env::HomeGuard;

    fn app() -> App {
        let mut app = App::default();
        app.lang = lang_es();
        app
    }

    fn option_values(modal: &crate::tui::modals::EffortPickerModal) -> Vec<String> {
        modal
            .options
            .iter()
            .filter_map(|option| option.value.clone())
            .collect()
    }

    /// `/apiformat` with nothing after it answered with one line of text. The
    /// values are a closed list, so it opens the selector with the current one
    /// marked and the rest one keystroke away.
    #[test]
    fn apiformat_opens_the_selector_with_the_current_one_marked() {
        let mut app = app();
        app.connection_snapshot.api_format = Some("anthropic".into());

        app.handle_command("/apiformat");

        let Some(crate::tui::modals::AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the selector opens");
        };
        assert_eq!(option_values(modal), vec!["openai", "anthropic", "responses"]);
        assert!(
            modal.options[1].detail.contains("en uso"),
            "the format in force is marked: {}",
            modal.options[1].detail
        );
        assert!(!modal.options[0].detail.contains("en uso"));
    }

    /// With an argument the order keeps working exactly as before: scripts and
    /// fingers alike.
    #[test]
    fn apiformat_with_an_argument_still_sets_it_and_opens_nothing() {
        let _home = HomeGuard::new();
        let mut app = app();

        app.handle_command("/apiformat openai");

        assert!(app.modal.is_none(), "no selector for a complete order");
        assert!(
            last_message(&app).contains("openai"),
            "{}",
            last_message(&app)
        );
    }

    /// `/extras` used to dump a listing. It opens the connectors, and choosing
    /// one asks for its value — the on/off that used to be typed by hand.
    #[test]
    fn extras_offers_its_connectors_and_the_choice_switches_one() {
        let _home = HomeGuard::new();
        let mut app = app();

        app.handle_command("/extras");
        let Some(crate::tui::modals::AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the connectors open");
        };
        assert!(
            option_values(modal).iter().any(|id| id == "youtube"),
            "{:?}",
            option_values(modal)
        );
        // YouTube is the first connector in the registry.
        assert_eq!(modal.options[0].value.as_deref(), Some("youtube"));

        // Enter on it: on or off, with the current value marked.
        assert!(app.confirm_effort_picker());
        let Some(crate::tui::modals::AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the on/off list opens");
        };
        assert_eq!(option_values(modal), vec!["on", "off"]);
        assert!(
            modal.options[1].detail.contains("en uso"),
            "off is what it is now: {}",
            modal.options[1].detail
        );

        // Enter on «on»: the file is written through the order itself.
        assert!(app.confirm_effort_picker());
        let path = ConnectorsConfig::home_path().expect("a home");
        assert!(ConnectorsConfig::load_from(&path).is_enabled("youtube"));
        assert!(
            app.modal.is_none(),
            "the selector closes when the choice lands"
        );
    }

    /// `/permisos` with no argument listed both levels as text. It opens the
    /// rules instead, and choosing one asks which list it belongs to.
    #[test]
    fn permisos_offers_its_rules_and_the_choice_moves_one() {
        let _home = HomeGuard::new();
        let user = PermissionRules::user_path().expect("a home");
        std::fs::create_dir_all(user.parent().expect("a parent")).unwrap();
        let mut rules = PermissionRules::default();
        rules.add(RuleKind::Allow, "bash(cargo test*)").unwrap();
        rules.save_to(&user).unwrap();

        let mut app = app();
        app.handle_command("/permisos");

        let Some(crate::tui::modals::AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the rules open");
        };
        let index = modal
            .options
            .iter()
            .position(|option| option.label == "bash(cargo test*)")
            .unwrap_or_else(|| panic!("the rule is offered: {:?}", modal.options.len()));
        assert!(
            modal.options[index].detail.contains("Permitido"),
            "with the list it is in: {}",
            modal.options[index].detail
        );
        let filtered = modal
            .filtered_indices
            .iter()
            .position(|option| *option == index)
            .expect("the rule is on show");
        if let Some(crate::tui::modals::AppModal::EffortPicker(modal)) = app.modal.as_mut() {
            modal.selected = filtered;
        }

        // Enter on the rule, then on «Prohibido».
        assert!(app.confirm_effort_picker());
        let Some(crate::tui::modals::AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the lists open");
        };
        assert_eq!(option_values(modal), vec!["deny", "ask", "allow"]);
        assert!(modal.options[2].detail.contains("en uso"));
        assert!(app.confirm_effort_picker());

        let saved = PermissionRules::load_from(&user);
        assert_eq!(saved.deny, vec!["bash(cargo test*)"]);
        assert!(saved.allow.is_empty(), "it moved, it did not copy");
    }

    /// `/toolmode` is the odd one: its handler is async, so the order is
    /// dispatched the async way. The selector still opens, on the mode in force,
    /// and the status line that explained where the mode came from is kept.
    #[tokio::test]
    async fn toolmode_opens_the_selector_on_the_mode_in_force() {
        let mut app = app();
        app.connection_snapshot.model = Some("modelo".into());

        app.handle_command_async("/toolmode").await;

        let Some(crate::tui::modals::AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the selector opens");
        };
        assert_eq!(option_values(modal), vec!["native", "text", "auto"]);
        assert!(
            modal.options[1].detail.contains("en uso"),
            "an OpenAI-compatible provider without a catalogue entry talks text: {}",
            modal.options[1].detail
        );
        assert!(
            last_message(&app).contains("Modo de herramientas"),
            "the status line still says where the mode comes from: {}",
            last_message(&app)
        );
    }

    /// Forcing the prose protocol on a model the catalogue flags for native
    /// calls is the dead end lote 117 measured: GLM 5.3 Flash and DeepSeek V4.1
    /// Flash answered in prose and ended the turn, in four prompt shapes, and
    /// nothing ran. The line that confirms the change has to say it, where the
    /// choice is made, instead of letting the next turn look like a refusal.
    #[tokio::test]
    async fn forcing_text_on_a_native_tool_model_says_it_will_not_call() {
        let _home = HomeGuard::new();
        // Both built before `app` shadows the constructor, which is a local
        // function in this module.
        let (mut app, mut app_en) = (app(), app());
        app.connection_snapshot.provider = Some("mistral".into());
        app.connection_snapshot.model = Some("zai-glm-5-3-flash".into());

        app.handle_command_async("/toolmode text").await;

        let mensaje = last_message(&app);
        assert!(
            mensaje.contains("no llamará a ninguna herramienta"),
            "the warning says what text mode costs this model: {mensaje}"
        );

        // And the same line in the other language: it is a sentence the person
        // reads, not a log.
        app_en.lang = crate::tui::i18n::lang_en();
        app_en.connection_snapshot.provider = Some("mistral".into());
        app_en.connection_snapshot.model = Some("zai-glm-5-3-flash".into());
        app_en.handle_command_async("/toolmode text").await;
        let mensaje = last_message(&app_en);
        assert!(
            mensaje.contains("will not call a tool"),
            "the warning is translated too: {mensaje}"
        );
    }

    /// The warning is about a concrete fact, so it stays quiet when the
    /// catalogue has nothing to say about the model: a wrong warning on every
    /// local model would teach people to ignore it.
    #[tokio::test]
    async fn forcing_text_on_a_model_the_catalogue_does_not_flag_says_nothing_extra() {
        let _home = HomeGuard::new();
        let mut app = app();
        app.connection_snapshot.provider = Some("mistral".into());
        // A name no catalogue entry carries: the lookup has nothing to say.
        app.connection_snapshot.model = Some("modelo-que-nadie-cataloga-117".into());

        app.handle_command_async("/toolmode text").await;

        let mensaje = last_message(&app);
        assert!(
            mensaje.contains("Modo de herramientas"),
            "the ordinary confirmation is still there: {mensaje}"
        );
        assert!(
            !mensaje.contains("no llamará"),
            "nothing to warn about, so no warning: {mensaje}"
        );
    }

    /// The selector's legend speaks the TUI's language: four orders' whole
    /// interface is this modal now, so a Spanish-only legend would be the whole
    /// interface too.
    #[test]
    fn the_selector_legend_speaks_the_tui_language() {
        let mut app = app();
        app.lang = crate::tui::i18n::lang_en();
        app.handle_command("/apiformat");

        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        terminal
            .draw(|f| crate::tui::modals::render_effort_picker_modal(f, &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();

        assert!(screen.contains("API format"), "{screen}");
        assert!(screen.contains("to filter"), "the legend is translated:\n{screen}");
        assert!(screen.contains("choose"), "{screen}");
        assert!(!screen.contains("filtrar"), "{screen}");
    }

    fn last_message(app: &App) -> String {
        app.active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default()
    }
}
