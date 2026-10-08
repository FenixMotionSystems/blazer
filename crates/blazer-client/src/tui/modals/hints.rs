//! The shortcut legend on a modal's bottom border.
//!
//! Until now the only place a modal's keys were written down was the help
//! modal — which you have to already know how to open, and which does not know
//! which modal you are looking at. So `Ctrl+D` to delete a session was
//! discoverable by being told, once, and then by remembering.
//!
//! Drawn into the bottom border rather than as a row of its own: it costs no
//! height, it cannot be scrolled away from, and a legend on the frame reads as
//! chrome instead of as content.

use crate::tui::theme::Theme;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

/// One key and what it does: `("Ctrl+D", "borrar")`.
pub type Hint<'a> = (&'a str, &'a str);

/// Build the legend line for a modal's bottom border.
///
/// Keys are rendered in the accent colour and their labels dim, so the eye
/// finds the keys first — the same split the reference notification design uses
/// between a coloured title and a quieter body.
pub fn hint_line<'a>(hints: &[Hint<'a>], theme: &Theme) -> Line<'a> {
    let mut spans: Vec<Span> = vec![Span::raw(" ")];
    for (index, (key, label)) in hints.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(
                " · ",
                Style::default()
                    .fg(theme.fg_dim)
                    .add_modifier(Modifier::DIM),
            ));
        }
        spans.push(Span::styled(
            key.to_string(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            label.to_string(),
            Style::default().fg(theme.fg_dim),
        ));
    }
    spans.push(Span::raw(" "));
    Line::from(spans)
}

/// The width `hint_line` needs, borders excluded.
///
/// A legend wider than the modal is truncated by ratatui at an arbitrary point,
/// which can cut mid-key and show something that looks like a different
/// shortcut. Callers that can shrink their hint set check this first.
pub fn hint_width(hints: &[Hint<'_>]) -> usize {
    if hints.is_empty() {
        return 0;
    }
    let content: usize = hints
        .iter()
        .map(|(key, label)| key.chars().count() + 1 + label.chars().count())
        .sum();
    // " · " between each pair, plus a leading and trailing space.
    content + hints.len().saturating_sub(1) * 3 + 2
}

/// Pick the longest prefix of `hints` that fits in `width`.
///
/// Dropping from the end rather than scaling down: the hints are written most
/// important first, so a narrow terminal loses `Esc cerrar` before it loses
/// `Ctrl+D borrar`.
pub fn fit_hints<'a>(hints: &[Hint<'a>], width: usize) -> Vec<Hint<'a>> {
    let mut kept = hints.to_vec();
    while !kept.is_empty() && hint_width(&kept) > width {
        kept.pop();
    }
    kept
}

/// A picker's frame: rounded border, title above, shortcut legend below.
///
/// One place so every picker looks the same and a new one gets the legend by
/// construction rather than by remembering. `width` is the modal's full width;
/// the hints are trimmed to what fits inside the borders.
pub fn picker_block<'a>(
    title: impl Into<String>,
    hints: &[Hint<'a>],
    width: u16,
    theme: &Theme,
) -> ratatui::widgets::Block<'a> {
    use ratatui::widgets::{Block, BorderType, Borders};

    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", title.into()))
        .title_bottom(hint_line(
            &fit_hints(hints, width.saturating_sub(2) as usize),
            theme,
        ))
        .border_style(Style::default().fg(theme.primary))
}

/// What almost every list picker answers to.
///
/// Shared so the common three are worded identically everywhere: a legend that
/// says "mover" in one modal and "navegar" in the next teaches the reader that
/// the difference means something, when it does not.
pub const LIST_HINTS: [Hint<'static>; 3] =
    [("↑↓", "mover"), ("Enter", "elegir"), ("Esc", "cerrar")];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_counts_separators_and_padding() {
        // "Esc" + " " + "cerrar" = 10, plus the two outer spaces.
        assert_eq!(hint_width(&[("Esc", "cerrar")]), 12);
        // Two entries add " · " plus "↑↓ mover" — 8 chars, counted in chars and
        // not bytes, which is the whole reason the arrows are in this test.
        assert_eq!(
            hint_width(&[("Esc", "cerrar"), ("↑↓", "mover")]),
            12 + 3 + 8
        );
    }

    #[test]
    fn an_empty_set_needs_no_room() {
        assert_eq!(hint_width(&[]), 0);
    }

    #[test]
    fn a_narrow_modal_drops_the_least_important_first() {
        let hints = [("Ctrl+D", "borrar"), ("↑↓", "mover"), ("Esc", "cerrar")];

        let kept = fit_hints(&hints, 20);

        assert_eq!(
            kept.first().map(|(key, _)| *key),
            Some("Ctrl+D"),
            "the one worth showing survived: {kept:?}"
        );
        assert!(hint_width(&kept) <= 20);
    }

    #[test]
    fn everything_fits_when_there_is_room() {
        let hints = [("↑↓", "mover"), ("Esc", "cerrar")];
        assert_eq!(fit_hints(&hints, 200).len(), 2);
    }

    #[test]
    fn a_modal_too_narrow_for_even_one_hint_shows_none() {
        // Better an empty border than a legend cut mid-key, which reads as a
        // shortcut that does not exist.
        let hints = [("Ctrl+Shift+X", "algo muy largo")];
        assert!(fit_hints(&hints, 4).is_empty());
    }

    #[test]
    fn the_line_puts_the_key_before_its_label() {
        let theme = Theme::default();
        let line = hint_line(&[("Esc", "cerrar")], &theme);
        let rendered: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();

        assert_eq!(rendered, " Esc cerrar ");
    }

    #[test]
    fn separators_appear_between_pairs_and_not_at_the_edges() {
        let theme = Theme::default();
        let line = hint_line(&[("a", "uno"), ("b", "dos")], &theme);
        let rendered: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();

        assert_eq!(rendered, " a uno · b dos ");
    }
}
