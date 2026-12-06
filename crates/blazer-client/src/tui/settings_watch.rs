//! The settings a person edits by hand, and the watch that makes them land
//! without a restart.
//!
//! `client.toml` is the TUI's own file: `/theme` and `/model` write it, and so
//! does anybody with an editor. Until this module existed the file was read
//! once, at start-up, so an edit to `[ui] theme` or `[ui] lang` did nothing
//! until the next run. The design that says what to do about it
//! (`intern/diseno/2026-12-07-agente-configura-blazer.md`, §3.1) asks for the
//! cheapest thing that works: a `stat` once a second, never a file-watching
//! dependency, and a re-read only when the stamp moved.
//!
//! Three rules hold it together:
//!
//! * **One reader.** [`read_ui_settings`] is the only place that parses `[ui]`
//!   out of the file: start-up (`startup_themes`, `resolve_lang`) and the
//!   watch both go through it, so what an edit becomes at run time cannot
//!   drift from what it becomes at start-up.
//! * **The file in force, and only that one.** The path comes from
//!   `find_client_config_path()`, never from mounting `~` by hand: the tests
//!   redirect it with `config_paths::test_override`, and a watch that spelled
//!   the path itself would read the person's real config from a test.
//! * **Nothing to fight over.** The watch acts only when the *file* moved and
//!   the screen is not already there, so the TUI's own saving (`/theme`) is
//!   not announced back to the person, and `/lang en` — which deliberately
//!   does not save — is not undone by an unrelated edit.

use super::*;
use blazer_common::file_stamp::{file_stamp, FileStamp};

/// What `[ui]` of a client file says about the two settings the TUI can
/// change while it runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UiSettings {
    pub(crate) theme: Option<String>,
    pub(crate) lang: Option<String>,
}

/// Read `[ui] theme` and `[ui] lang` out of *one* file.
///
/// A missing table or key is `None`, not an error: a project
/// `blazer-client.toml` may say nothing about the theme, and that is how the
/// built-in default wins — the search for the file picks one, it never merges
/// two. A file that does not parse is `Err`, so the caller keeps whatever it
/// had.
pub(crate) fn read_ui_settings(path: &std::path::Path) -> Result<UiSettings, String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    // `toml::from_str` and not `text.parse::<toml::Value>()`: since `toml` 1.0
    // that `FromStr` parses one *value*, so a document starting with `[ui]`
    // fails with "unexpected content, expected nothing" and every read of this
    // file silently answered nothing.
    let value: toml::Value = toml::from_str(&text).map_err(|error| error.to_string())?;
    let ui = value.get("ui");
    let text_in = |key: &str| {
        ui.and_then(|ui| ui.get(key))
            .and_then(|value| value.as_str())
            .map(str::to_string)
    };
    Ok(UiSettings {
        theme: text_in("theme"),
        lang: text_in("lang"),
    })
}

/// What the file said the last time the TUI looked, and when.
#[derive(Default)]
pub(crate) struct SettingsWatch {
    /// `(len, mtime)` of the file as last read, `None` when there was no file
    /// to read. Two equal stamps mean "nothing was saved".
    stamp: Option<FileStamp>,
    /// The `[ui]` values of that read. Compared against the next one, so an
    /// edit is an edit of *the file* and not a difference from the screen:
    /// `/lang en` says nothing in the file, and an unrelated save must not
    /// undo it.
    last_read: UiSettings,
}

impl SettingsWatch {
    /// The state of the file as start-up just read it: the theme and the
    /// language on screen came from those bytes, so the first tick has nothing
    /// to announce and nothing to apply.
    pub(crate) fn prime() -> Self {
        let Some(path) = super::config_paths::find_client_config_path() else {
            return Self::default();
        };
        Self {
            stamp: file_stamp(&path),
            last_read: read_ui_settings(&path).unwrap_or_default(),
        }
    }
}

