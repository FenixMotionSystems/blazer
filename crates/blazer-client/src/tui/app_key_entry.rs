//! `/key <service>` — put an API key where Blazer keeps them, without pasting
//! it into the chat.
//!
//! A key typed into a conversation goes to the model's provider, into the
//! session log and into the transcripts; typed here it is masked on screen and
//! written only to the credential store (`~/.blazer/auth.json`, private to the
//! owner). Meant for services that are not a chat provider — fal for image and
//! video generation above all — which had no screen of their own.

use super::modals::hints;
use super::modals::{centered_rect, shrink_to_content, AppModal};
use super::text_utils::{next_char_boundary, prev_char_boundary};
use super::theme::Theme;
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph, Wrap},
    Frame,
};

#[derive(Clone)]
pub struct KeyEntryModal {
    /// The id the key is filed under: `fal`, `openrouter`, `exa`…
    pub provider: String,
    /// Which text introduces the field. Absent is `/key`'s own; a credential
    /// that is not an API key (`/server access`) says what it is for.
    pub intro: Option<&'static str>,
    pub input: String,
    cursor: usize,
    pub error: Option<String>,
}

impl KeyEntryModal {
    pub fn new(provider: &str) -> Self {
        Self {
            provider: provider.trim().to_lowercase(),
            intro: None,
            input: String::new(),
            cursor: 0,
            error: None,
        }
    }

    pub fn with_intro(mut self, intro: &'static str) -> Self {
        self.intro = Some(intro);
        self
    }

    pub fn insert(&mut self, text: &str) {
        // A key is one token; whatever line breaks came with a paste go.
        let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        self.input.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
        self.error = None;
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            let start = prev_char_boundary(&self.input, self.cursor);
            self.input.replace_range(start..self.cursor, "");
            self.cursor = start;
        }
    }

    fn delete_forward(&mut self) {
        if self.cursor < self.input.len() {
            let end = next_char_boundary(&self.input, self.cursor);
            self.input.replace_range(self.cursor..end, "");
        }
    }

    /// The masked field: dots, never the key.
    pub fn masked(&self) -> String {
        "•".repeat(self.input.chars().count())
    }
}

/// Where `/key <service>` files a key.
///
/// A built-in connector's token is the machine's, not one surface's: it goes to
/// the `connectors` namespace, the one `github`, `figma` and `mail` read, so
/// the token filed here is the token they use. Everything else keeps landing in
/// the surface's own namespace, where provider keys have always lived.
pub fn key_namespace_for_service(service: &str, surface_namespace: &str) -> String {
    match blazer_common::connectors::connector_by_id(service) {
        Some(_) => blazer_common::auth::CONNECTORS_NAMESPACE.to_string(),
        None => surface_namespace.to_string(),
    }
}

/// Ids that can be filed: letters, digits, `-`, `_`, `.`.
pub fn valid_provider_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

impl App {
    /// The one place the TUI files an API key that arrived as an argument.
    /// `/key <servicio>` opens a masked field; `/exa <clave>`,
    /// `/provider api-key` and `/provider remote` are argument forms that go
    /// through here, so all of them write to the same credential store with the
    /// same namespace rules. `/login` is not one of these: it is a session.
    pub(super) fn store_key_for_service(
        &self,
        service: &str,
        key: &str,
    ) -> anyhow::Result<std::path::PathBuf> {
        let surface_namespace = self
            .connection_snapshot
            .auth_namespace
            .clone()
            .unwrap_or_else(|| "tui".to_string());
        let namespace = key_namespace_for_service(service, &surface_namespace);
        blazer_common::store_provider_api_key(&namespace, service, key.trim())
    }

    /// `/key`: no argument says how it works; `/key fal` opens the field.
    pub(super) fn start_key_entry(&mut self, args: &[&str]) {
        let Some(provider) = args.first().map(|a| a.trim().to_lowercase()) else {
            let message = tr!(self, "key-usage").to_string();
            self.push_system_message(message);
            return;
        };
        if !valid_provider_id(&provider) {
            let message = i18n::t(&self.lang, "key-bad-id", &[("id", &provider)]).to_string();
            self.push_system_message(message);
            return;
        }
        self.modal = Some(AppModal::KeyEntry(KeyEntryModal::new(&provider)));
        self.modal_scroll = 0;
    }

