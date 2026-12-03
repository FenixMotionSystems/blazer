use super::list_filter::{edit_filter, show_first_match, FilterEdit};
use super::*;

use regex::RegexBuilder;

impl App {
    pub(super) fn open_mcp_action_picker(&mut self, add_only: bool) -> String {
        let mut items = Vec::new();
        if add_only {
            items.push(McpActionPickerItem {
                label: tr!(self, "mcp-picker-item-registry").to_string(),
                detail: tr!(self, "mcp-picker-registry-detail-add").into(),
                action: McpActionPickerKind::OpenRegistry,
            });
        } else {
            items.push(McpActionPickerItem {
                label: tr!(self, "mcp-picker-item-status").to_string(),
                detail: tr!(self, "mcp-picker-status-detail").into(),
                action: McpActionPickerKind::ShowStatus,
            });
            items.push(McpActionPickerItem {
                label: tr!(self, "mcp-picker-item-registry").to_string(),
                detail: tr!(self, "mcp-picker-registry-detail").into(),
                action: McpActionPickerKind::OpenRegistry,
            });
            items.push(McpActionPickerItem {
                label: tr!(self, "mcp-picker-item-reload").to_string(),
                detail: tr!(self, "mcp-picker-reload-detail").into(),
                action: McpActionPickerKind::Reload,
            });
            items.push(McpActionPickerItem {
                label: tr!(self, "mcp-picker-item-config-file").to_string(),
                detail: tr!(self, "mcp-picker-configfile-detail").into(),
                action: McpActionPickerKind::ShowConfigFile,
            });
        }

        items.push(McpActionPickerItem {
            label: tr!(self, "mcp-picker-item-add-stdio").to_string(),
            detail: tr!(self, "mcp-picker-add-stdio-detail").into(),
            action: McpActionPickerKind::PrefillCommand("/mcp add stdio ".into()),
        });

        let title = if add_only {
            tr!(self, "mcp-picker-title-add").to_string()
        } else {
            tr!(self, "mcp-picker-title").to_string()
        };
        let subtitle = if add_only {
            tr!(self, "mcp-picker-subtitle-add").to_string()
        } else {
            i18n::t(
                &self.lang,
                "mcp-picker-subtitle-server",
                &[("url", &Self::resolved_server_url())],
            )
            .to_string()
        };
        self.modal = Some(AppModal::McpActionPicker(McpActionPickerModal {
            title,
            subtitle,
            filtered_indices: (0..items.len()).collect(),
            items,
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
        }));
        self.modal_scroll = 0;
        String::new()
    }