impl App {
    /// Look at `client.toml` once: re-apply the theme and the language when the
    /// file moved, and say so. Returns whether the screen has to be repainted.
    ///
    /// The run loop calls this at most once a second (`run_loop`, beside the
    /// attach refresh). Nothing else in the file is re-applied here:
    /// `[connection]` is the running session's (`/model`, `/provider`) and
    /// `[peers]` is a security decision read once on purpose.
    pub(crate) fn tick_settings_watch(&mut self) -> bool {
        let Some(path) = super::config_paths::find_client_config_path() else {
            return false;
        };
        let stamp = file_stamp(&path);
        if stamp == self.settings_watch.stamp {
            return false;
        }
        // Remembered before the read: a file that cannot be parsed is not
        // retried every second (which would log one bad edit hundreds of
        // times), and the next real save moves the stamp again.
        self.settings_watch.stamp = stamp;
        let now = match read_ui_settings(&path) {
            Ok(now) => now,
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "client.toml changed but cannot be read; keeping what is on screen"
                );
                return false;
            }
        };
        let before = std::mem::replace(&mut self.settings_watch.last_read, now.clone());
        let mut repaint = false;

        // The language first: the line that announces the theme is read in the
        // language the interface is left in.
        let mut language = None;
        if now.lang != before.lang {
            if let Some(code) = now.lang.as_deref() {
                let wanted = match code {
                    "en" => Some(i18n::lang_en()),
                    "es" => Some(i18n::lang_es()),
                    _ => None,
                };
                match wanted {
                    Some(lang) if lang != self.lang => {
                        self.lang = lang;
                        language = Some(code.to_string());
                        repaint = true;
                    }
                    Some(_) => {}
                    None => tracing::warn!(
                        lang = code,
                        "client.toml asks for a language the interface does not speak; keeping this one"
                    ),
                }
            }
        }

        let mut theme = None;
        if now.theme != before.theme {
            if let Some(wanted) = now.theme.as_deref() {
                if !wanted.eq_ignore_ascii_case(&self.active_theme_name) {
                    match self.apply_theme(wanted) {
                        Some(name) => {
                            theme = Some(name);
                            repaint = true;
                        }
                        None => tracing::warn!(
                            theme = wanted,
                            "client.toml asks for a theme the catalog does not have; keeping the one on screen"
                        ),
                    }
                }
            }
        }

        let file = path.display().to_string();
        if let Some(code) = language {
            let line =
                crate::tr!(self, "settings-watch-lang", file = file, lang = code).to_string();
            self.push_system_message(line);
        }
        if let Some(name) = theme {
            let line =
                crate::tr!(self, "settings-watch-theme", file = file, theme = name).to_string();
            self.push_system_message(line);
        }
        repaint
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::config_paths::test_override::{
        override_client_config_path, Guard as PathGuard,
    };

    /// The `client.toml` this test alone reads. The override is thread-local,
    /// so no parallel test writes into (or reads from) this file, and nothing
    /// touches the real `~/.blazer` — the same seam the recap tests use.
    fn client_toml(text: &str) -> (tempfile::TempDir, PathGuard) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let path = dir.path().join("client.toml");
        std::fs::write(&path, text).expect("write the test config");
        let guard = override_client_config_path(path);
        (dir, guard)
    }

    /// The person saves in the editor, and the mtime has to move: on a coarse
    /// clock two writes inside one tick would carry the same stamp.
    fn save(dir: &tempfile::TempDir, name: &str, text: &str) {
        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(dir.path().join(name), text).expect("save the config");
    }

    fn theme_named(app: &App, name: &str) -> Theme {
        app.available_themes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, theme)| theme.clone())
            .unwrap_or_else(|| panic!("the catalog lost {name}"))
    }

    /// The reader is the half everything else trusts: start-up and the watch
    /// both take what it answers, so it is tested on its own.
    #[test]
    fn the_reader_answers_what_one_file_says() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let path = dir.path().join("client.toml");
        std::fs::write(&path, "[ui]\ntheme = \"latte\"\nlang = \"en\"\n").expect("write");
        let read = read_ui_settings(&path).expect("a well-formed file reads");
        assert_eq!(read.theme.as_deref(), Some("latte"));
        assert_eq!(read.lang.as_deref(), Some("en"));

        std::fs::write(&path, "[connection]\nmode = \"direct\"\n").expect("write");
        let read = read_ui_settings(&path).expect("a file with no [ui] still reads");
        assert_eq!(read.theme, None, "no key is not an error: it is absence");
        assert_eq!(read.lang, None);

        std::fs::write(&path, "[ui\ntheme = \"latte\"\n").expect("write");
        assert!(
            read_ui_settings(&path).is_err(),
            "a file an editor left half-written does not parse, and says so"
        );
    }

    /// The whole point of the lot: an edit to the file reaches the screen with
    /// no restart, colours included. `latte` is embedded in the binary, so the
    /// catalog always has it.
    #[test]
    fn a_theme_saved_in_the_file_reaches_the_screen() {
        let (dir, _path) = client_toml("[ui]\ntheme = \"default\"\nlang = \"es\"\n");
        let mut app = App::default();
        assert_eq!(app.active_theme_name, "default");

        save(
            &dir,
            "client.toml",
            "[ui]\ntheme = \"latte\"\nlang = \"es\"\n",
        );

        assert!(
            app.tick_settings_watch(),
            "the edit has to ask for a repaint"
        );
        assert_eq!(app.active_theme_name, "latte");
        assert_eq!(
            app.theme.primary,
            theme_named(&app, "latte").primary,
            "the colours moved, not only the name"
        );
    }

    /// The other half of the row: the language.
    #[test]
    fn a_language_saved_in_the_file_changes_the_words() {
        let (dir, _path) = client_toml("[ui]\nlang = \"es\"\n");
        let mut app = App::default();
        assert_eq!(app.lang, i18n::lang_es());

        save(&dir, "client.toml", "[ui]\nlang = \"en\"\n");

        assert!(app.tick_settings_watch());
        assert_eq!(app.lang, i18n::lang_en());
    }

    /// An editor's half-written file must not be able to blank the screen: the
    /// server keeps the providers it had when `providers.json` does not parse,
    /// and the TUI does the same here.
    #[test]
    fn a_file_that_does_not_parse_keeps_what_was_on_screen() {
        let (dir, _path) = client_toml("[ui]\ntheme = \"latte\"\nlang = \"es\"\n");
        let mut app = App::default();
        assert_eq!(app.active_theme_name, "latte");

        save(&dir, "client.toml", "[ui\ntheme = \"nord\"\n");

        assert!(
            !app.tick_settings_watch(),
            "nothing changed on screen, so nothing is repainted"
        );
        assert_eq!(
            app.active_theme_name, "latte",
            "the half-written file leaves the theme alone"
        );
        assert_eq!(app.lang, i18n::lang_es());
    }

    /// Two saves in a row: the second only moves the language, and it must not
    /// undo the first. A stamp compared once per tick is enough for that, as
    /// long as the tick re-reads.
    #[test]
    fn two_saves_in_a_row_both_land() {
        let (dir, _path) = client_toml("[ui]\ntheme = \"default\"\nlang = \"es\"\n");
        let mut app = App::default();

        save(
            &dir,
            "client.toml",
            "[ui]\ntheme = \"latte\"\nlang = \"es\"\n",
        );
        assert!(app.tick_settings_watch());
        assert_eq!(app.active_theme_name, "latte");

        save(
            &dir,
            "client.toml",
            "[ui]\ntheme = \"latte\"\nlang = \"en\"\n",
        );
        assert!(app.tick_settings_watch());
        assert_eq!(app.lang, i18n::lang_en());
        assert_eq!(
            app.active_theme_name, "latte",
            "the second save did not undo the first"
        );
    }

    /// `find_client_config_path` picks **one** file, the nearest, and the reader
    /// reads that one: a project `blazer-client.toml` that says nothing about
    /// the theme leaves the built-in default in place. It does not inherit the
    /// theme of the `client.toml` sitting beside it — the search does not merge.
    #[test]
    fn a_project_file_with_no_theme_keeps_the_default_one() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        // The shape of a real machine: the global file beside a project one.
        std::fs::write(
            dir.path().join("client.toml"),
            "[ui]\ntheme = \"latte\"\nlang = \"es\"\n",
        )
        .expect("write the global file");
        let project = dir.path().join("blazer-client.toml");
        std::fs::write(&project, "[connection]\nmode = \"direct\"\n").expect("write the project");
        let _path = override_client_config_path(project.clone());

        let mut app = App::default();

        assert_eq!(
            app.active_theme_name, "default",
            "the cascade picks one file; it never merges the neighbour's theme in"
        );

        // And the watch reads the same file: an edit that says nothing about
        // the theme still does not reach for the neighbour.
        save(
            &dir,
            "blazer-client.toml",
            "[connection]\nmode = \"server\"\n",
        );
        assert!(!app.tick_settings_watch(), "no theme and no language moved");
        assert_eq!(app.active_theme_name, "default");
    }

    /// The TUI's own saving is not news. `/theme` writes the file and applies
    /// the theme in the same breath; the next tick sees the file it just wrote
    /// and says nothing, or every `/theme` would end in a system line.
    #[test]
    fn what_the_tui_saved_itself_is_not_announced_back() {
        let (dir, _path) = client_toml("[ui]\ntheme = \"default\"\nlang = \"es\"\n");
        let mut app = App::default();
        let before = app.active_session().map_or(0, |s| s.messages.len());

        app.set_active_theme("latte");
        save(
            &dir,
            "client.toml",
            "[ui]\ntheme = \"latte\"\nlang = \"es\"\n",
        );

        assert!(
            !app.tick_settings_watch(),
            "the screen already says latte: there is nothing to repaint"
        );
        assert_eq!(
            app.active_session().map_or(0, |s| s.messages.len()),
            before,
            "and nothing to announce"
        );
    }

    /// A theme name nothing in the catalog answers is a warning in the log, not
    /// a broken screen: the theme that was there stays.
    #[test]
    fn a_theme_that_is_not_in_the_catalog_leaves_the_one_on_screen() {
        let (dir, _path) = client_toml("[ui]\ntheme = \"latte\"\nlang = \"es\"\n");
        let mut app = App::default();

        save(
            &dir,
            "client.toml",
            "[ui]\ntheme = \"no-such-theme\"\nlang = \"es\"\n",
        );

        assert!(!app.tick_settings_watch(), "nothing on screen changed");
        assert_eq!(app.active_theme_name, "latte");
    }
}