    pub(super) fn handle_key_entry_key(&mut self, key: KeyEvent) -> bool {
        let Some(AppModal::KeyEntry(modal)) = self.modal.as_mut() else {
            return false;
        };
        // The field owns every other key, so it is the one that has to let the
        // repaint chord through: swallowing it left a screen that had gone out
        // of step with no way back.
        if crate::tui::run_loop::is_repaint_shortcut(&key) {
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.modal = None;
                return true;
            }
            KeyCode::Char('c') if ctrl => {
                self.modal = None;
                return true;
            }
            KeyCode::Enter => {
                self.save_key_entry();
                return true;
            }
            KeyCode::Backspace => modal.backspace(),
            KeyCode::Delete => modal.delete_forward(),
            KeyCode::Left => modal.cursor = prev_char_boundary(&modal.input, modal.cursor),
            KeyCode::Right => modal.cursor = next_char_boundary(&modal.input, modal.cursor),
            KeyCode::Home => modal.cursor = 0,
            KeyCode::End => modal.cursor = modal.input.len(),
            KeyCode::Char('u') if ctrl => {
                modal.input.clear();
                modal.cursor = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                let mut buf = [0u8; 4];
                modal.insert(c.encode_utf8(&mut buf));
            }
            _ => {}
        }
        true
    }

    pub(super) fn key_entry_paste(&mut self, text: &str) -> bool {
        let Some(AppModal::KeyEntry(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.insert(text);
        true
    }

    fn save_key_entry(&mut self) {
        let Some(AppModal::KeyEntry(modal)) = self.modal.as_mut() else {
            return;
        };
        if modal.input.trim().is_empty() {
            modal.error = Some(tr!(self, "key-empty").to_string());
            return;
        }
        let provider = modal.provider.clone();
        let key = modal.input.trim().to_string();
        match self.store_key_for_service(&provider, &key) {
            Ok(_) => {
                self.modal = None;
                // A token for the door changes what every outbound request
                // carries, so the change takes effect now, not at restart.
                Self::configure_access_from(&self.connection_snapshot);
                let message = i18n::t(&self.lang, "key-saved", &[("id", &provider)]).to_string();
                self.push_system_message(message);
            }
            Err(error) => {
                if let Some(AppModal::KeyEntry(modal)) = self.modal.as_mut() {
                    modal.error = Some(
                        i18n::t(&self.lang, "key-failed", &[("error", &error.to_string())])
                            .to_string(),
                    );
                }
            }
        }
    }
}

pub fn render_key_entry_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let modal = match app.modal.as_ref() {
        Some(AppModal::KeyEntry(m)) => m.clone(),
        _ => return,
    };
    let outer = centered_rect(70, 60, f.area());
    let intro = i18n::t(
        &app.lang,
        modal.intro.unwrap_or("key-intro"),
        &[("id", &modal.provider)],
    )
    .to_string();
    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(intro, Style::default().fg(theme.fg))),
        Line::default(),
        Line::from(vec![
            Span::styled("▌ ", Style::default().fg(theme.accent)),
            Span::styled(modal.masked(), Style::default().fg(theme.fg)),
        ]),
        Line::default(),
        Line::from(Span::styled(
            tr!(app, "key-where").to_string(),
            Style::default().fg(theme.fg_dim),
        )),
    ];
    if let Some(error) = &modal.error {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            error.clone(),
            Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD),
        )));
    }
    let area = shrink_to_content(outer, (lines.len() + 2) as u16);
    app.modal_rendered_area = Some(area);
    f.render_widget(Clear, area);
    let save = tr!(app, "key-hint-save").to_string();
    let cancel = tr!(app, "key-hint-cancel").to_string();
    let clear = tr!(app, "key-hint-clear").to_string();
    let block = hints::picker_block(
        i18n::t(&app.lang, "key-title", &[("id", &modal.provider)]).to_string(),
        &[
            ("Enter", save.as_str()),
            ("Esc", cancel.as_str()),
            // Ctrl+U emptied the field all along and the legend never said so.
            ("Ctrl+U", clear.as_str()),
        ],
        area.width,
        theme,
    );
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
    let x = area.x
        + 3
        + modal
            .input
            .chars()
            .count()
            .min(area.width.saturating_sub(6) as usize) as u16;
    f.set_cursor_position((x, area.y + 3));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn open(provider: &str) -> App {
        let mut app = App::default();
        app.modal = Some(AppModal::KeyEntry(KeyEntryModal::new(provider)));
        app
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            app.handle_key_entry_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
    }

    fn modal(app: &App) -> &KeyEntryModal {
        match app.modal.as_ref() {
            Some(AppModal::KeyEntry(m)) => m,
            _ => panic!("the key field is not open"),
        }
    }

    #[test]
    fn the_screen_shows_dots_and_never_the_key() {
        let mut app = open("fal");
        type_text(&mut app, "sk-secret-123");
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|f| render_key_entry_modal(f, &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("•••••••••••••"), "{screen}");
        assert!(
            !screen.contains("secret"),
            "the key must not be drawn: {screen}"
        );
    }

    #[test]
    fn a_pasted_key_loses_its_line_breaks_and_spaces() {
        let mut app = open("fal");
        assert!(app.key_entry_paste("  abc\ndef  \n"));
        assert_eq!(modal(&app).input, "abcdef");
    }

    #[test]
    fn an_empty_key_is_not_saved() {
        let mut app = open("fal");
        app.handle_key_entry_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(modal(&app).error.is_some(), "stays open and says why");
    }

    #[test]
    fn escape_closes_without_saving() {
        let mut app = open("fal");
        type_text(&mut app, "abc");
        app.handle_key_entry_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());
    }

    /// A connector's token is the machine's, not one surface's: it goes to the
    /// namespace every surface reads, which is where `github`, `figma` and
    /// `mail` look. A provider key stays where it was.
    #[test]
    fn a_connectors_token_is_filed_where_the_connector_reads_it() {
        assert_eq!(
            key_namespace_for_service("github", "tui"),
            blazer_common::auth::CONNECTORS_NAMESPACE
        );
        assert_eq!(
            key_namespace_for_service("Figma", "tui"),
            blazer_common::auth::CONNECTORS_NAMESPACE
        );
        assert_eq!(key_namespace_for_service("openrouter", "tui"), "tui");
        assert_eq!(key_namespace_for_service("fal", "server"), "server");
    }

    #[test]
    fn only_plain_ids_can_be_filed() {
        assert!(valid_provider_id("fal"));
        assert!(valid_provider_id("my-provider_2"));
        assert!(!valid_provider_id(""));
        assert!(!valid_provider_id("../etc"));
        assert!(!valid_provider_id("a b"));
    }

    /// Ctrl+U emptied the field from the first day and the legend only named
    /// Enter and Esc. A key that works and is not written down is a key nobody
    /// uses.
    #[test]
    fn the_legend_names_ctrl_u() {
        for (lang, expected) in [
            (crate::tui::i18n::lang_es(), "borrar todo"),
            (crate::tui::i18n::lang_en(), "erase all"),
        ] {
            let mut app = open("fal");
            app.lang = lang.clone();
            let theme = Theme::default();
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            terminal
                .draw(|f| render_key_entry_modal(f, &mut app, &theme))
                .unwrap();
            let screen: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(
                screen.contains("Ctrl+U") && screen.contains(expected),
                "{lang}: the key field legend must name Ctrl+U {expected:?}:\n{screen}"
            );
        }
    }

    /// And the key really does empty it, cursor included.
    #[test]
    fn ctrl_u_clears_what_was_typed() {
        let mut app = open("fal");
        type_text(&mut app, "sk-abc");
        app.handle_key_entry_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(modal(&app).input, "");
        assert_eq!(modal(&app).cursor, 0);
    }

    /// The repaint chord belongs to the screen, not to the field: with the key
    /// field open Ctrl+L was swallowed, so a screen that had gone out of step
    /// had no way back.
    #[test]
    fn the_key_field_leaves_the_repaint_chord_alone() {
        let mut app = open("fal");
        type_text(&mut app, "sk-abc");
        let consumed =
            app.handle_key_entry_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL));
        assert!(!consumed, "the repaint chord has to reach the run loop");
        assert_eq!(modal(&app).input, "sk-abc", "and type nothing");
    }
}
