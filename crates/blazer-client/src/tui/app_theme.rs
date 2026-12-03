use super::list_filter::{edit_filter, FilterEdit};
use super::*;

/// Read the configured theme name from the client config (`[ui] theme`),
/// without depending on the full config struct — same pattern as i18n's
/// `lang_from_config_file`.
fn theme_name_from_config_file() -> Option<String> {
    let path = super::config_paths::find_client_config_path()?;
    let content = std::fs::read_to_string(path).ok()?;
    let value: toml::Value = content.parse().ok()?;
    Some(value.get("ui")?.get("theme")?.as_str()?.to_string())
}

impl App {
    /// Load the theme catalog (embedded shipped themes + `themes/` dir
    /// overrides) and pick the active one with this priority: `[ui] theme`
    /// in client config → "default" → first available → hardcoded
    /// `Theme::default()`. Never fails and never empty (embedded set).
    pub(super) fn startup_themes() -> (Theme, String, Vec<(String, Theme)>) {
        let dir = super::config_paths::find_themes_dir();
        let available = Theme::catalog(dir.as_deref());
        let pick = |name: &str| available.iter().find(|(n, _)| n == name);
        if let Some(configured) = theme_name_from_config_file() {
            if let Some((n, t)) = pick(&configured) {
                return (t.clone(), n.clone(), available);
            }
            tracing::warn!(theme = %configured, "configured theme not found, falling back");
        }
        if let Some((n, t)) = pick("default") {
            return (t.clone(), n.clone(), available);
        }
        if let Some((n, t)) = available.first() {
            return (t.clone(), n.clone(), available);
        }
        (Theme::default(), "default".to_string(), available)
    }

    /// Switch the active theme by name (case-insensitive). The render loop
    /// reads `self.theme` every frame, so the next frame picks the change up.
    /// The choice is persisted to the client config; a persistence failure
    /// only logs a warning (the session change still applies).
    pub(crate) fn set_active_theme(&mut self, name: &str) -> String {
        match self.apply_theme(name) {
            Some(n) => {
                Self::persist_theme(&n);
                crate::tr!(self, "cmd-theme-changed", name = n).to_string()
            }
            None => crate::tr!(self, "cmd-theme-unknown", name = name.to_string()).to_string(),
        }
    }

