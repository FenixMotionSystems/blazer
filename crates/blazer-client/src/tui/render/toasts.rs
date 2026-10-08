//! Drawing the toast stack.
//!
//! Laid out from the top-right corner downwards, over whatever is already on
//! screen — modals included. That is the point: a warning about a keypress must
//! be visible while the modal that provoked it is still open.
//!
//! The shape follows Fenix-Simulation-App's `.notification`: a left accent bar
//! in the kind's colour, an icon and title in that colour, the body dimmer
//! underneath, and a progress bar along the bottom edge that drains with the
//! remaining time.

use crate::tui::theme::Theme;
use crate::tui::toast::{Toast, ToastKind};
use crate::tui::App;
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
    Frame,
};
use std::time::Instant;

/// Widest a toast gets. The reference caps at 380px over a ~1200px window;
/// this is the same share of a normal terminal.
const MAX_WIDTH: u16 = 46;
const MIN_WIDTH: u16 = 26;
/// Distance from the right edge and from the top bar.
const MARGIN_X: u16 = 2;
const MARGIN_TOP: u16 = 3;
/// Blank rows between stacked toasts, so they read as separate cards.
const GAP: u16 = 1;

fn accent(kind: ToastKind, theme: &Theme) -> Color {
    match kind {
        ToastKind::Info => theme.info,
        ToastKind::Success => theme.success,
        ToastKind::Warning => theme.warning,
        // Critical borrows the error colour rather than inventing a fifth: the
        // difference the user needs to see is that it does not leave, and the
        // icon and the absent progress bar both say so.
        ToastKind::Error | ToastKind::Critical => theme.error,
    }
}

/// Wrap `body` to `width`, returning at most `max_lines` lines.
///
/// Hand-wrapped rather than left to `Wrap`, because the box has to be sized
/// before it is drawn and only the caller knows how many lines it got.
fn wrap_body(body: &str, width: usize, max_lines: usize) -> Vec<String> {
    if width == 0 || max_lines == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    for paragraph in body.split('\n') {
        let mut current = String::new();
        for word in paragraph.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if candidate.chars().count() <= width {
                current = candidate;
                continue;
            }
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            // A single word longer than the box (a URL, a path) is cut rather
            // than allowed to overflow the border.
            if word.chars().count() > width {
                let mut rest = word.chars().collect::<Vec<_>>();
                while rest.len() > width {
                    lines.push(rest[..width].iter().collect());
                    rest = rest[width..].to_vec();
                }
                current = rest.into_iter().collect();
            } else {
                current = word.to_string();
            }
        }
        lines.push(current);
    }
    // Drop the trailing empty line a body ending in '\n' produces, but keep
    // deliberate blank lines between paragraphs.
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            let trimmed: String = last.chars().take(width.saturating_sub(1)).collect();
            *last = format!("{trimmed}…");
        }
    }
    lines
}

/// Height of the box for a toast wrapped to `inner_width`.
fn toast_height(toast: &Toast, inner_width: usize) -> u16 {
    let body_lines = wrap_body(&toast.body, inner_width, 4).len() as u16;
    let header = u16::from(!toast.title.is_empty());
    // 2 borders + header + body, and a progress row only when there is a clock.
    2 + header + body_lines.max(1) + u16::from(!toast.kind.is_persistent())
}

pub fn render_toasts(f: &mut Frame, app: &App, theme: &Theme) {
    if app.toasts.is_empty() {
        return;
    }
    let screen = f.area();
    if screen.width < MIN_WIDTH + MARGIN_X * 2 || screen.height < MARGIN_TOP + 3 {
        // Too narrow to draw a card without mangling it. Silence beats a
        // corrupted overlay on top of a modal the user is trying to read.
        return;
    }

    let width = MAX_WIDTH
        .min(screen.width.saturating_sub(MARGIN_X * 2))
        .max(MIN_WIDTH);
    let inner_width = width.saturating_sub(4) as usize; // 2 borders + accent + pad
    let x = screen.width.saturating_sub(width + MARGIN_X);
    let now = Instant::now();

    let mut y = screen.y + MARGIN_TOP;
    for toast in app.toasts.iter() {
        let height = toast_height(toast, inner_width);
        if y + height > screen.y + screen.height {
            // Ran out of room. The rest stay in the stack and appear as the
            // ones above them expire.
            break;
        }
        render_one(
            f,
            Rect {
                x,
                y,
                width,
                height,
            },
            toast,
            theme,
            now,
        );
        y += height + GAP;
    }
}