    pub(super) fn refilter_mcp_action_picker(modal: &mut McpActionPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.items.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .items
                        .iter()
                        .enumerate()
                        .filter(|(_, item)| {
                            let haystack = format!("{} {}", item.label, item.detail);
                            regexes.iter().all(|regex| regex.is_match(&haystack))
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    pub(super) fn refilter_mcp_registry_picker(modal: &mut McpRegistryPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.entries.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| {
                            let haystack = format!(
                                "{} {} {} {}",
                                entry.name,
                                entry.description,
                                entry.homepage,
                                entry.categories.join(" ")
                            );
                            regexes.iter().all(|regex| regex.is_match(&haystack))
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    pub(super) fn update_mcp_picker_filter(&mut self, push: Option<char>, backspace: bool) -> bool {
        match self.modal.as_mut() {
            Some(AppModal::McpActionPicker(modal)) => {
                if let Some(edit) = FilterEdit::from_keys(push, backspace) {
                    if edit_filter(&mut modal.filter, edit) {
                        Self::refilter_mcp_action_picker(modal);
                        show_first_match(&mut modal.selected, &mut modal.scroll);
                    }
                }
                true
            }
            Some(AppModal::McpRegistryPicker(modal)) => {
                if let Some(edit) = FilterEdit::from_keys(push, backspace) {
                    if edit_filter(&mut modal.filter, edit) {
                        Self::refilter_mcp_registry_picker(modal);
                        show_first_match(&mut modal.selected, &mut modal.scroll);
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// Text pasted while an MCP picker is open: its filter, as one line.
    pub(super) fn mcp_picker_paste_text(&mut self, text: &str) -> bool {
        let text = crate::tui::paste::paste_line(text);
        if text.is_empty() {
            return false;
        }
        match self.modal.as_mut() {
            Some(AppModal::McpActionPicker(modal)) => {
                modal.filter.push_str(&text);
                Self::refilter_mcp_action_picker(modal);
                show_first_match(&mut modal.selected, &mut modal.scroll);
            }
            Some(AppModal::McpRegistryPicker(modal)) => {
                modal.filter.push_str(&text);
                Self::refilter_mcp_registry_picker(modal);
                show_first_match(&mut modal.selected, &mut modal.scroll);
            }
            _ => return false,
        }
        true
    }

    pub(super) fn move_mcp_picker_selection(&mut self, delta: isize) -> bool {
        match self.modal.as_mut() {
            Some(AppModal::McpActionPicker(modal)) => {
                if modal.filtered_indices.is_empty() {
                    return true;
                }
                let len = modal.filtered_indices.len() as isize;
                let current = modal.selected as isize;
                modal.selected = (current + delta).clamp(0, len - 1) as usize;
                true
            }
            Some(AppModal::McpRegistryPicker(modal)) => {
                if modal.filtered_indices.is_empty() {
                    return true;
                }
                let len = modal.filtered_indices.len() as isize;
                let current = modal.selected as isize;
                modal.selected = (current + delta).clamp(0, len - 1) as usize;
                true
            }
            _ => false,
        }
    }

    pub(super) async fn open_mcp_registry_picker(&mut self) -> String {
        let server_url = Self::resolved_server_url();
        match Self::fetch_server_mcp_registry(&server_url).await {
            Ok(registry) => {
                if registry.entries.is_empty() {
                    return tr!(self, "mcp-registry-empty").into_owned();
                }
                let total = registry.entries.len();
                let subtitle = tr!(self, "mcp-registry-subtitle", count = total).to_string();
                self.modal = Some(AppModal::McpRegistryPicker(McpRegistryPickerModal {
                    title: tr!(self, "mcp-registry-title").to_string(),
                    subtitle,
                    filtered_indices: (0..total).collect(),
                    entries: registry.entries,
                    filter: String::new(),
                    regex_error: None,
                    selected: 0,
                    scroll: 0,
                }));
                self.modal_scroll = 0;
                String::new()
            }
            Err(error) => i18n::t(
                &self.lang,
                "mcp-registry-read-failed",
                &[("error", &error)],
            )
            .to_string(),
        }
    }

    pub(super) async fn confirm_mcp_action_picker(&mut self) -> bool {
        let Some(action) = (match self.modal.as_ref() {
            Some(AppModal::McpActionPicker(modal)) => modal
                .filtered_indices
                .get(modal.selected)
                .and_then(|idx| modal.items.get(*idx))
                .map(|item| item.action.clone()),
            _ => None,
        }) else {
            return false;
        };

        match action {
            McpActionPickerKind::ShowStatus => {
                self.close_modal();
                let message = self.handle_mcp_command_async("/mcp status").await;
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            McpActionPickerKind::OpenRegistry => {
                let message = self.open_mcp_registry_picker().await;
                if !message.trim().is_empty() {
                    self.close_modal();
                    self.push_system_message(message);
                }
            }
            McpActionPickerKind::Reload => {
                self.close_modal();
                let message = self.handle_mcp_command_async("/mcp reload").await;
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            McpActionPickerKind::ShowConfigFile => {
                self.close_modal();
                let message = self.handle_mcp_command_async("/mcp file").await;
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            McpActionPickerKind::PrefillCommand(template) => {
                self.close_modal();
                self.prefill_input(template);
                self.push_system_message(tr!(self, "mcp-template-ready").to_string());
            }
        }

        true
    }

    pub(super) async fn confirm_mcp_registry_picker(&mut self) -> bool {
        let Some(entry) = (match self.modal.as_ref() {
            Some(AppModal::McpRegistryPicker(modal)) => modal
                .filtered_indices
                .get(modal.selected)
                .and_then(|idx| modal.entries.get(*idx))
                .cloned(),
            _ => None,
        }) else {
            return false;
        };

        self.close_modal();
        if let Some(command) = Self::suggested_command_for_registry_entry(&entry) {
            self.prefill_input(command);
            self.push_system_message(
                i18n::t(
                    &self.lang,
                    "mcp-template-ready-for",
                    &[("name", &entry.name)],
                )
                .to_string(),
            );
        } else {
            self.push_system_message(
                i18n::t(
                    &self.lang,
                    "mcp-template-no-command",
                    &[("name", &entry.name)],
                )
                .to_string(),
            );
        }
        true
    }
}