    /// Apply a theme by name (case-insensitive) WITHOUT persisting — the
    /// theme picker's live preview uses this (P13); persistence happens only
    /// on Enter. Returns the canonical theme name on success.
    pub(crate) fn apply_theme(&mut self, name: &str) -> Option<String> {
        let found = self
            .available_themes
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name));
        let (n, t) = found?;
        let n = n.clone();
        self.theme = t.clone();
        self.active_theme_name = n.clone();
        Some(n)
    }

    // ------------------------------------------------------------------
    // P13 — Theme picker modal (live preview + swatches)
    // ------------------------------------------------------------------

    /// Open the theme picker modal (`/theme` without arguments). The
    /// selection starts on the active theme; the original theme name is
    /// remembered so Esc can restore it after live previews.
    pub(crate) fn open_theme_picker(&mut self) -> String {
        let count = self.available_themes.len();
        if count == 0 {
            return crate::tr!(self, "cmd-theme-unknown", name = "-".to_string()).to_string();
        }
        let selected = self
            .available_themes
            .iter()
            .position(|(n, _)| *n == self.active_theme_name)
            .unwrap_or(0);
        self.modal = Some(AppModal::ThemePicker(ThemePickerModal {
            title: crate::tr!(self, "theme-picker-title").to_string(),
            subtitle: crate::tr!(self, "theme-picker-subtitle").to_string(),
            filtered_indices: (0..count).collect(),
            filter: String::new(),
            regex_error: None,
            selected,
            original_theme_name: self.active_theme_name.clone(),
        }));
        self.modal_scroll = 0;
        // Nothing for the chat: the subtitle already says that moving previews
        // and Esc restores (lote 70).
        String::new()
    }

    /// Name of the theme currently under the picker cursor.
    fn theme_picker_selected_name(&self) -> Option<String> {
        let Some(AppModal::ThemePicker(modal)) = self.modal.as_ref() else {
            return None;
        };
        let idx = *modal.filtered_indices.get(modal.selected)?;
        self.available_themes.get(idx).map(|(n, _)| n.clone())
    }

    /// Live-preview the theme under the cursor (no persistence).
    pub(super) fn preview_theme_picker_selection(&mut self) {
        if let Some(name) = self.theme_picker_selected_name() {
            self.apply_theme(&name);
        }
    }

    pub(super) fn move_theme_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::ThemePicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if !modal.filtered_indices.is_empty() {
            let len = modal.filtered_indices.len() as isize;
            let next = (modal.selected as isize + delta).clamp(0, len - 1) as usize;
            modal.selected = next;
        }
        self.preview_theme_picker_selection();
        true
    }

    pub(super) fn update_theme_picker_filter(
        &mut self,
        push: Option<char>,
        backspace: bool,
    ) -> bool {
        let Some(AppModal::ThemePicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if let Some(edit) = FilterEdit::from_keys(push, backspace) {
            edit_filter(&mut modal.filter, edit);
        }
        // Case-insensitive substring match over the theme names (10 items —
        // regex overkill here, unlike the model picker's hundreds).
        let needle = modal.filter.trim().to_lowercase();
        let count = self.available_themes.len();
        let filtered: Vec<usize> = (0..count)
            .filter(|idx| {
                needle.is_empty()
                    || self
                        .available_themes
                        .get(*idx)
                        .map_or(false, |(n, _)| n.to_lowercase().contains(&needle))
            })
            .collect();
        let Some(AppModal::ThemePicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.filtered_indices = filtered;
        modal.regex_error = None;
        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
        }
        self.preview_theme_picker_selection();
        true
    }

    /// Text pasted while the theme picker is open: its filter, as one line.
    pub(super) fn theme_picker_paste_text(&mut self, text: &str) -> bool {
        let Some(AppModal::ThemePicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        let text = crate::tui::paste::paste_line(text);
        if text.is_empty() {
            return false;
        }
        modal.filter.push_str(&text);
        // The same re-filter a typed character runs, with no edit: it also
        // re-previews the theme under the cursor.
        self.update_theme_picker_filter(None, false)
    }

    /// Enter: keep the previewed theme, persist it, close the modal.
    pub(super) fn confirm_theme_picker(&mut self) -> bool {
        if !matches!(self.modal, Some(AppModal::ThemePicker(_))) {
            return false;
        }
        if let Some(name) = self.theme_picker_selected_name() {
            self.apply_theme(&name);
            Self::persist_theme(&name);
            let msg = crate::tr!(self, "cmd-theme-changed", name = name).to_string();
            self.close_modal();
            self.push_system_message(msg);
        } else {
            self.close_modal();
        }
        true
    }

    /// Esc: restore the theme that was active when the picker opened.
    pub(super) fn cancel_theme_picker(&mut self) -> bool {
        let Some(AppModal::ThemePicker(modal)) = self.modal.as_ref() else {
            return false;
        };
        let original = modal.original_theme_name.clone();
        self.apply_theme(&original);
        self.close_modal();
        true
    }

    /// Persist the theme choice to the client config (`[ui] theme`).
    fn persist_theme(name: &str) {
        let result = Self::load_client_toml_for_write().and_then(|(path, mut config)| {
            config.ui.get_or_insert_with(Default::default).theme = Some(name.to_string());
            Self::save_client_toml(&path, &config)
        });
        if let Err(e) = result {
            tracing::warn!(error = %e, "failed to persist theme choice");
        }
    }
}

#[cfg(test)]
mod theme_picker_tests {
    use super::*;

    fn app_with_themes() -> App {
        let mut app = App::default();
        let mut dark = Theme::default();
        let mut light = Theme::default();
        // Distinct primaries so a preview is observable.
        dark.primary = ratatui::style::Color::Rgb(1, 2, 3);
        light.primary = ratatui::style::Color::Rgb(250, 251, 252);
        app.available_themes = vec![
            ("alpha-dark".into(), dark),
            ("beta-light".into(), light),
            ("gamma-dark".into(), Theme::default()),
        ];
        app.active_theme_name = "alpha-dark".into();
        app.theme = app.available_themes[0].1.clone();
        app
    }

    #[test]
    fn open_selects_the_active_theme() {
        let mut app = app_with_themes();
        app.open_theme_picker();
        let Some(AppModal::ThemePicker(m)) = app.modal.as_ref() else {
            panic!("theme picker should be open");
        };
        assert_eq!(m.selected, 0, "active theme is alpha-dark at index 0");
        assert_eq!(m.original_theme_name, "alpha-dark");
        assert_eq!(m.filtered_indices.len(), 3);
    }

    #[test]
    fn moving_previews_without_persisting() {
        let mut app = app_with_themes();
        app.open_theme_picker();
        assert!(app.move_theme_picker_selection(1));
        assert_eq!(
            app.active_theme_name, "beta-light",
            "preview applies the theme under the cursor"
        );
        assert_eq!(
            app.theme.primary,
            ratatui::style::Color::Rgb(250, 251, 252),
            "live preview swapped the active theme colors"
        );
        // Modal stays open while previewing.
        assert!(matches!(app.modal, Some(AppModal::ThemePicker(_))));
    }

    #[test]
    fn esc_restores_the_original_theme() {
        let mut app = app_with_themes();
        app.open_theme_picker();
        app.move_theme_picker_selection(1);
        assert_eq!(app.active_theme_name, "beta-light");
        assert!(app.cancel_theme_picker());
        assert_eq!(
            app.active_theme_name, "alpha-dark",
            "Esc restores the original"
        );
        assert!(app.modal.is_none(), "Esc closes the modal");
    }

    #[test]
    fn filter_narrows_and_clamps_selection() {
        let mut app = app_with_themes();
        app.open_theme_picker();
        for c in "gamma".chars() {
            assert!(app.update_theme_picker_filter(Some(c), false));
        }
        let Some(AppModal::ThemePicker(m)) = app.modal.as_ref() else {
            panic!("picker still open");
        };
        assert_eq!(m.filtered_indices, vec![2], "only gamma-dark matches");
        assert_eq!(
            app.active_theme_name, "gamma-dark",
            "preview follows the filter"
        );
        // Backspacing the whole filter restores the full list.
        for _ in 0..5 {
            assert!(app.update_theme_picker_filter(None, true));
        }
        let Some(AppModal::ThemePicker(m)) = app.modal.as_ref() else {
            panic!("picker still open");
        };
        assert_eq!(m.filtered_indices.len(), 3);
    }
}
