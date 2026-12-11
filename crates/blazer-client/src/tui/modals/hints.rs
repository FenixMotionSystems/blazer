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

/// Every label a legend may say, named by its catalogue key.
///
/// A legend is chrome: written once, read in the language of the TUI. Naming
/// the label by its key is what makes that possible — a literal is a label in
/// one language with nothing to fall back on, which is how the footers of these
/// modals stayed in Spanish while the interface was English.
pub mod label {
    pub const MOVE: &str = "picker-hint-move";
    pub const CHOOSE: &str = "picker-hint-choose";
    pub const CLOSE: &str = "picker-hint-close";
    pub const TYPE: &str = "picker-hint-type";
    pub const FILTER: &str = "picker-hint-filter";
    pub const OPEN: &str = "picker-hint-open";
    pub const BACK: &str = "picker-hint-back";
    pub const LAUNCH: &str = "picker-hint-launch";
    pub const SHEET: &str = "picker-hint-sheet";
    pub const SAVE: &str = "picker-hint-save";
    pub const CANCEL: &str = "picker-hint-cancel";
    pub const CONFIGURE: &str = "picker-hint-configure";
    pub const ADD: &str = "picker-hint-add";
    pub const KEY: &str = "picker-hint-key";
    pub const DISCONNECT: &str = "picker-hint-disconnect";
    pub const ACTIVATE: &str = "picker-hint-activate";
    /// Lote 163: one key flips a provider on or off without deleting it, and a
    /// legend that does not say so is a switch nobody finds.
    pub const ENABLE: &str = "picker-hint-enable";
    pub const DELETE_TWICE: &str = "picker-hint-delete-twice";
    pub const MARK: &str = "picker-hint-mark";
    /// A key whose name is a word, and the words this modal needed first: a
    /// click marks a row, a second click applies it (lote 191, decision 7).
    pub const ONE_CLICK: &str = "picker-hint-one-click";
    pub const TWO_CLICKS: &str = "picker-hint-two-clicks";
    pub const APPROVE: &str = "picker-hint-approve";
    pub const REJECT: &str = "picker-hint-reject";
    pub const EXIT: &str = "picker-hint-exit";
    pub const CLEAR: &str = "picker-hint-clear";
    pub const LEVEL: &str = "picker-hint-level";
    pub const CHANGE: &str = "picker-hint-change";
    pub const TASK: &str = "picker-hint-task";
    pub const MODEL: &str = "picker-hint-model";
    pub const MODEL_AND_EFFORT: &str = "picker-hint-model-and-effort";
    pub const ANOTHER_MODEL: &str = "picker-hint-another-model";
    pub const ADD_FROM_FAL: &str = "picker-hint-add-from-fal";
    pub const AS_DEFAULT: &str = "picker-hint-as-default";
    pub const SPACE: &str = "picker-hint-space";
    /// Lote 195: the key that offers the models of every kind, the way out
    /// when the type a selector resolved is not the one the person wants.
    pub const ALL_KINDS: &str = "picker-hint-all-kinds";
    /// `/help`'s own four: they were already in the catalogue (lote 59) and
    /// they say what the help answers, which is not quite what a picker does.
    pub const HELP_MOVE: &str = "help-hint-move";
    pub const HELP_DETAIL: &str = "help-hint-detail";
    pub const HELP_RUN: &str = "help-hint-run";
    pub const HELP_CLOSE: &str = "help-hint-close";

    /// Every label, for the test that walks both catalogues.
    pub const ALL: &[&str] = &[
        MOVE,
        CHOOSE,
        CLOSE,
        TYPE,
        FILTER,
        OPEN,
        BACK,
        LAUNCH,
        SHEET,
        SAVE,
        CANCEL,
        CONFIGURE,
        ADD,
        KEY,
        DISCONNECT,
        ACTIVATE,
        ENABLE,
        DELETE_TWICE,
        MARK,
        ONE_CLICK,
        TWO_CLICKS,
        APPROVE,
        REJECT,
        EXIT,
        CLEAR,
        LEVEL,
        CHANGE,
        TASK,
        MODEL,
        MODEL_AND_EFFORT,
        ANOTHER_MODEL,
        ADD_FROM_FAL,
        AS_DEFAULT,
        SPACE,
        ALL_KINDS,
        HELP_MOVE,
        HELP_DETAIL,
        HELP_RUN,
        HELP_CLOSE,
    ];
}

