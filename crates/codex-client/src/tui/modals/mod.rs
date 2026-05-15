use crate::tui::models::*;
use crate::tui::theme::Theme;
use crate::tui::tools_ui::ToolModal;
use crate::tui::utils::*;
use crate::tui::App;
use codex_common::ToolExecution;
use codex_core::SessionIndexEntry;
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};

/// Modal for displaying tool details with diff view
#[derive(Clone)]
pub enum AppModal {
    Tool(ToolModal),
    ModelPicker(ModelPickerModal),
    ProviderPicker(ProviderPickerModal),
    SessionPicker(SessionPickerModal),
    McpActionPicker(McpActionPickerModal),
    McpRegistryPicker(McpRegistryPickerModal),
    ImagePreview(String),
    SwarmSpawnApproval(SwarmSpawnApprovalModal),
}

#[derive(Clone)]
pub struct ModelPickerModal {
    pub title: String,
    pub subtitle: String,
    pub all_models: Vec<String>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
}

#[derive(Clone)]
pub struct SessionPickerModal {
    pub title: String,
    pub subtitle: String,
    pub entries: Vec<SessionIndexEntry>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
}

#[derive(Clone)]
pub struct McpActionPickerModal {
    pub title: String,
    pub subtitle: String,
    pub items: Vec<McpActionPickerItem>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
}

#[derive(Clone)]
pub struct McpActionPickerItem {
    pub label: String,
    pub detail: String,
    pub action: McpActionPickerKind,
}

#[derive(Clone)]
pub enum McpActionPickerKind {
    ShowStatus,
    OpenRegistry,
    Reload,
    ShowConfigFile,
    PrefillCommand(String),
}

#[derive(Clone)]
pub struct McpRegistryPickerModal {
    pub title: String,
    pub subtitle: String,
    pub entries: Vec<ServerMcpRegistryEntryView>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
}

#[derive(Clone)]
pub struct ProviderPickerModal {
    pub title: String,
    pub subtitle: String,
    pub entries: Vec<ProviderPickerEntry>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
    /// When Some, the modal is in "enter API key" mode for this provider.
    pub api_key_step: Option<ApiKeyStep>,
}

#[derive(Clone)]
pub struct ApiKeyStep {
    pub provider_id: String,
    pub label: String,
    pub api_key_env: Option<String>,
    pub source: ProviderPickerSource,
    pub input: String,
    pub cursor: usize,
}

#[derive(Clone)]
pub struct ProviderPickerEntry {
    pub label: String,
    pub detail: String,
    pub provider_id: String,
    pub current: bool,
    pub source: ProviderPickerSource,
    /// False when the provider is known to require an API key but none is configured.
    pub api_key_configured: bool,
    /// Env var name that holds the API key, shown as hint during key entry.
    pub api_key_env: Option<String>,
}

impl ProviderPickerEntry {
    pub fn requires_api_key(&self) -> bool {
        self.api_key_env
            .as_deref()
            .map(str::trim)
            .is_some_and(|value| !value.is_empty())
    }
}

