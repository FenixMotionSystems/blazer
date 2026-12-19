use ratatui::style::Color;

/// Linear interpolation between two RGB colors; `t` is clamped to [0, 1].
/// Non-RGB pairs fall back to the nearest endpoint. Pure — unit-tested.
pub fn lerp_rgb(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    match (a, b) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
            let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
            Color::Rgb(lerp(r1, r2), lerp(g1, g2), lerp(b1, b2))
        }
        _ => {
            if t < 0.5 {
                a
            } else {
                b
            }
        }
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Theme {
    // Base colors
    pub bg: Color,
    pub bg_alt: Color,
    pub bg_darker: Color,
    pub fg: Color,
    pub fg_dim: Color,

    // Accents
    pub primary: Color,
    pub secondary: Color,
    pub accent: Color,

    // Semantic
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub info: Color,

    // Message bubbles
    pub user_bubble_bg: Color,
    pub user_bubble_border: Color,
    pub assistant_bubble_bg: Color,
    pub assistant_bubble_border: Color,
    pub tool_bubble_bg: Color,
    pub tool_bubble_border: Color,

    // Thinking
    pub thinking_bg: Color,
    pub thinking_border: Color,
    pub thinking_text: Color,

    // Diff colors
    pub diff_added: Color,
    pub diff_removed: Color,
    pub diff_modified: Color,

    // UI chrome
    /// Background for text selection (mouse drag + input selection).
    pub selection: Color,
    /// Block cursor background in the input area.
    pub cursor: Color,
    /// Background of the selected row in pickers and lists. Falls back to
    /// `primary` when the theme file does not declare it.
    pub list_selected_bg: Color,
    /// Foreground of the selected row's text — the row's titles, dimmed
    /// spans and badges included. Falls back to `bg` when the theme file
    /// does not declare it.
    pub list_selected_fg: Color,
    /// Foreground of a list row's title. Falls back to `primary` when the
    /// theme file does not declare it.
    pub list_title: Color,
    /// Paint the input box's bottom-border row (corners included) with a
    /// secondary→primary gradient, so the box can cross the header's
    /// primary→secondary rule. The top edge keeps primary→secondary.
    pub input_bottom_gradient: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self::catppuccin_mocha()
    }
}

impl Theme {
    pub fn catppuccin_mocha() -> Self {
        Self {
            // Base (Catppuccin Mocha)
            bg: Color::Rgb(30, 30, 46),        // #1e1e2e
            bg_alt: Color::Rgb(49, 50, 68),    // #313244
            bg_darker: Color::Rgb(17, 17, 27), // #11111b
            fg: Color::Rgb(205, 214, 244),     // #cdd6f4
            fg_dim: Color::Rgb(127, 132, 156), // #7f849c

            // Accents with BLUE predominant
            primary: Color::Rgb(137, 180, 250),   // #89b4fa (blue)
            secondary: Color::Rgb(180, 190, 254), // #b4befe (lavender)
            accent: Color::Rgb(116, 199, 236),    // #74c7ec (sky)

            // Semantic
            success: Color::Rgb(166, 227, 161), // #a6e3a1 (green)
            warning: Color::Rgb(249, 226, 175), // #f9e2af (yellow)
            error: Color::Rgb(243, 139, 168),   // #f38ba8 (red)
            info: Color::Rgb(148, 226, 213),    // #94e2d5 (teal)

            // Message bubbles (WhatsApp style)
            user_bubble_bg: Color::Rgb(137, 180, 250), // Blue for user
            user_bubble_border: Color::Rgb(116, 199, 236),
            assistant_bubble_bg: Color::Rgb(49, 50, 68), // Gray for assistant
            assistant_bubble_border: Color::Rgb(88, 91, 112),
            tool_bubble_bg: Color::Rgb(17, 17, 27), // Darker for tools
            tool_bubble_border: Color::Rgb(137, 180, 250), // Blue border

            // Thinking blocks
            thinking_bg: Color::Rgb(30, 30, 46),
            thinking_border: Color::Rgb(88, 91, 112),
            thinking_text: Color::Rgb(127, 132, 156),

            // Diff colors
            diff_added: Color::Rgb(166, 227, 161),    // Green
            diff_removed: Color::Rgb(243, 139, 168),  // Red
            diff_modified: Color::Rgb(249, 226, 175), // Yellow

            // UI chrome
            selection: Color::Rgb(137, 180, 250), // Blue (same as primary)
            cursor: Color::Rgb(245, 224, 220),    // Rosewater
            list_selected_bg: Color::Rgb(137, 180, 250), // Same as primary
            list_selected_fg: Color::Rgb(30, 30, 46),     // Same as bg
            list_title: Color::Rgb(137, 180, 250),       // Same as primary
            input_bottom_gradient: false,
        }
    }

