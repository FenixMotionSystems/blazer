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
    /// Say the settings `set_config` wrote, and nothing else.
    ///
    /// The desk runs in the agent's task and cannot touch the chat, so it
    /// leaves the change in the queue this drains (lote 135c). The theme and
    /// the language are the two keys the watch below announces *and* applies,
    /// so they are skipped here: one change, one line, and the line has the
    /// name of the theme that landed.
    ///
    /// Returns whether anything was said, which is a repaint.
    pub(crate) fn tick_config_applied(&mut self) -> bool {
        let applied = {
            let Ok(mut queue) = self.pending_config_applied.lock() else {
                return false;
            };
            std::mem::take(&mut *queue)
        };
        if applied.is_empty() {
            return false;
        }
        let mut said = false;
        for change in applied {
            if matches!(change.key.as_str(), "ui.theme" | "ui.lang") {
                continue;
            }
            let line = self.config_applied_line(&change);
            self.push_system_message(line);
            said = true;
        }
        said
    }

    /// «{key} = {value} · guardado en {file} · y cuándo se nota», in the
    /// language the interface is in.
    fn config_applied_line(&self, change: &blazer_common::config_change::Applied) -> String {
        let head = match &change.value {
            Some(value) => {
                let value = match value {
                    serde_json::Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                crate::tr!(
                    self,
                    "config-applied",
                    key = change.key,
                    value = value,
                    file = change.file
                )
                .to_string()
            }
            None => crate::tr!(
                self,
                "config-applied-removed",
                key = change.key,
                file = change.file
            )
            .to_string(),
        };
        let when = match applies_of(&change.key) {
            Some(blazer_common::config_keys::Applies::Now) => {
                crate::tr!(self, "config-applied-now", key = change.key).to_string()
            }
            Some(blazer_common::config_keys::Applies::NextSession) => {
                crate::tr!(self, "config-applied-next-session", key = change.key).to_string()
            }
            Some(blazer_common::config_keys::Applies::Restart) => {
                crate::tr!(self, "config-applied-restart", key = change.key).to_string()
            }
            // NextTurn, and the unknown key that cannot happen: a change the
            // registry does not know is not written at all, and «next turn» is
            // the answer that is never a lie.
            _ => crate::tr!(self, "config-applied-next-turn", key = change.key).to_string(),
        };
        format!("{head} · {when}")
    }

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

/// When a key is felt, from the registry. `None` for a key that is not a row.
fn applies_of(key: &str) -> Option<blazer_common::config_keys::Applies> {
    blazer_common::config_keys::lookup(key).map(|(row, _)| row.applies)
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

    /// Lote 135c: a setting the agent wrote is said in the chat, once, with the
    /// file and the moment it is felt. The desk cannot talk to the chat — it
    /// runs in the agent's task — so it leaves the change in the queue.
    #[test]
    fn a_setting_the_agent_wrote_is_said_in_the_chat() {
        let (_dir, _path) = client_toml("[ui]\nlang = \"es\"\n");
        let mut app = App::default();
        let before = app.active_session().map_or(0, |s| s.messages.len());

        app.pending_config_applied
            .lock()
            .unwrap()
            .push(blazer_common::config_change::Applied {
                key: "ui.skills_enabled".into(),
                value: Some(serde_json::json!(false)),
                file: "/home/ana/.blazer/client.toml".into(),
            });

        assert!(app.tick_config_applied(), "the change has to be said");
        let session = app.active_session().expect("a session");
        assert_eq!(session.messages.len(), before + 1);
        let said = session.messages.last().expect("the line").content.clone();
        assert!(said.contains("ui.skills_enabled"), "{said}");
        assert!(said.contains("false"), "{said}");
        assert!(said.contains("/home/ana/.blazer/client.toml"), "{said}");
        assert!(
            said.contains("próximo turno"),
            "`ui.skills_enabled` is felt at the next turn: {said}"
        );
        assert!(
            app.pending_config_applied.lock().unwrap().is_empty(),
            "the queue is drained, or the line repeats every second"
        );
        assert!(
            !app.tick_config_applied(),
            "nothing new to say is not a repaint"
        );
    }

    /// The theme and the language are the watch's own news, with the name the
    /// catalogue accepted: the same change is not said twice.
    #[test]
    fn a_theme_the_agent_wrote_is_the_watchs_news_only() {
        let (dir, _path) = client_toml("[ui]\ntheme = \"default\"\nlang = \"es\"\n");
        let mut app = App::default();
        let before = app.active_session().map_or(0, |s| s.messages.len());

        save(
            &dir,
            "client.toml",
            "[ui]\ntheme = \"latte\"\nlang = \"es\"\n",
        );
        app.pending_config_applied
            .lock()
            .unwrap()
            .push(blazer_common::config_change::Applied {
                key: "ui.theme".into(),
                value: Some(serde_json::json!("latte")),
                file: dir.path().join("client.toml").display().to_string(),
            });

        assert!(
            !app.tick_config_applied(),
            "the watch says it, and says it better: with the theme that landed"
        );
        assert!(app.tick_settings_watch());
        assert_eq!(app.active_theme_name, "latte");
        assert_eq!(
            app.active_session().map_or(0, |s| s.messages.len()),
            before + 1,
            "one change, one line"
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