#[derive(Clone)]
pub struct SwarmSpawnApprovalModal {
    pub tool_id: String,
    pub agent_type: String,
    pub objective: String,
    pub workspace: String,
    pub description: String,
    pub session_id: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProviderPickerSource {
    Server,
    Direct,
    /// Preset conocido que aún no está configurado en el server.
    ServerAddable,
}

pub fn render_model_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(60, 60, f.size());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_mut() {
        Some(AppModal::ModelPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", modal.title))
        .border_style(Style::default().fg(theme.primary));

    f.render_widget(block, area);

    let inner = area.inner(&ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Length(3), // Filter
            Constraint::Min(0),    // List
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let filter_style = if modal.regex_error.is_some() {
        Style::default().fg(theme.error)
    } else {
        Style::default().fg(theme.primary)
    };

    f.render_widget(
        Paragraph::new(modal.filter.clone())
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Filtrar (regex) ")
                    .border_style(filter_style),
            )
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let items: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let name = &modal.all_models[idx];
            let is_selected = i == modal.selected;
            let row_style = if is_selected {
                Style::default().bg(theme.primary).fg(theme.bg)
            } else {
                Style::default().fg(theme.fg)
            };
            let dim_style = if is_selected {
                Style::default().fg(theme.bg).add_modifier(Modifier::DIM)
            } else {
                Style::default().fg(theme.fg_dim)
            };
            let line = if let Some((namespace, model)) = name.split_once('/') {
                Line::from(vec![
                    Span::raw(model),
                    Span::styled(format!("  {}", namespace), dim_style),
                ])
            } else {
                Line::from(name.as_str())
            };
            ListItem::new(line).style(row_style)
        })
        .collect();

    let mut state = ListState::default().with_selected(Some(modal.selected));
    f.render_stateful_widget(List::new(items), chunks[2], &mut state);
}

pub fn render_provider_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(70, 70, f.size());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_mut() {
        Some(AppModal::ProviderPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", modal.title))
        .border_style(Style::default().fg(theme.primary));

    f.render_widget(block, area);

    let inner = area.inner(&ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    if let Some(step) = &modal.api_key_step {
        // Render API key input mode
        let env_hint = step
            .api_key_env
            .as_deref()
            .map(|e| format!("  o bien: export {}=<tu-key>", e))
            .unwrap_or_default();
        let info_text = format!(
            "Provider: {}  ({})\nPega tu API key y pulsa Enter{}",
            step.label, step.provider_id, env_hint
        );
        let info_lines = info_text.lines().count() as u16;
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(info_lines.max(2)), // Info
                Constraint::Length(3),                 // Input
                Constraint::Min(0),                    // Help
            ])
            .split(inner);

        f.render_widget(
            Paragraph::new(info_text).style(Style::default().fg(theme.fg)),
            chunks[0],
        );

        let masked: String = if step.input.len() > 8 {
            format!(
                "{}…{}",
                &step.input[..4],
                &step.input[step.input.len() - 4..]
            )
        } else {
            "*".repeat(step.input.len())
        };
        f.render_widget(
            Paragraph::new(if step.input.is_empty() {
                step.input.clone()
            } else {
                masked
            })
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" API Key ")
                    .border_style(Style::default().fg(theme.primary)),
            )
            .style(Style::default().fg(theme.fg)),
            chunks[1],
        );

        f.render_widget(
            Paragraph::new("[Enter] Guardar y activar  [Esc] Cancelar")
                .style(Style::default().fg(theme.fg_dim)),
            chunks[2],
        );
    } else {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1), // Subtitle
                Constraint::Length(3), // Filter
                Constraint::Min(0),    // List
            ])
            .split(inner);

        f.render_widget(
            Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
            chunks[0],
        );

        f.render_widget(
            Paragraph::new(modal.filter.clone())
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Filtrar ")
                        .border_style(Style::default().fg(theme.primary)),
                )
                .style(Style::default().fg(theme.fg)),
            chunks[1],
        );

        // Determinar si hay algún entry ServerAddable para insertar separador
        let first_addable_pos = modal
            .filtered_indices
            .iter()
            .enumerate()
            .find(|(_, &idx)| modal.entries[idx].source == ProviderPickerSource::ServerAddable)
            .map(|(pos, _)| pos);

        let items: Vec<ListItem> = modal
            .filtered_indices
            .iter()
            .enumerate()
            .flat_map(|(i, &idx)| {
                let entry = &modal.entries[idx];
                let is_selected = i == modal.selected;

                // Insertar separador antes del primer ServerAddable
                let separator: Option<ListItem> = if Some(i) == first_addable_pos {
                    Some(ListItem::new(vec![Line::from(vec![Span::styled(
                        "  ── Providers disponibles para añadir ──────────────",
                        Style::default().fg(theme.fg_dim),
                    )])]))
                } else {
                    None
                };

                let mut spans = vec![
                    Span::styled(
                        format!("{:<15}", entry.label),
                        if is_selected {
                            Style::default().fg(theme.bg).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default()
                                .fg(theme.primary)
                                .add_modifier(Modifier::BOLD)
                        },
                    ),
                    Span::styled(
                        format!(" ({}) ", entry.provider_id),
                        if is_selected {
                            Style::default().fg(theme.fg_dim)
                        } else {
                            Style::default().fg(theme.fg_dim)
                        },
                    ),
                ];

                if entry.source == ProviderPickerSource::ServerAddable {
                    spans.push(Span::styled(
                        " [+AÑADIR] ",
                        if is_selected {
                            Style::default().fg(theme.bg).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default()
                                .fg(theme.accent)
                                .add_modifier(Modifier::BOLD)
                        },
                    ));
                } else {
                    if entry.current {
                        spans.push(Span::styled(
                            " [ACTIVO] ",
                            if is_selected {
                                Style::default().fg(theme.bg).add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                                    .fg(Color::Green)
                                    .add_modifier(Modifier::BOLD)
                            },
                        ));
                    }

                    if entry.requires_api_key() && !entry.api_key_configured {
                        spans.push(Span::styled(
                            " NO KEY! ",
                            if is_selected {
                                Style::default().fg(theme.bg).add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                                    .fg(theme.error)
                                    .add_modifier(Modifier::BOLD)
                            },
                        ));
                    }
                }

                let detail_style = if is_selected {
                    Style::default().fg(theme.bg)
                } else {
                    Style::default().fg(theme.fg_dim)
                };

                let item = ListItem::new(vec![
                    Line::from(spans),
                    Line::from(vec![Span::styled(
                        format!("  {}", entry.detail),
                        detail_style,
                    )]),
                ])
                .style(if is_selected {
                    Style::default().bg(theme.primary).fg(theme.bg)
                } else {
                    Style::default()
                });

                if let Some(sep) = separator {
                    vec![sep, item]
                } else {
                    vec![item]
                }
            })
            .collect();

        let mut state = ListState::default().with_selected(Some(modal.selected));
        f.render_stateful_widget(List::new(items), chunks[2], &mut state);
    }
}