    /// Parse a theme from TOML text. Starts from the hardcoded default and
    /// overrides only the fields the file declares, so partial theme files are
    /// valid. Unknown sections/keys (e.g. `[syntax]`, `user_text`) are ignored.
    /// Returns an error on malformed TOML or invalid color strings — callers
    /// fall back to `Theme::default()`.
    pub fn load_from_str(content: &str) -> anyhow::Result<Self> {
        let file: ThemeFile = toml::from_str(content)?;
        let mut theme = Self::default();
        if let Some(base) = file.base {
            apply(&mut theme.bg, base.bg)?;
            apply(&mut theme.bg_alt, base.bg_alt)?;
            apply(&mut theme.bg_darker, base.bg_darker)?;
            apply(&mut theme.fg, base.fg)?;
            apply(&mut theme.fg_dim, base.fg_dim)?;
        }
        if let Some(accents) = file.accents {
            apply(&mut theme.primary, accents.primary)?;
            apply(&mut theme.secondary, accents.secondary)?;
            apply(&mut theme.accent, accents.accent)?;
        }
        if let Some(semantic) = file.semantic {
            apply(&mut theme.success, semantic.success)?;
            apply(&mut theme.warning, semantic.warning)?;
            apply(&mut theme.error, semantic.error)?;
            apply(&mut theme.info, semantic.info)?;
        }
        if let Some(messages) = file.messages {
            apply(&mut theme.user_bubble_bg, messages.user_bubble_bg)?;
            apply(&mut theme.user_bubble_border, messages.user_bubble_border)?;
            apply(&mut theme.assistant_bubble_bg, messages.assistant_bubble_bg)?;
            apply(
                &mut theme.assistant_bubble_border,
                messages.assistant_bubble_border,
            )?;
            apply(&mut theme.tool_bubble_bg, messages.tool_bubble_bg)?;
            apply(&mut theme.tool_bubble_border, messages.tool_bubble_border)?;
            apply(&mut theme.thinking_bg, messages.thinking_bg)?;
            apply(&mut theme.thinking_border, messages.thinking_border)?;
            apply(&mut theme.thinking_text, messages.thinking_text)?;
        }
        if let Some(diff) = file.diff {
            apply(&mut theme.diff_added, diff.added)?;
            apply(&mut theme.diff_removed, diff.removed)?;
            apply(&mut theme.diff_modified, diff.modified)?;
        }
        let mut list_selected_bg_declared = false;
        let mut list_selected_fg_declared = false;
        let mut list_title_declared = false;
        if let Some(ui) = file.ui {
            apply(&mut theme.selection, ui.selection)?;
            apply(&mut theme.cursor, ui.cursor)?;
            list_selected_bg_declared = ui.list_selected_bg.is_some();
            apply(&mut theme.list_selected_bg, ui.list_selected_bg)?;
            list_selected_fg_declared = ui.list_selected_fg.is_some();
            apply(&mut theme.list_selected_fg, ui.list_selected_fg)?;
            list_title_declared = ui.list_title.is_some();
            apply(&mut theme.list_title, ui.list_title)?;
            if let Some(on) = ui.input_bottom_gradient {
                theme.input_bottom_gradient = on;
            }
        }
        // The list keys default to the theme's OWN primary: a file that
        // repaints primary but never mentions them keeps its highlight and
        // its row titles in step (lote 252). The selected row's foreground
        // defaults to the theme's own bg, which is what every row used
        // before the key existed (lote 253).
        if !list_selected_bg_declared {
            theme.list_selected_bg = theme.primary;
        }
        if !list_selected_fg_declared {
            theme.list_selected_fg = theme.bg;
        }
        if !list_title_declared {
            theme.list_title = theme.primary;
        }
        Ok(theme)
    }