fn render_one(f: &mut Frame, area: Rect, toast: &Toast, theme: &Theme, now: Instant) {
    let color = accent(toast.kind, theme);

    f.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .style(Style::default().bg(theme.bg_alt));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    // The left accent bar. A full-height column of half-blocks, which is as
    // close as a cell grid gets to the reference's 4px border-left.
    let bar = Rect { width: 1, ..inner };
    f.render_widget(
        Paragraph::new(
            (0..inner.height)
                .map(|_| Line::from(Span::styled("▌", Style::default().fg(color))))
                .collect::<Vec<_>>(),
        ),
        bar,
    );

    let text_area = Rect {
        x: inner.x + 2,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    if text_area.width == 0 {
        return;
    }

    let mut lines: Vec<Line> = Vec::new();
    if !toast.title.is_empty() {
        lines.push(Line::from(vec![
            Span::styled(
                format!("{} ", toast.kind.icon()),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                toast.title.clone(),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    let body_width = text_area.width as usize;
    for line in wrap_body(&toast.body, body_width, 4) {
        lines.push(Line::from(Span::styled(
            line,
            Style::default().fg(theme.fg),
        )));
    }
    if lines.is_empty() {
        return;
    }

    let body_height = text_area
        .height
        .saturating_sub(u16::from(!toast.kind.is_persistent()));
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }),
        Rect {
            height: body_height,
            ..text_area
        },
    );

    if toast.kind.is_persistent() {
        return;
    }

    // The draining bar. Drawn on the last inner row, full width under the text.
    let fraction = toast.remaining_fraction(now);
    let track = text_area.width as usize;
    let filled = ((track as f32) * fraction).round() as usize;
    let bar_row = Rect {
        y: inner.y + inner.height.saturating_sub(1),
        height: 1,
        ..text_area
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("━".repeat(filled), Style::default().fg(color)),
            Span::styled(
                "━".repeat(track.saturating_sub(filled)),
                Style::default()
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::DIM),
            ),
        ])),
        bar_row,
    );
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use crate::tui::toast::ToastKind;
    use crate::tui::App;
    use ratatui::{backend::TestBackend, Terminal};

    /// Draw the stack and return the screen as one string.
    ///
    /// The point is less what it contains than that it draws at all: every
    /// bug this can catch — a rect past the edge, a negative bar width, a
    /// zero-height inner area — is a panic that would take the TUI down with
    /// it, and none of them are reachable from the pure helpers above.
    fn screen_with(w: u16, h: u16, build: impl FnOnce(&mut App)) -> String {
        let mut app = App::default();
        build(&mut app);
        let theme = app.theme.clone();
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_toasts(f, &app, &theme))
            .expect("the toast overlay must not panic");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn a_toast_draws_its_title_and_body() {
        let screen = screen_with(80, 24, |app| {
            app.toasts.push(
                ToastKind::Warning,
                "Sesiones",
                "No puedes borrar la abierta",
            );
        });

        assert!(screen.contains("Sesiones"), "title missing");
        assert!(screen.contains("No puedes borrar"), "body missing");
        assert!(screen.contains('!'), "the warning icon is there");
    }

    #[test]
    fn a_full_stack_fits_on_an_ordinary_terminal() {
        // The cap exists so this holds: on 80x24 every toast the stack keeps
        // is actually drawn. A cap whose last card never renders is a queue
        // into a void.
        let screen = screen_with(80, 24, |app| {
            for i in 0..5 {
                app.toasts
                    .push(ToastKind::Error, format!("Error {i}"), "algo ha fallado");
            }
        });

        assert!(screen.contains("Error 2"), "the oldest kept one is drawn");
        assert!(screen.contains("Error 4"), "and so is the newest");
    }

    #[test]
    fn a_terminal_too_small_draws_nothing_instead_of_tearing() {
        // Reachable by dragging a window narrow mid-session. Anything drawn at
        // this size lands on top of a modal as garbage.
        let screen = screen_with(20, 6, |app| {
            app.toasts.push(ToastKind::Info, "t", "cuerpo");
        });

        assert!(!screen.contains("cuerpo"), "nothing was drawn: {screen:?}");
    }

    #[test]
    fn a_short_terminal_clips_the_overflow_rather_than_drawing_past_the_edge() {
        // Two five-row cards do not fit in nine rows below the top margin. The
        // one that does not fit waits its turn; drawing it anyway would write
        // outside the buffer.
        let screen = screen_with(80, 9, |app| {
            app.toasts.push(ToastKind::Info, "T0", "c");
            app.toasts.push(ToastKind::Info, "T1", "c");
        });

        assert!(screen.contains("T0"), "the first one still shows");
        assert!(!screen.contains("T1"), "the second was held back");
    }

    #[test]
    fn a_very_long_body_stays_inside_the_card() {
        let screen = screen_with(80, 24, |app| {
            app.toasts.push(
                ToastKind::Error,
                "Fallo",
                "una explicación larguísima que no cabe de ninguna manera en una \
                 tarjeta estrecha y que por tanto tiene que recortarse sola sin \
                 desbordar el borde ni romper la caja que la contiene",
            );
        });

        // The card is capped at MAX_WIDTH, so the left of the screen stays
        // clear. Chunked by CHARS and not bytes: the border glyphs are
        // multi-byte, and slicing the buffer by bytes cuts them in half and
        // fails for a reason that has nothing to do with layout.
        let cells: Vec<char> = screen.chars().collect();
        for row in cells.chunks(80) {
            assert!(
                row.iter().take(20).all(|ch| *ch == ' '),
                "content spilled left of the card: {:?}",
                row.iter().collect::<String>()
            );
        }
    }

    #[test]
    fn an_empty_stack_draws_nothing_at_all() {
        let screen = screen_with(80, 24, |_| {});
        assert!(screen.trim().is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_long_word_is_cut_rather_than_left_to_overflow() {
        // A path or URL wider than the card must not spill past the border.
        let lines = wrap_body("https://example.com/un/camino/absurdamente/largo", 10, 6);

        assert!(
            lines.iter().all(|line| line.chars().count() <= 10),
            "every line fits: {lines:?}"
        );
        assert!(lines.len() > 1, "it was actually split");
    }

    #[test]
    fn wrapping_breaks_on_words_when_it_can() {
        let lines = wrap_body("uno dos tres cuatro", 9, 6);
        assert_eq!(lines, vec!["uno dos", "tres", "cuatro"]);
    }

    #[test]
    fn an_over_long_body_is_truncated_with_an_ellipsis() {
        let lines = wrap_body("uno dos tres cuatro cinco seis siete ocho", 5, 2);

        assert_eq!(lines.len(), 2);
        assert!(
            lines.last().unwrap().ends_with('…'),
            "the cut is visible: {lines:?}"
        );
    }

    #[test]
    fn explicit_newlines_are_kept() {
        let lines = wrap_body("primera\nsegunda", 20, 6);
        assert_eq!(lines, vec!["primera", "segunda"]);
    }

    #[test]
    fn a_zero_width_box_yields_nothing_instead_of_looping() {
        // Reachable on a terminal narrowed mid-session; an infinite loop here
        // would hang the UI thread.
        assert!(wrap_body("hola", 0, 4).is_empty());
    }

    #[test]
    fn a_persistent_toast_is_one_row_shorter_for_the_missing_bar() {
        let timed = Toast {
            id: 0,
            kind: ToastKind::Warning,
            title: "t".into(),
            body: "una línea".into(),
            born: Instant::now(),
            ttl: Duration::from_secs(5),
        };
        let persistent = Toast {
            kind: ToastKind::Critical,
            ..timed.clone()
        };

        assert_eq!(toast_height(&timed, 20), toast_height(&persistent, 20) + 1);
    }

    #[test]
    fn a_toast_without_a_title_loses_the_header_row() {
        let titled = Toast {
            id: 0,
            kind: ToastKind::Info,
            title: "t".into(),
            body: "cuerpo".into(),
            born: Instant::now(),
            ttl: Duration::from_secs(5),
        };
        let untitled = Toast {
            title: String::new(),
            ..titled.clone()
        };

        assert_eq!(toast_height(&titled, 20), toast_height(&untitled, 20) + 1);
    }

    #[test]
    fn an_empty_body_still_reserves_a_row() {
        // Otherwise the box collapses to its own borders and renders as a line.
        let toast = Toast {
            id: 0,
            kind: ToastKind::Info,
            title: "t".into(),
            body: String::new(),
            born: Instant::now(),
            ttl: Duration::from_secs(5),
        };

        assert!(toast_height(&toast, 20) >= 4);
    }
}