pub fn render_session_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(80, 80, f.size());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_mut() {
        Some(AppModal::SessionPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", modal.title))
        .border_style(Style::default().fg(theme.primary));

    f.render_widget(block, area);

    let inner = area.inner(&ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Length(3), // Filter
            Constraint::Min(0),    // List
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let filter_style = if modal.regex_error.is_some() {
        Style::default().fg(theme.error)
    } else {
        Style::default().fg(theme.primary)
    };

    f.render_widget(
        Paragraph::new(modal.filter.clone())
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Filtrar (regex) ")
                    .border_style(filter_style),
            )
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let items: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let entry = &modal.entries[idx];
            let is_selected = i == modal.selected;

            let title_style = if is_selected {
                Style::default().fg(theme.bg).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD)
            };

            let date_style = if is_selected {
                Style::default().fg(theme.bg).add_modifier(Modifier::DIM)
            } else {
                Style::default().fg(theme.fg_dim)
            };

            let preview_style = if is_selected {
                Style::default().fg(theme.bg)
            } else {
                Style::default().fg(theme.fg)
            };

            let title = entry
                .title
                .as_deref()
                .or(entry.preview.as_deref())
                .unwrap_or("Sin título");
            let age = humanize_age(&entry.last_updated);

            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(format!("{:<30}", title), title_style),
                    Span::styled(format!(" [{}] ", age), date_style),
                    Span::styled(entry.last_updated.clone(), date_style),
                ]),
                Line::from(vec![Span::styled(
                    format!("  {}", entry.preview.as_deref().unwrap_or("Sin resumen")),
                    preview_style,
                )]),
            ])
            .style(if is_selected {
                Style::default().bg(theme.primary).fg(theme.bg)
            } else {
                Style::default()
            })
        })
        .collect();

    let mut state = ListState::default().with_selected(Some(modal.selected));
    f.render_stateful_widget(List::new(items), chunks[2], &mut state);
}