    pub fn load_from_toml(path: &std::path::Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        Self::load_from_str(&content)
    }

    /// Load every `*.toml` in `dir` as a named theme (name = file stem),
    /// sorted by name. Files that fail to parse are skipped with a warning so
    /// one broken theme never blocks the rest.
    pub fn load_dir(dir: &std::path::Path) -> Vec<(String, Theme)> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut themes: Vec<(String, Theme)> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "toml"))
            .filter_map(|p| {
                let name = p.file_stem()?.to_string_lossy().into_owned();
                match Self::load_from_toml(&p) {
                    Ok(theme) => Some((name, theme)),
                    Err(e) => {
                        tracing::warn!(path = %p.display(), error = %e, "skipping broken theme file");
                        None
                    }
                }
            })
            .collect();
        themes.sort_by(|a, b| a.0.cmp(&b.0));
        themes
    }

    /// The full theme catalog: the EMBEDDED shipped themes plus whatever a
    /// real `themes/` dir provides (disk entries win on name conflicts, so
    /// users can override a shipped theme or add their own). Sorted by name.
    /// Never empty: the embedded set always parses (covered by tests).
    pub fn catalog(dir: Option<&std::path::Path>) -> Vec<(String, Theme)> {
        let mut themes: Vec<(String, Theme)> = EMBEDDED_THEMES
            .iter()
            .filter_map(|(name, src)| match Self::load_from_str(src) {
                Ok(theme) => Some(((*name).to_string(), theme)),
                Err(e) => {
                    tracing::warn!(theme = %name, error = %e, "embedded theme failed to parse");
                    None
                }
            })
            .collect();
        if let Some(dir) = dir {
            for (name, theme) in Self::load_dir(dir) {
                match themes.iter_mut().find(|(n, _)| *n == name) {
                    Some(slot) => *slot = (name, theme),
                    None => themes.push((name, theme)),
                }
            }
        }
        themes.sort_by(|a, b| a.0.cmp(&b.0));
        themes
    }
}

/// Themes shipped INSIDE the binary: the TUI is often launched from a
/// directory with no `themes/` folder anywhere above it (the loader walks
/// up from cwd), which left `available_themes` empty and `/theme` broken
/// ("Tema desconocido: -"). Embedding the shipped set guarantees the picker
/// always works; `Theme::catalog` lets a real `themes/` dir override or
/// extend these by name.
pub(crate) const EMBEDDED_THEMES: &[(&str, &str)] = &[
    ("default", include_str!("../../../../themes/default.toml")),
    ("fenix", include_str!("../../../../themes/fenix.toml")),
    ("latte", include_str!("../../../../themes/latte.toml")),
    (
        "tokyo-night",
        include_str!("../../../../themes/tokyo-night.toml"),
    ),
    (
        "gruvbox-dark",
        include_str!("../../../../themes/gruvbox-dark.toml"),
    ),
    ("dracula", include_str!("../../../../themes/dracula.toml")),
    ("nord", include_str!("../../../../themes/nord.toml")),
    (
        "catppuccin-frappe",
        include_str!("../../../../themes/catppuccin-frappe.toml"),
    ),
    (
        "catppuccin-macchiato",
        include_str!("../../../../themes/catppuccin-macchiato.toml"),
    ),
    (
        "rose-pine",
        include_str!("../../../../themes/rose-pine.toml"),
    ),
    (
        "rose-pine-dawn",
        include_str!("../../../../themes/rose-pine-dawn.toml"),
    ),
    ("kanagawa", include_str!("../../../../themes/kanagawa.toml")),
];

/// Parse `#rrggbb` into an RGB color.
fn parse_hex_color(s: &str) -> Option<Color> {
    let hex = s.trim().strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}

