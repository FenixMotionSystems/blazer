use super::*;

use regex::RegexBuilder;

impl App {
    pub(super) fn open_mcp_action_picker(&mut self, add_only: bool) -> String {
        let mut items = Vec::new();
        if add_only {
            items.push(McpActionPickerItem {
                label: "Registry".into(),
                detail: "Elegir un MCP conocido y pre-rellenar el comando".into(),
                action: McpActionPickerKind::OpenRegistry,
            });
        } else {
            items.push(McpActionPickerItem {
                label: "Status".into(),
                detail: "Ver MCPs conectados, resources y prompts".into(),
                action: McpActionPickerKind::ShowStatus,
            });
            items.push(McpActionPickerItem {
                label: "Registry".into(),
                detail: "Explorar MCPs conocidos y preparar el alta".into(),
                action: McpActionPickerKind::OpenRegistry,
            });
            items.push(McpActionPickerItem {
                label: "Reload".into(),
                detail: "Recargar ~/.blazer/mcp.json sin reiniciar el server".into(),
                action: McpActionPickerKind::Reload,
            });
            items.push(McpActionPickerItem {
                label: "Config file".into(),
                detail: "Ver la ruta del JSON persistente".into(),
                action: McpActionPickerKind::ShowConfigFile,
            });
        }

        items.push(McpActionPickerItem {
            label: "Add stdio".into(),
            detail: "Configurar un MCP local basado en comando".into(),
            action: McpActionPickerKind::PrefillCommand("/mcp add stdio ".into()),
        });
        items.push(McpActionPickerItem {
            label: "Add http".into(),
            detail: "Configurar un MCP remoto por HTTP".into(),
            action: McpActionPickerKind::PrefillCommand("/mcp add http ".into()),
        });
        items.push(McpActionPickerItem {
            label: "Add sse".into(),
            detail: "Configurar un MCP remoto por SSE".into(),
            action: McpActionPickerKind::PrefillCommand("/mcp add sse ".into()),
        });

        self.modal = Some(AppModal::McpActionPicker(McpActionPickerModal {
            title: if add_only {
                "Añadir MCP".into()
            } else {
                "MCP".into()
            },
            subtitle: if add_only {
                "Elige cómo quieres dar de alta el servidor".into()
            } else {
                format!("Server {}", Self::resolved_server_url())
            },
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
                if let Some(ch) = push {
                    modal.filter.push(ch);
                } else if backspace {
                    modal.filter.pop();
                }
                Self::refilter_mcp_action_picker(modal);
                true
            }
            Some(AppModal::McpRegistryPicker(modal)) => {
                if let Some(ch) = push {
                    modal.filter.push(ch);
                } else if backspace {
                    modal.filter.pop();
                }
                Self::refilter_mcp_registry_picker(modal);
                true
            }
            _ => false,
        }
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
                    return "El registry MCP no devolvió servidores.".into();
                }
                let total = registry.entries.len();
                self.modal = Some(AppModal::McpRegistryPicker(McpRegistryPickerModal {
                    title: "Registry MCP".into(),
                    subtitle: format!("{} entradas oficiales", total),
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
            Err(error) => format!("No se pudo leer el registry MCP: {}", error),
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
                self.push_system_message(
                    "Plantilla MCP preparada. Completa nombre/comando/url y pulsa Enter.",
                );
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
            self.push_system_message(format!(
                "Plantilla MCP preparada para '{}'. Ajusta args/env si hace falta y pulsa Enter.",
                entry.name
            ));
        } else {
            self.push_system_message(format!(
                "El registry no trae un comando instalable para '{}'. Usa /mcp add manualmente.",
                entry.name
            ));
        }
        true
    }
}