pub fn render_mcp_action_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(60, 50, f.size());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_mut() {
        Some(AppModal::McpActionPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", modal.title))
        .border_style(Style::default().fg(theme.primary));

    f.render_widget(block, area);

    let inner = area.inner(&ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Min(0),    // List
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let items: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let item = &modal.items[idx];
            let is_selected = i == modal.selected;

            let label_style = if is_selected {
                Style::default().fg(theme.bg).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD)
            };

            ListItem::new(vec![
                Line::from(vec![Span::styled(&item.label, label_style)]),
                Line::from(vec![Span::styled(
                    format!("  {}", item.detail),
                    if is_selected {
                        Style::default().fg(theme.bg)
                    } else {
                        Style::default().fg(theme.fg_dim)
                    },
                )]),
            ])
            .style(if is_selected {
                Style::default().bg(theme.primary).fg(theme.bg)
            } else {
                Style::default()
            })
        })
        .collect();

    let mut state = ListState::default().with_selected(Some(modal.selected));
    f.render_stateful_widget(List::new(items), chunks[1], &mut state);
}

pub fn render_mcp_registry_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(80, 80, f.size());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_mut() {
        Some(AppModal::McpRegistryPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", modal.title))
        .border_style(Style::default().fg(theme.primary));

    f.render_widget(block, area);

    let inner = area.inner(&ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Length(3), // Filter
            Constraint::Min(0),    // List
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let filter_style = if modal.regex_error.is_some() {
        Style::default().fg(theme.error)
    } else {
        Style::default().fg(theme.primary)
    };

    f.render_widget(
        Paragraph::new(modal.filter.clone())
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Buscar en registry (regex) ")
                    .border_style(filter_style),
            )
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let items: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let entry = &modal.entries[idx];
            let is_selected = i == modal.selected;

            let title_style = if is_selected {
                Style::default().fg(theme.bg).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD)
            };

            let meta_style = if is_selected {
                Style::default().fg(theme.fg_dim)
            } else {
                Style::default().fg(theme.fg_dim)
            };

            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(format!("{:<25}", entry.name), title_style),
                    Span::styled(format!(" [{}]", entry.categories.join(", ")), meta_style),
                ]),
                Line::from(vec![Span::styled(
                    format!("  {}", entry.description),
                    if is_selected {
                        Style::default().fg(theme.bg)
                    } else {
                        Style::default().fg(theme.fg)
                    },
                )]),
                Line::from(vec![Span::styled(
                    format!("  {}", entry.homepage),
                    meta_style,
                )]),
            ])
            .style(if is_selected {
                Style::default().bg(theme.primary).fg(theme.bg)
            } else {
                Style::default()
            })
        })
        .collect();

    let mut state = ListState::default().with_selected(Some(modal.selected));
    f.render_stateful_widget(List::new(items), chunks[2], &mut state);
}

pub fn render_image_preview_modal(f: &mut Frame, path: &str, theme: &Theme) {
    let size = f.size();
    let modal_width = 64u16.min(size.width);
    let modal_height = 7u16;
    let modal_x = (size.width.saturating_sub(modal_width)) / 2;
    let modal_y = (size.height.saturating_sub(modal_height)).saturating_sub(2); // above input
    let modal_area = Rect::new(modal_x, modal_y, modal_width, modal_height);

    f.render_widget(Clear, modal_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .title(Span::styled(
            " Vista previa de imagen ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    let file_name = std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    let file_size = std::fs::metadata(path)
        .map(|m| {
            let b = m.len();
            if b >= 1_048_576 {
                format!("{:.1} MB", b as f64 / 1_048_576.0)
            } else if b >= 1_024 {
                format!("{:.1} KB", b as f64 / 1_024.0)
            } else {
                format!("{} B", b)
            }
        })
        .unwrap_or_else(|_| "desconocido".to_string());

    let lines = vec![
        Line::from(vec![
            Span::styled("  Archivo:  ", Style::default().fg(theme.fg_dim)),
            Span::styled(file_name, Style::default().fg(theme.fg)),
        ]),
        Line::from(vec![
            Span::styled("  Tamaño:   ", Style::default().fg(theme.fg_dim)),
            Span::styled(file_size, Style::default().fg(theme.fg)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "  Esc cerrar  ·  haz clic en × para quitar la imagen",
            Style::default().fg(theme.fg_dim),
        )),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

/// Helper function to create a centered rect using up certain percentage of the available rect `r`
pub fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
// Removed from this history: it came from another project and was rewritten later.
}