/// Override `field` when the theme file provides a value; an unparsable color
/// fails the whole file so typos are surfaced instead of silently ignored.
fn apply(field: &mut Color, value: Option<String>) -> anyhow::Result<()> {
    if let Some(v) = value {
        *field = parse_hex_color(&v)
            .ok_or_else(|| anyhow::anyhow!("invalid color {:?} (expected #rrggbb)", v))?;
    }
    Ok(())
}

// Sections mirror themes/default.toml; every key is optional and unknown keys
// are ignored, so theme files may declare colors the app does not consume yet.
#[derive(serde::Deserialize)]
struct ThemeFile {
    base: Option<BaseSection>,
    accents: Option<AccentsSection>,
    semantic: Option<SemanticSection>,
    messages: Option<MessagesSection>,
    diff: Option<DiffSection>,
    ui: Option<UiSection>,
}

#[derive(serde::Deserialize)]
struct BaseSection {
    bg: Option<String>,
    bg_alt: Option<String>,
    bg_darker: Option<String>,
    fg: Option<String>,
    fg_dim: Option<String>,
}

#[derive(serde::Deserialize)]
struct AccentsSection {
    primary: Option<String>,
    secondary: Option<String>,
    accent: Option<String>,
}

#[derive(serde::Deserialize)]
struct SemanticSection {
    success: Option<String>,
    warning: Option<String>,
    error: Option<String>,
    info: Option<String>,
}

#[derive(serde::Deserialize)]
struct MessagesSection {
    user_bubble_bg: Option<String>,
    user_bubble_border: Option<String>,
    assistant_bubble_bg: Option<String>,
    assistant_bubble_border: Option<String>,
    tool_bubble_bg: Option<String>,
    tool_bubble_border: Option<String>,
    thinking_bg: Option<String>,
    thinking_border: Option<String>,
    thinking_text: Option<String>,
}

#[derive(serde::Deserialize)]
struct DiffSection {
    added: Option<String>,
    removed: Option<String>,
    modified: Option<String>,
}

#[derive(serde::Deserialize)]
struct UiSection {
    selection: Option<String>,
    cursor: Option<String>,
    list_selected_bg: Option<String>,
    list_selected_fg: Option<String>,
    list_title: Option<String>,
    input_bottom_gradient: Option<bool>,
}

#[cfg(test)]
mod theme_toml_tests {
    use super::Theme;
    use ratatui::style::Color;