/// A legend resolved in the language of the TUI, owning its labels.
///
/// The `(key, label)` shape the renderer wants borrows its strings; this keeps
/// the resolved labels alive long enough to draw with and hands out that view.
pub struct Legend {
    hints: Vec<(String, String)>,
}

impl Legend {
    /// `pairs` are `(key as it is written, label as a catalogue key)`. A key
    /// that is a word rather than a glyph is translated by the caller with
    /// [`word`], so the whole legend speaks one language.
    pub fn new(lang: &unic_langid::LanguageIdentifier, pairs: &[(&str, &str)]) -> Self {
        let hints = pairs
            .iter()
            .map(|(key, text)| {
                (
                    key.to_string(),
                    crate::tui::i18n::t_simple(lang, text).to_string(),
                )
            })
            .collect();
        Self { hints }
    }

    /// The borrowed view `picker_block` and `hint_line` take.
    pub fn hints(&self) -> Vec<Hint<'_>> {
        self.hints
            .iter()
            .map(|(key, text)| (key.as_str(), text.as_str()))
            .collect()
    }
}

/// A key whose name is a word, in the language of the TUI: `escribe` / `type`,
/// `Espacio` / `Space`. A glyph (`↑↓`, `Esc`, `Ctrl+R`) needs no translating.
pub fn word(lang: &unic_langid::LanguageIdentifier, key: &str) -> String {
    crate::tui::i18n::t_simple(lang, key).to_string()
}

/// What almost every list picker answers to.
///
/// Shared so the common three are worded identically everywhere: a legend that
/// says "mover" in one modal and "navegar" in the next teaches the reader that
/// the difference means something, when it does not.
pub const LIST_HINTS: [(&str, &str); 3] = [
    ("↑↓", label::MOVE),
    ("Enter", label::CHOOSE),
    ("Esc", label::CLOSE),
];

/// The shared three, in the language of the TUI.
pub fn list_hints(lang: &unic_langid::LanguageIdentifier) -> Legend {
    Legend::new(lang, &LIST_HINTS)
}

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

    fn es() -> unic_langid::LanguageIdentifier {
        "es".parse().expect("es is a valid language tag")
    }

    fn en() -> unic_langid::LanguageIdentifier {
        "en".parse().expect("en is a valid language tag")
    }

    fn rendered(legend: &Legend) -> String {
        legend
            .hints()
            .iter()
            .map(|(key, text)| format!("{key} {text}"))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// The footer of a modal is read by the same person as its title, in the
    /// same language. This one used to say "mover · elegir · cerrar" with the
    /// interface in English.
    #[test]
    fn the_shared_list_legend_speaks_the_language_of_the_tui() {
        let spanish = rendered(&list_hints(&es()));
        let english = rendered(&list_hints(&en()));

        assert_eq!(spanish, "↑↓ mover · Enter elegir · Esc cerrar");
        assert_eq!(english, "↑↓ move · Enter choose · Esc close");
    }

    /// A label with no entry in a catalogue is a legend that reads
    /// `{missing: picker-hint-…}` — the failure mode this whole module exists
    /// to prevent. Walking every label a legend can say keeps a new one from
    /// shipping half-translated.
    #[test]
    fn every_label_a_legend_can_say_is_in_both_catalogues() {
        for lang in [es(), en()] {
            for key in label::ALL {
                let text = crate::tui::i18n::t_simple(&lang, key).to_string();
                assert!(
                    !text.contains("{missing"),
                    "{key} has no entry in the {lang} catalogue"
                );
                assert!(!text.trim().is_empty(), "{key} is empty in {lang}");
            }
        }
        // …and the two catalogues really are two: a label identical in both is
        // a label somebody forgot to translate.
        let same: Vec<&&str> = label::ALL
            .iter()
            .filter(|key| {
                crate::tui::i18n::t_simple(&es(), key) == crate::tui::i18n::t_simple(&en(), key)
            })
            .collect();
        assert!(same.is_empty(), "these labels say the same in es and en: {same:?}");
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
