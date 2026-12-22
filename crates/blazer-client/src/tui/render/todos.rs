//! The todo strip: what the agent is working through, above the input.
//!
//! The todo tools have persisted a list since May and no surface ever drew it.
//! You could tell what the agent was doing only by finding a `todo_*` tool
//! result in the transcript and reading it — which is exactly the moment the
//! list stops being useful, because by then you are reading history rather
//! than watching progress.
//!
//! Deliberately a strip and not a panel: it sits between the conversation and
//! the input, is capped to a few lines, and shows the work in flight plus what
//! is next. The full list is what `todo_read` is for.

use crate::tui::App;
use blazer_core::todo::{TodoItem, TodoStatus};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

/// Lines the strip occupies, borders included. `0` when there is nothing to
/// show — an empty list must cost no screen at all.
pub fn strip_height(todos: &[TodoItem], available: u16) -> u16 {
    if todos.is_empty() {
        return 0;
    }
    // One line per shown item, plus the top border and the count line.
    let shown = shown_items(todos).count() as u16;
    (shown + 2).min(available.saturating_sub(6)).min(8)
}

/// Which items earn a line: everything in progress, then the next pending ones.
///
/// Completed items are dropped rather than struck through. A list of twenty
/// finished tasks pushes the one being worked on off the strip, and the strip
/// exists to answer "what is happening now".
fn shown_items(todos: &[TodoItem]) -> impl Iterator<Item = &TodoItem> {
    let in_progress = todos
        .iter()
        .filter(|item| item.status == TodoStatus::InProgress);
    let pending = todos
        .iter()
        .filter(|item| item.status == TodoStatus::Pending)
        .take(3);
    in_progress.chain(pending)
}

pub fn render_todo_strip(f: &mut Frame, area: Rect, app: &App, theme: &crate::tui::theme::Theme) {
    let Some(session) = app.active_session() else {
        return;
    };
    let todos = &session.todos;
    if todos.is_empty() || area.height < 3 {
        return;
    }

    let done = todos
        .iter()
        .filter(|item| item.status == TodoStatus::Done)
        .count();
    // The strip's header, in the language of the TUI: it was the one line of
    // the panel written in Spanish whatever the session spoke.
    let title = crate::tui::i18n::t(
        &app.lang,
        "todo-strip-title",
        &[("done", &done), ("total", &todos.len())],
    )
    .to_string();

    let mut lines: Vec<Line> = Vec::new();
    for item in shown_items(todos) {
        let (marker, style) = match item.status {
            TodoStatus::InProgress => (
                "▸",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            TodoStatus::Done => ("✓", Style::default().fg(theme.success)),
            TodoStatus::Pending => ("·", Style::default().fg(theme.fg_dim)),
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {marker} "), style),
            Span::styled(item.title.clone(), style),
        ]));
    }

    let hidden = todos
        .iter()
        .filter(|item| item.status == TodoStatus::Pending)
        .count()
        .saturating_sub(3);
    if hidden > 0 {
        lines.push(Line::from(Span::styled(
            format!("   +{hidden} pendientes"),
            Style::default().fg(theme.fg_dim),
        )));
    }

    let block = Block::default()
        .borders(Borders::TOP)
        // Fluent strips the value's own surrounding spaces, so the padding
        // around the title is added here, not written into the translation.
        .title(format!(" {title} "))
        .border_style(Style::default().fg(theme.tool_bubble_border))
        .title_style(Style::default().fg(theme.fg_dim));
    f.render_widget(Paragraph::new(lines).block(block), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(title: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            id: 1,
            title: title.to_string(),
            status,
            priority: blazer_core::todo::TodoPriority::Medium,
            created_at: 0,
            completed_at: None,
        }
    }

    /// The strip's header was Spanish in the source: an English session read
    /// «Tareas 1/3» over its own task list.
    #[test]
    fn the_strip_header_speaks_the_language_of_the_tui() {
        use crate::tui::i18n::{lang_en, lang_es};
        use crate::tui::theme::Theme;
        use ratatui::{backend::TestBackend, Terminal};

        fn header(lang: unic_langid::LanguageIdentifier) -> String {
            let mut app = App::default();
            app.lang = lang;
            if let Some(session) = app.sessions.values_mut().next() {
                session.todos = vec![
                    item("una", TodoStatus::Done),
                    item("otra", TodoStatus::InProgress),
                ];
            }
            let theme = Theme::default();
            let backend = TestBackend::new(60, 10);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|f| render_todo_strip(f, f.area(), &app, &theme))
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect()
        }

        let spanish = header(lang_es());
        let english = header(lang_en());
        assert!(spanish.contains("Tareas 1/2"), "{spanish}");
        assert!(english.contains("Todos 1/2"), "{english}");
        assert!(
            !spanish.contains('"') && !english.contains('"'),
            "the title carries no literal quotes: {spanish:?} {english:?}"
        );
    }

    #[test]
    fn an_empty_list_costs_no_screen() {
        assert_eq!(strip_height(&[], 40), 0);
    }

    #[test]
    fn finished_work_does_not_push_out_the_work_in_flight() {
        // Twenty completed tasks used to be the whole list. What matters is
        // the one being worked on.
        let mut todos: Vec<TodoItem> = (0..20)
            .map(|n| item(&format!("hecho {n}"), TodoStatus::Done))
            .collect();
        todos.push(item("buscando fichas", TodoStatus::InProgress));
        todos.push(item("comparar corrientes", TodoStatus::Pending));

        let shown: Vec<&TodoItem> = shown_items(&todos).collect();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].title, "buscando fichas");
        assert_eq!(shown[1].title, "comparar corrientes");
    }

    #[test]
    fn every_item_in_flight_is_shown_even_when_several_run_at_once() {
        let todos = vec![
            item("a", TodoStatus::InProgress),
            item("b", TodoStatus::InProgress),
            item("c", TodoStatus::Pending),
        ];
        let shown: Vec<&TodoItem> = shown_items(&todos).collect();
        assert_eq!(shown.len(), 3);
    }

    #[test]
    fn the_strip_stays_small_on_a_long_list() {
        let todos: Vec<TodoItem> = (0..50)
            .map(|n| item(&format!("t{n}"), TodoStatus::Pending))
            .collect();
        assert!(
            strip_height(&todos, 40) <= 8,
            "the strip must not take over"
        );
    }
}