    /// Repo `themes/` dir, relative to the crate manifest.
    fn themes_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes")
    }

    /// WCAG relative luminance of an RGB color (sRGB channels, 0..=255).
    fn relative_luminance(c: Color) -> f64 {
        let channel = |v: u8| {
            let s = v as f64 / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        match c {
            Color::Rgb(r, g, b) => {
                0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
            }
            _ => panic!("contrast is only defined for RGB colors"),
        }
    }

    /// WCAG contrast ratio between two colors, always >= 1 (lighter over darker).
    fn contrast_ratio(a: Color, b: Color) -> f64 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn default_theme_file_parses_and_matches_hardcoded_default() {
        let theme = Theme::load_from_toml(&themes_dir().join("default.toml"))
            .expect("default.toml must parse");
        assert_eq!(theme.bg, Color::Rgb(30, 30, 46));
        assert_eq!(theme.fg, Color::Rgb(205, 214, 244));
        assert_eq!(theme.primary, Color::Rgb(137, 180, 250));
        assert_eq!(theme.success, Color::Rgb(166, 227, 161));
        assert_eq!(theme.diff_removed, Color::Rgb(243, 139, 168));
        assert_eq!(theme.selection, Color::Rgb(137, 180, 250));
        assert_eq!(theme.cursor, Color::Rgb(245, 224, 220));
        // The shipped default must reproduce the hardcoded fallback exactly.
        assert_eq!(format!("{theme:?}"), format!("{:?}", Theme::default()));
    }

    #[test]
    fn every_embedded_theme_parses_and_catalog_is_never_empty() {
        // The embedded set is the guarantee that `/theme` works from any cwd.
        let catalog = Theme::catalog(None);
        assert_eq!(
            catalog.len(),
            super::EMBEDDED_THEMES.len(),
            "every embedded theme must parse"
        );
        assert!(catalog.iter().any(|(n, _)| n == "default"));
        assert!(
            catalog.windows(2).all(|w| w[0].0 < w[1].0),
            "sorted by name"
        );
    }

    #[test]
    fn fenix_theme_matches_the_web_fenix_palette() {
        // Lote 251: the TUI «fenix» mirrors web/src/app.css — the dark :root
        // base plus the :root.fenix accents — so recorded terminal and web
        // demos look the same.
        let catalog = Theme::catalog(None);
        let (_, fenix) = catalog
            .iter()
            .find(|(n, _)| n == "fenix")
            .expect("fenix must be in the embedded catalog");

        assert_eq!(fenix.bg, Color::Rgb(0x0c, 0x0c, 0x0f), "web --bg");
        assert_eq!(fenix.primary, Color::Rgb(0xfb, 0x71, 0x85), "web --accent");
        assert_eq!(
            fenix.selection,
            Color::Rgb(0x60, 0xa5, 0xfa),
            "web --accent-2 (selection)"
        );

        let fg_on_bg = contrast_ratio(fenix.fg, fenix.bg);
        assert!(
            fg_on_bg >= 7.0,
            "fg on bg must reach 7:1, got {fg_on_bg:.2}:1"
        );

        // `user_text` is declared in the TOML but not consumed by `Theme`
        // yet, so the bubble contrast is measured on the file itself.
        let src = std::fs::read_to_string(themes_dir().join("fenix.toml"))
            .expect("themes/fenix.toml must exist");
        let file: toml::Value = toml::from_str(&src).expect("fenix.toml must parse");
        let message_color = |key: &str| {
            let s = file
                .get("messages")
                .and_then(|m| m.get(key))
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| panic!("messages.{key} must be a string in fenix.toml"));
            super::parse_hex_color(s)
                .unwrap_or_else(|| panic!("messages.{key} must be #rrggbb, got {s:?}"))
        };
        let user_text = message_color("user_text");
        let user_bubble_bg = message_color("user_bubble_bg");
        assert_eq!(
            fenix.user_bubble_bg, user_bubble_bg,
            "the embedded parse agrees with the file on disk"
        );
        let on_bubble = contrast_ratio(user_text, user_bubble_bg);
        assert!(
            on_bubble >= 4.5,
            "user_text on user_bubble_bg must reach 4.5:1, got {on_bubble:.2}:1"
        );
    }

    #[test]
    fn catalog_dir_entries_override_embedded_by_name() {
        // A user theme with the same name as a shipped one must WIN.
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-theme-test");
        let toml_src = "[base]\nbg = \"#010203\"\n";
        std::fs::write(dir.join("default.toml"), toml_src).unwrap();
        std::fs::write(dir.join("mi-tema.toml"), toml_src).unwrap();

        let catalog = Theme::catalog(Some(&dir));
        let default_entry = catalog.iter().find(|(n, _)| n == "default").unwrap();
        assert_eq!(
            default_entry.1.bg,
            Color::Rgb(1, 2, 3),
            "on-disk default overrides the embedded default"
        );
        assert!(
            catalog.iter().any(|(n, _)| n == "mi-tema"),
            "on-disk-only themes are added"
        );
        assert!(
            catalog.iter().any(|(n, _)| n == "latte"),
            "embedded themes survive alongside disk themes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_shipped_theme_parses() {
        let themes = Theme::load_dir(&themes_dir());
        let names: Vec<&str> = themes.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"default"), "missing default: {names:?}");
        assert!(names.contains(&"latte"), "missing latte: {names:?}");
        assert!(
            names.contains(&"tokyo-night"),
            "missing tokyo-night: {names:?}"
        );
        // P6 — the batch 4 lineup plus fenix (lote 251): 11 total
        // (default + 10 alternates).
        for required in [
            "gruvbox-dark",
            "dracula",
            "nord",
            "catppuccin-frappe",
            "catppuccin-macchiato",
            "rose-pine",
            "rose-pine-dawn",
            "kanagawa",
            "fenix",
        ] {
            assert!(
                names.contains(&required),
                "missing required theme: {required}; have {names:?}"
            );
        }
        assert!(
            names.len() >= 11,
            "expected at least 11 shipped themes, got {}: {names:?}",
            names.len()
        );
        // Latte is the light theme: its bg must be brighter than its fg.
        let (_, latte) = themes.iter().find(|(n, _)| n == "latte").unwrap();
        match (latte.bg, latte.fg) {
            (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
                assert!((r1 as u16 + g1 as u16 + b1 as u16) > (r2 as u16 + g2 as u16 + b2 as u16));
            }
            _ => panic!("latte colors must be RGB"),
        }
        // The other light theme is rose-pine-dawn: same rule.
        let (_, dawn) = themes.iter().find(|(n, _)| n == "rose-pine-dawn").unwrap();
        match (dawn.bg, dawn.fg) {
            (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
                assert!((r1 as u16 + g1 as u16 + b1 as u16) > (r2 as u16 + g2 as u16 + b2 as u16));
            }
            _ => panic!("rose-pine-dawn colors must be RGB"),
        }
    }

    #[test]
    fn partial_toml_overrides_only_declared_fields() {
        let theme = Theme::load_from_str("[base]\nbg = \"#000000\"\n").expect("partial parses");
        assert_eq!(theme.bg, Color::Rgb(0, 0, 0));
        assert_eq!(theme.fg, Theme::default().fg);
        assert_eq!(theme.primary, Theme::default().primary);
    }

    #[test]
    fn list_keys_fall_back_to_the_themes_own_primary() {
        // A file that repaints primary but never mentions the list keys keeps
        // its highlight and its row titles in step with ITS OWN primary, not
        // with the hardcoded default's (lote 252).
        let theme = Theme::load_from_str("[accents]\nprimary = \"#112233\"\n").expect("parses");
        assert_eq!(theme.primary, Color::Rgb(0x11, 0x22, 0x33));
        assert_eq!(theme.list_selected_bg, Color::Rgb(0x11, 0x22, 0x33));
        assert_eq!(theme.list_title, Color::Rgb(0x11, 0x22, 0x33));
    }

    #[test]
    fn list_selected_fg_falls_back_to_bg_and_the_bottom_gradient_flag_to_false() {
        // Lote 254: a file that never mentions the new keys keeps today's
        // behavior — the theme's own bg as the text color on the highlight
        // and no gradient on the input box's bottom border.
        let theme = Theme::load_from_str("[base]\nbg = \"#112233\"\n").expect("parses");
        assert_eq!(theme.list_selected_fg, Color::Rgb(0x11, 0x22, 0x33));
        assert!(!theme.input_bottom_gradient);
        // A repainted primary does not move list_selected_fg: it tracks bg,
        // not primary.
        let repainted =
            Theme::load_from_str("[accents]\nprimary = \"#112233\"\n").expect("parses");
        assert_eq!(repainted.list_selected_fg, repainted.bg);
        let default = Theme::default();
        assert_eq!(default.list_selected_fg, default.bg);
        assert!(!default.input_bottom_gradient);
    }

    #[test]
    fn list_keys_parse_when_declared() {
        let theme = Theme::load_from_str(
            "[ui]\nlist_selected_bg = \"#010203\"\nlist_selected_fg = \"#070809\"\nlist_title = \"#040506\"\ninput_bottom_gradient = true\n",
        )
        .expect("parses");
        assert_eq!(theme.list_selected_bg, Color::Rgb(1, 2, 3));
        assert_eq!(theme.list_selected_fg, Color::Rgb(7, 8, 9));
        assert_eq!(theme.list_title, Color::Rgb(4, 5, 6));
        assert!(theme.input_bottom_gradient);
        // Each key stands on its own: declaring one does not move the other.
        assert_eq!(theme.primary, Theme::default().primary);
        let only_bg =
            Theme::load_from_str("[ui]\nlist_selected_bg = \"#010203\"\n").expect("parses");
        assert_eq!(only_bg.list_selected_bg, Color::Rgb(1, 2, 3));
        assert_eq!(only_bg.list_selected_fg, only_bg.bg);
        assert_eq!(only_bg.list_title, only_bg.primary);
        assert!(!only_bg.input_bottom_gradient);
    }

    #[test]
    fn fenix_selection_is_intermediate_and_the_bottom_gradient_is_on() {
        // Lote 254: the selected row sits between the soft 22% highlight of
        // lote 253 and the full primary — 40% of #60a5fa over #0c0c0f — with
        // the normal text color on top, and the input box's BOTTOM border
        // carries the secondary→primary gradient (blue → red in fenix) so
        // the box crosses the header's red → blue rule; the top edge keeps
        // primary→secondary. The other shipped themes do not move: their
        // keys are absent and fall back as before.
        let catalog = Theme::catalog(None);
        let (_, fenix) = catalog
            .iter()
            .find(|(n, _)| n == "fenix")
            .expect("fenix must be in the embedded catalog");
        assert_eq!(fenix.list_selected_bg, Color::Rgb(0x2e, 0x49, 0x6d));
        assert_eq!(fenix.list_selected_fg, Color::Rgb(0xe4, 0xe4, 0xed));
        assert_eq!(fenix.list_title, Color::Rgb(0xe4, 0xe4, 0xed));
        assert!(fenix.input_bottom_gradient);
        let on_highlight = contrast_ratio(fenix.list_selected_fg, fenix.list_selected_bg);
        assert!(
            on_highlight >= 4.5,
            "list_selected_fg on list_selected_bg must reach 4.5:1, got {on_highlight:.2}:1"
        );
        let (_, default) = catalog
            .iter()
            .find(|(n, _)| n == "default")
            .expect("default must be in the embedded catalog");
        assert_eq!(default.list_selected_bg, default.primary);
        assert_eq!(default.list_selected_fg, default.bg);
        assert_eq!(default.list_title, default.primary);
        assert!(!default.input_bottom_gradient);
    }

    #[test]
    fn unknown_sections_and_keys_are_ignored() {
        let toml = "[syntax]\nkeyword = \"#cba6f7\"\n[messages]\nuser_text = \"#11111b\"\n";
        Theme::load_from_str(toml).expect("extra keys must not fail parsing");
    }

    #[test]
    fn malformed_toml_errors_so_caller_can_fallback() {
        assert!(Theme::load_from_str("this is [not toml").is_err());
    }

    #[test]
    fn invalid_color_errors_so_caller_can_fallback() {
        assert!(Theme::load_from_str("[base]\nbg = \"blue\"\n").is_err());
        assert!(Theme::load_from_str("[base]\nbg = \"#12345\"\n").is_err());
    }

    #[test]
    fn missing_file_errors() {
        assert!(Theme::load_from_toml(std::path::Path::new("/nonexistent/theme.toml")).is_err());
    }
}

#[cfg(test)]
mod lerp_rgb_tests {
    use super::lerp_rgb;
    use ratatui::style::Color;

    #[test]
    fn endpoints_are_exact() {
        let a = Color::Rgb(137, 180, 250);
        let b = Color::Rgb(180, 190, 254);
        assert_eq!(lerp_rgb(a, b, 0.0), a);
        assert_eq!(lerp_rgb(a, b, 1.0), b);
    }

    #[test]
    fn midpoint_interpolates_each_channel() {
        assert_eq!(
            lerp_rgb(Color::Rgb(0, 0, 0), Color::Rgb(100, 200, 255), 0.5),
            Color::Rgb(50, 100, 128)
        );
    }

    #[test]
    fn t_is_clamped_outside_unit_range() {
        let a = Color::Rgb(1, 2, 3);
        let b = Color::Rgb(4, 5, 6);
        assert_eq!(lerp_rgb(a, b, -1.0), a);
        assert_eq!(lerp_rgb(a, b, 2.0), b);
    }
}
