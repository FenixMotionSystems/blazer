use super::theme::Theme;
use super::App;
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

#[derive(Clone)]
pub struct ToolModal {
    pub tool_name: String,
    pub tool_icon: String,
    pub file_path: String,
    pub status: String,
    pub duration: String,
    pub diff_lines: Vec<DiffLine>,
    pub left_lines: Vec<DiffLine>,
    pub right_lines: Vec<DiffLine>,
    pub output_lines: Vec<String>,
    pub is_diff: bool,
    pub is_creation: bool,
}

#[derive(Clone)]
pub struct DiffLine {
    pub line_number: Option<usize>,
    pub content: String,
    pub diff_type: DiffType,
}

#[derive(Clone, PartialEq)]
pub enum DiffType {
    Context,
    Added,
    Removed,
    #[allow(dead_code)]
    Header,
}

/// Render tool modal with diff view.
pub fn render_tool_modal(f: &mut ratatui::Frame, app: &App, modal: &ToolModal, theme: &Theme) {
    let area = f.size();

    let modal_width = (area.width as f32 * 0.85) as u16;
    let modal_height = (area.height as f32 * 0.8) as u16;
    let modal_x = (area.width - modal_width) / 2;
    let modal_y = (area.height - modal_height) / 2;
    let modal_area = Rect::new(modal_x, modal_y, modal_width, modal_height);

    f.render_widget(Clear, modal_area);

    let title = format!(" {} {} ", modal.tool_icon, modal.tool_name);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        ))
        .title_alignment(Alignment::Left)
        .style(Style::default().bg(theme.bg));

    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    let header_area = Rect::new(inner.x, inner.y, inner.width, 2);
    let header = vec![
        Line::from(vec![
            Span::styled("File: ", Style::default().fg(theme.fg_dim)),
            Span::styled(&modal.file_path, Style::default().fg(theme.fg)),
            Span::raw("    "),
            Span::styled(&modal.status, Style::default().fg(theme.success)),
            Span::raw("  "),
            Span::styled(&modal.duration, Style::default().fg(theme.fg_dim)),
        ]),
        Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(theme.bg_alt),
        )),
    ];
    f.render_widget(Paragraph::new(header), header_area);

    let content_area = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(3),
    );

    if modal.is_diff && !modal.is_creation {
        let diff_chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(content_area);

        render_diff_column(
            f,
            diff_chunks[0],
            &modal.left_lines,
            app.modal_scroll,
            theme,
            "Original",
        );
        render_diff_column(
            f,
            diff_chunks[1],
            &modal.right_lines,
            app.modal_scroll,
            theme,
            "Nuevo",
        );
    } else if modal.is_creation {
        render_diff_column(
            f,
            content_area,
            &modal.right_lines,
            app.modal_scroll,
            theme,
            "Archivo Nuevo",
        );
    } else if !modal.output_lines.is_empty() {
        let mut lines = Vec::new();
        for (i, line) in modal.output_lines.iter().enumerate() {
            lines.push(Line::from(vec![
                Span::styled(format!("{:4} ", i + 1), Style::default().fg(theme.fg_dim)),
                Span::styled(line, Style::default().fg(theme.fg)),
            ]));
        }
        let scroll = app
            .modal_scroll
            .min(lines.len().saturating_sub(content_area.height as usize));
        let visible: Vec<Line> = lines
            .into_iter()
            .skip(scroll)
            .take(content_area.height as usize)
            .collect();
        f.render_widget(
            Paragraph::new(visible).wrap(Wrap { trim: false }),
            content_area,
        );
    } else {
        let mut lines = Vec::new();
        for diff_line in &modal.diff_lines {
            let line_num = match diff_line.line_number {
                Some(n) => format!("{:4} ", n),
                None => "     ".into(),
            };
            lines.push(Line::from(vec![
                Span::styled(line_num, Style::default().fg(theme.fg_dim)),
                Span::styled(&diff_line.content, Style::default().fg(theme.fg)),
            ]));
        }
        let scroll = app
            .modal_scroll
            .min(lines.len().saturating_sub(content_area.height as usize));
        let visible: Vec<Line> = lines
            .into_iter()
            .skip(scroll)
            .take(content_area.height as usize)
            .collect();
        f.render_widget(
            Paragraph::new(visible).wrap(Wrap { trim: false }),
            content_area,
        );
    }

    let footer_area = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            " Esc para cerrar │ Scroll: ↑↓ o rueda",
            Style::default().fg(theme.fg_dim),
        )))
        .alignment(Alignment::Center),
        footer_area,
    );
}

fn render_diff_column(
    f: &mut ratatui::Frame,
    area: Rect,
    lines: &[DiffLine],
    scroll: usize,
    theme: &Theme,
    title: &str,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.bg_alt))
        .title(Span::styled(
            format!(" {} ", title),
            Style::default().fg(theme.fg_dim),
        ));

    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut ui_lines = Vec::new();
    for diff_line in lines {
        let (prefix, line_style, num_style) = match diff_line.diff_type {
            DiffType::Added => (
                "+",
                Style::default()
                    .fg(theme.diff_added)
                    .bg(Color::Rgb(20, 40, 20)),
                Style::default().fg(theme.diff_added),
            ),
            DiffType::Removed => (
                "-",
                Style::default()
                    .fg(theme.diff_removed)
                    .bg(Color::Rgb(40, 20, 20)),
                Style::default().fg(theme.diff_removed),
            ),
            DiffType::Context => (
                " ",
                Style::default().fg(theme.fg),
                Style::default().fg(theme.fg_dim),
            ),
            DiffType::Header => (
                "",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
                Style::default().fg(theme.accent),
            ),
        };

        let line_num = match diff_line.line_number {
            Some(n) => format!("{:3} ", n),
            None => "    ".into(),
        };

        ui_lines.push(Line::from(vec![
            Span::styled(line_num, num_style),
            Span::styled(format!("{} ", prefix), line_style),
            Span::styled(&diff_line.content, line_style),
        ]));
    }

    let scroll = scroll.min(ui_lines.len().saturating_sub(inner.height as usize));
    let visible: Vec<Line> = ui_lines
        .into_iter()
        .skip(scroll)
        .take(inner.height as usize)
        .collect();

    f.render_widget(Paragraph::new(visible).wrap(Wrap { trim: false }), inner);
}
