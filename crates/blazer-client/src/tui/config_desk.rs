//! The TUI's desk for `read_config` and `set_config` (lotes 135b and 135c): the
//! file in force, and the profiles the `/agents` modal writes.
//!
//! Writing is four steps and none of them is optional: resolve the file the
//! registry's row names, refuse a value the reader could not read (a theme is
//! the catalogue's word, not the registry's), change **one** key with
//! `config_toml` — which keeps the comments and every key nobody knows — and
//! re-validate the result with the same reader `read_config` uses before
//! renaming it into place. If the reader cannot read it, nothing is written;
//! the answer says why and the model gets it.
//!
//! The registry (`blazer_common::config_keys`) says what a key is; this file
//! says where it lives *here*. Two files, because the TUI owns two:
//!
//! * **`client.toml`**, resolved with `find_client_config_path()` and never by
//!   mounting `~` by hand — the tests redirect it through
//!   `config_paths::test_override`, and a desk that spelled the path itself
//!   would read the person's real file from a test. This is the same seam
//!   `settings_watch` (lote 135a) reads, so what `read_config` reports and what
//!   the interface applies cannot drift.
//! * **`[agents.<name>]` of the server's TOML**, the file the `/agents` modal
//!   already writes from here (`agents_config_io::config_path()`). A profile
//!   is felt at the next restart: the server builds its agents once.
//!
//! Everything else in the registry — `providers.json`, the three stores,
//! `permissions.json`, `mcp.json`, `connectors.json` — belongs to the server
//! and is the server's desk (lote 135d). From here those keys are simply
//! absent, and the answer names the files it did not read instead of showing a
//! null the model would read as «unset».
//!
//! Reading has one side effect worth saying out loud: `find_client_config_path`
//! creates the global file when there is none, because that is what the search
//! does at start-up too. `read_config` therefore cannot be the first thing that
//! makes a config appear — the TUI has already read it to know its theme.

use blazer_common::config_keys::{self, Home};
use blazer_core::tools::config::{ConfigDesk, KeyInForce};

/// The TUI's desk. The paths are resolved on every call, so a
/// `blazer-client.toml` that appears in the project is seen by the next one;
/// the only state is the queue of changes that were written, which the
/// interface reads to say so in the chat.
#[derive(Default, Clone)]
pub(crate) struct ClientDesk {
    /// Changes this desk wrote, waiting for the person's screen to announce
    /// them. Shared with `App` (see `pending_config_applied`), because the
    /// tool runs in the agent's task and the chat belongs to the interface.
    pub(crate) applied:
        std::sync::Arc<std::sync::Mutex<Vec<blazer_common::config_change::Applied>>>,
}

impl ClientDesk {
    /// A desk whose writes are announced by the interface that owns the queue.
    pub(crate) fn announcing(
        queue: std::sync::Arc<std::sync::Mutex<Vec<blazer_common::config_change::Applied>>>,
    ) -> Self {
        Self { applied: queue }
    }

    /// The file this key lives in, and the row that says what it is.
    ///
    /// A key of a file this surface does not own is refused here instead of
    /// being written into something that belongs to the server (the design's
    /// §2.3: the registry says *what*, the desk says *where*).
    fn locate(
        &self,
        key: &str,
    ) -> Result<(std::path::PathBuf, &'static config_keys::ConfigKey), String> {
        let Some((row, _holes)) = config_keys::lookup(key) else {
            return Err(format!(
                "`{key}` is not a key of the registry. Nothing was changed."
            ));
        };
        let path = match row.home {
            Home::ClientToml => {
                super::config_paths::find_client_config_path().ok_or_else(|| {
                    format!(
                        "`{key}`: this machine has no `client.toml` to write. Nothing was changed."
                    )
                })?
            }
            Home::AgentsToml => super::agents_config_io::config_path(),
            other => {
                return Err(format!(
                    "`{key}` lives in {} and this surface does not write that file: it is the \
                     server's. Nothing was changed.",
                    other.file()
                ));
            }
        };
        Ok((path, row))
    }

    /// The change, with both texts: what the file says and what it would say.
    ///
    /// Nothing is written here, which is what makes it the same function the
    /// preview paints and the writer saves — a card that previewed one thing
    /// and saved another is worse than no card.
    fn prepare(&self, change: &blazer_common::config_change::Change) -> Result<Prepared, String> {
        let (path, row) = self.locate(&change.key)?;
        if row.kind == config_keys::Kind::Theme {
            if let Some(serde_json::Value::String(name)) = &change.value {
                if !theme_exists(name) {
                    return Err(format!(
                        "`{name}` is not a theme this installation has. Nothing was changed."
                    ));
                }
            }
        }
        // A missing profiles file is an empty document: `[agents.x]` is written
        // into a file that does not exist yet.
        let before = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                return Err(format!(
                    "`{}` could not be read ({error}). Nothing was changed.",
                    path.display()
                ));
            }
        };
        let after = super::config_toml::set_key(&before, &change.key, change.value.as_ref())?;
        // The reader the application itself uses, on the text that is about to
        // be the file. If this fails, nothing is written.
        reads_back(&after, &change.key, change.value.as_ref())?;
        Ok(Prepared {
            key: change.key.clone(),
            value: change.value.clone(),
            path,
            before,
            after,
        })
    }
}

/// One change as the writer sees it: the file, and the text on both sides.
struct Prepared {
    key: String,
    value: Option<serde_json::Value>,
    path: std::path::PathBuf,
    before: String,
    after: String,
}

impl Prepared {
    fn file(&self) -> String {
        self.path.display().to_string()
    }
}

/// Whether the catalogue in force has this theme.
///
/// The catalogue is the client's (`themes/` plus the ones inside the binary),
/// not the registry's: that is why the refusal can only happen here.
fn theme_exists(name: &str) -> bool {
    let dir = super::config_paths::find_themes_dir();
    super::theme::Theme::catalog(dir.as_deref())
        .iter()
        .any(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
}

/// Read the key back out of the text that is about to be saved.
///
/// The last gate before the rename: the file has to parse with the reader
/// `read_config` uses, and the key has to read as the value we asked to write
/// (or be gone, when the change removes it).
fn reads_back(text: &str, key: &str, value: Option<&serde_json::Value>) -> Result<(), String> {
    let parsed: toml::Value = toml::from_str(text).map_err(|error| {
        format!("`{key}` was not written: the file would not parse ({error}). Nothing was changed.")
    })?;
    let found = key
        .split('.')
        .try_fold(&parsed, |table, segment| table.get(segment));
    match (found, value) {
        (None, None) => Ok(()),
        (Some(found), Some(wanted)) => {
            let read = serde_json::to_value(found).unwrap_or(serde_json::Value::Null);
            if &read == wanted {
                Ok(())
            } else {
                Err(format!(
                    "`{key}` was not written: it would read back as {read}, not {wanted}. \
                     Nothing was changed."
                ))
            }
        }
        (Some(_), None) => Err(format!(
            "`{key}` was not removed: it is still in the file that would be saved. \
             Nothing was changed."
        )),
        (None, Some(_)) => Err(format!(
            "`{key}` was not written: the key is not in the file that would be saved. \
             Nothing was changed."
        )),
    }
}

#[async_trait::async_trait]
impl ConfigDesk for ClientDesk {
    async fn entries(&self) -> anyhow::Result<Vec<KeyInForce>> {
        let mut entries = Vec::new();
        if let Some(path) = super::config_paths::find_client_config_path() {
            let file = path.display().to_string();
            let flat = read_toml(&path)?;
            entries.extend(keys_of(&flat, Home::ClientToml, &file));
        }
        let profiles = super::agents_config_io::config_path();
        // A missing profiles file is not an error: it is a machine that never
        // made a profile, and `read_config` still answers with the client file.
        if profiles.is_file() {
            let file = profiles.display().to_string();
            let flat = read_toml(&profiles)?;
            entries.extend(keys_of(&flat, Home::AgentsToml, &file));
        }
        Ok(entries)
    }

    /// The diff the card paints: the same two texts the writer would save, and
    /// nothing written yet.
    async fn preview(
        &self,
        change: &blazer_common::config_change::Change,
    ) -> Result<blazer_common::config_change::Preview, String> {
        let prepared = self.prepare(change)?;
        Ok(blazer_common::config_change::Preview {
            file: prepared.file(),
            lines: super::config_toml::diff_lines(&prepared.before, &prepared.after),
        })
    }

    /// Write one key, and say so where the interface can read it.
    ///
    /// Temp file and rename (`atomic_write`), so the watch of 135a never sees
    /// half a file; the queue is pushed after the rename, because a change that
    /// did not make it to its place is not news.
    async fn apply(
        &self,
        change: &blazer_common::config_change::Change,
    ) -> Result<blazer_common::config_change::Applied, String> {
        let prepared = self.prepare(change)?;
        blazer_common::atomic_write::write_atomically(&prepared.path, &prepared.after).map_err(
            |error| {
                format!(
                    "`{}` could not be saved ({error}). Nothing was changed.",
                    prepared.path.display()
                )
            },
        )?;
        let file = prepared.file();
        let applied = blazer_common::config_change::Applied {
            key: prepared.key,
            value: prepared.value,
            file,
        };
        if let Ok(mut queue) = self.applied.lock() {
            queue.push(applied.clone());
        }
        Ok(applied)
    }
}

/// One TOML file, as the dotted path of every leaf in it and the leaf itself.
///
/// A table is not a leaf: `[ui]` alone says nothing about `ui.theme`, and the
/// registry's keys are all leaves. Values json cannot carry (a TOML datetime
/// is one) are left out rather than guessed.
fn read_toml(path: &std::path::Path) -> anyhow::Result<Vec<(String, serde_json::Value)>> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
    // `toml::from_str` on the whole document: since `toml` 1.0
    // `text.parse::<toml::Value>()` parses one *value*, and a file starting
    // with `[ui]` fails with «unexpected content, expected nothing». The same
    // trap that kept `[ui] theme` unread for five months (lote 135a).
    let value: toml::Value = toml::from_str(&text)
        .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
    let mut flat = Vec::new();
    flatten("", &value, &mut flat);
    Ok(flat)
}

/// Every leaf of a TOML value, keyed by its dotted path.
fn flatten(prefix: &str, value: &toml::Value, out: &mut Vec<(String, serde_json::Value)>) {
    match value {
        toml::Value::Table(table) => {
            for (key, child) in table {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(&path, child, out);
            }
        }
        leaf => {
            if let Ok(value) = serde_json::to_value(leaf) {
                out.push((prefix.to_string(), value));
            }
        }
    }
}

/// The entries one file holds for the registry rows of one home.
///
/// A row without holes is one entry whatever the file says (`value: None` when
/// it says nothing), because the list is what makes a key writable. A row with
/// holes is one entry per leaf the file actually holds: a model nobody
/// configured has no window to report, and inventing a row per model in the
/// catalogue is how a list stops being about this file.
fn keys_of(
    flat: &[(String, serde_json::Value)],
    home: Home,
    file: &str,
) -> Vec<KeyInForce> {
    let mut entries = Vec::new();
    for row in config_keys::listed().filter(|row| row.home == home) {
        if row.key.contains('{') {
            for (path, value) in flat {
                if config_keys::lookup(path).is_some_and(|(found, _)| found.key == row.key) {
                    entries.push(KeyInForce {
                        key: path.clone(),
                        value: Some(value.clone()),
                        file: file.to_string(),
                    });
                }
            }
        } else {
            let value = flat
                .iter()
                .find(|(path, _)| path == row.key)
                .map(|(_, value)| value.clone());
            entries.push(KeyInForce {
                key: row.key.to_string(),
                value,
                file: file.to_string(),
            });
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::config_paths::test_override::{override_client_config_path, Guard as PathGuard};

    /// The `client.toml` this test alone reads: the override is thread-local,
    /// so nothing here touches the real `~/.blazer` (the same seam the recap
    /// and the settings-watch tests use).
    fn client_toml(text: &str) -> (tempfile::TempDir, PathGuard) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let path = dir.path().join("client.toml");
        std::fs::write(&path, text).expect("write the test config");
        let guard = override_client_config_path(path);
        (dir, guard)
    }

    async fn entries() -> Vec<KeyInForce> {
        ClientDesk::default()
            .entries()
            .await
            .expect("the desk answers")
    }

    fn value_of<'a>(entries: &'a [KeyInForce], key: &str) -> Option<&'a serde_json::Value> {
        entries
            .iter()
            .find(|entry| entry.key == key)
            .unwrap_or_else(|| panic!("{key} is missing from the desk: {entries:?}"))
            .value
            .as_ref()
    }

    /// The whole point: what the file says, by key, with the path it was read
    /// from. Three shapes at once — a plain leaf, a leaf inside `[ui.bar]`, and
    /// a table of one value per model.
    #[tokio::test]
    async fn the_desk_answers_what_the_file_in_force_says() {
        let (_dir, _path) = client_toml(
            r#"[connection]
mode = "direct"
[connection.model_context_sizes]
qwen4 = 32768

[ui]
theme = "latte"
lang = "es"
[ui.bar]
spend = false

[workloads.direct.title]
provider = "mistral"
model = "mistral-small"
"#,
        );
        let entries = entries().await;

        assert_eq!(value_of(&entries, "ui.theme"), Some(&text("latte")));
        assert_eq!(value_of(&entries, "ui.lang"), Some(&text("es")));
        assert_eq!(value_of(&entries, "ui.bar.spend"), Some(&serde_json::json!(false)));
        assert_eq!(
            value_of(&entries, "connection.model_context_sizes.qwen4"),
            Some(&serde_json::json!(32768)),
            "a key with a hole is one entry per value the file holds"
        );
        assert_eq!(
            value_of(&entries, "workloads.direct.title.provider"),
            Some(&text("mistral"))
        );
        assert!(
            entries
                .iter()
                .all(|entry| entry.file.ends_with("client.toml")),
            "every entry says which file it came from: {entries:?}"
        );
    }

    /// A key the file never mentions is still listed, with no value: the list
    /// is the registry's, not the file's luck.
    #[tokio::test]
    async fn a_key_the_file_does_not_mention_is_listed_with_no_value() {
        let (_dir, _path) = client_toml("[ui]\ntheme = \"default\"\n");
        let entries = entries().await;
        assert_eq!(value_of(&entries, "notify.desktop"), None);
        assert_eq!(value_of(&entries, "recap.enabled"), None);
        assert_eq!(value_of(&entries, "ui.theme"), Some(&text("default")));
    }

    /// The other half of the registry: a key whose file is the server's is not
    /// in this desk at all. Answering `null` for it would be a value nobody
    /// read.
    #[tokio::test]
    async fn the_servers_files_are_not_answered_from_here() {
        let (_dir, _path) = client_toml("[ui]\ntheme = \"default\"\n");
        let entries = entries().await;
        for key in [
            "providers.mistral.model_context_sizes.qwen4",
            "permissions.deny",
            "agent.skills_enabled",
            "connectors.github.enabled",
        ] {
            assert!(
                !entries.iter().any(|entry| entry.key == key),
                "{key} is the server's and this desk invented it"
            );
        }
    }

    /// An editor's half-written file is an error the model can read, not an
    /// empty list it would take for «nothing is configured».
    #[tokio::test]
    async fn a_file_that_does_not_parse_says_so() {
        let (_dir, _path) = client_toml("[ui\ntheme = \"latte\"\n");
        let error = ClientDesk::default()
            .entries()
            .await
            .expect_err("a broken file is an error");
        assert!(
            error.to_string().contains("client.toml"),
            "the error names the file: {error}"
        );
    }

    /// A profile's pair comes from the same file the `/agents` modal writes,
    /// and the row is the one with holes: `<name>` is filled from the table.
    #[test]
    fn the_profiles_are_read_through_the_same_reader() {
        let (_dir, _path) = client_toml("");
        let flat = vec![
            ("agents.investigador.provider".to_string(), text("mistral")),
            ("agents.investigador.model".to_string(), text("mistral-large")),
            ("agents.investigador.base".to_string(), text("investigate")),
        ];
        let entries = keys_of(&flat, Home::AgentsToml, "blazer-server.toml");
        let keys: Vec<&str> = entries.iter().map(|entry| entry.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "agents.investigador.provider",
                "agents.investigador.model"
            ],
            "only the two halves the registry knows"
        );
        assert_eq!(value_of(&entries, "agents.investigador.model"), Some(&text("mistral-large")));
    }

    // ----------------------------------------------------------------------
    // set_config: the writer (lote 135c)
    // ----------------------------------------------------------------------

    use blazer_common::config_change::Change;

    /// A desk whose notices land in a queue this test can read, which is what
    /// `App` does with them.
    fn writer() -> (
        ClientDesk,
        std::sync::Arc<std::sync::Mutex<Vec<blazer_common::config_change::Applied>>>,
    ) {
        let queue = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        (ClientDesk::announcing(queue.clone()), queue)
    }

    /// The person's own file, with the comments that say why.
    const PERSONAL: &str = r#"# mi client.toml
[connection]
mode = "direct"

[ui]
theme = "default"   # el de siempre
lang = "es"

[mi.tabla]
lo_que_sea = 42
"#;

    /// The card is a question about a change nobody has made yet: the diff is
    /// computed from the file, and the file stays exactly as it was.
    #[tokio::test]
    async fn the_diff_is_computed_before_anything_is_written() {
        let (dir, _path) = client_toml(PERSONAL);
        let (desk, queue) = writer();

        let shown = desk
            .preview(&Change {
                key: "ui.theme".into(),
                value: Some(json_text("latte")),
            })
            .await
            .expect("a diff to paint");

        assert_eq!(
            std::fs::read_to_string(dir.path().join("client.toml")).expect("the file"),
            PERSONAL,
            "previewing wrote to the file"
        );
        assert!(
            queue.lock().unwrap().is_empty(),
            "nothing was applied either"
        );
        assert!(shown.file.ends_with("client.toml"), "{shown:?}");
        assert_eq!(
            shown.lines,
            vec![
                "-theme = \"default\"   # el de siempre".to_string(),
                "+theme = \"latte\"".to_string(),
            ],
            "the card paints the line that changes, marked"
        );
    }

    /// Applying writes that one key — comments, unknown tables and all — and
    /// leaves a notice the interface can say out loud.
    #[tokio::test]
    async fn applying_writes_one_key_and_queues_the_notice() {
        let (dir, _path) = client_toml(PERSONAL);
        let (desk, queue) = writer();

        let applied = desk
            .apply(&Change {
                key: "ui.theme".into(),
                value: Some(json_text("latte")),
            })
            .await
            .expect("a theme the catalogue has");

        let saved = std::fs::read_to_string(dir.path().join("client.toml")).expect("the file");
        assert!(saved.contains("theme = \"latte\""), "{saved}");
        assert!(saved.contains("# mi client.toml"), "{saved}");
        assert!(
            saved.contains("[mi.tabla]") && saved.contains("lo_que_sea = 42"),
            "{saved}"
        );
        assert!(applied.file.ends_with("client.toml"), "{applied:?}");
        assert_eq!(queue.lock().unwrap().clone(), vec![applied]);
    }

    /// The catalogue in force is the only word on a theme name, and it is read
    /// before anything is written: a theme that does not exist is a file that
    /// comes up in the wrong colours.
    #[tokio::test]
    async fn a_theme_the_catalogue_does_not_have_is_not_written() {
        let (dir, _path) = client_toml(PERSONAL);
        let (desk, queue) = writer();

        let error = desk
            .apply(&Change {
                key: "ui.theme".into(),
                value: Some(json_text("no-such-theme")),
            })
            .await
            .expect_err("a theme nothing in the catalogue answers");
        assert!(error.contains("no-such-theme"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("client.toml")).expect("the file"),
            PERSONAL,
            "the file was written anyway"
        );
        assert!(queue.lock().unwrap().is_empty());
    }

    /// An editor's half-written file is not overwritten: the writer parses
    /// before it writes, so the person's work in progress survives a call the
    /// model made at the wrong moment.
    #[tokio::test]
    async fn a_file_that_does_not_parse_is_not_overwritten() {
        let broken = "[ui\ntheme = \"latte\"\n";
        let (dir, _path) = client_toml(broken);
        let (desk, queue) = writer();

        let error = desk
            .apply(&Change {
                key: "ui.theme".into(),
                value: Some(json_text("nord")),
            })
            .await
            .expect_err("a file that does not parse");
        assert!(error.contains("does not parse"), "{error}");
        assert!(error.contains("Nothing was changed"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("client.toml")).expect("the file"),
            broken,
            "the half-written file was replaced"
        );
        // And the preview does not invent a diff for it either: a card that
        // shows a change it cannot make is a lie in a question.
        assert!(
            desk.preview(&Change {
                key: "ui.theme".into(),
                value: Some(json_text("nord")),
            })
            .await
            .is_err()
        );
        assert!(queue.lock().unwrap().is_empty());
    }

    /// A file that exists and cannot be read is not replaced by a fresh one:
    /// the writer never opens for writing something it could not open for
    /// reading. A folder where the file should be is a guaranteed unreadable
    /// path, on every machine and without chmod (which a root test user would
    /// ignore).
    #[tokio::test]
    async fn a_file_that_cannot_be_read_is_not_replaced() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let path = dir.path().join("client.toml");
        std::fs::create_dir(&path).expect("a folder where the file should be");
        let _path = override_client_config_path(path.clone());
        let (desk, queue) = writer();

        let error = desk
            .apply(&Change {
                key: "ui.theme".into(),
                value: Some(json_text("latte")),
            })
            .await
            .expect_err("a path that cannot be read is not written");
        assert!(error.contains("could not be read"), "{error}");
        assert!(error.contains("Nothing was changed"), "{error}");
        assert!(path.is_dir(), "the folder was replaced by a file");
        assert!(queue.lock().unwrap().is_empty());
    }

    /// A key that lives in a file the server owns is refused here, by name:
    /// this desk writes two files, and `providers.json` is not one of them.
    #[tokio::test]
    async fn a_key_of_the_servers_files_is_refused_from_here() {
        let (_dir, _path) = client_toml(PERSONAL);
        let (desk, _queue) = writer();
        let error = desk
            .apply(&Change {
                key: "providers.mistral.model_context_sizes.qwen4".into(),
                value: Some(serde_json::json!(32768)),
            })
            .await
            .expect_err("the server's file is the server's");
        assert!(error.contains("providers.json"), "{error}");
        assert!(error.contains("Nothing was changed"), "{error}");
    }

    /// Lote 156: the person's own block is written from a chat like any other
    /// setting, into the table `[person]` — a table the file does not have yet,
    /// which is the case the writer has to create.
    #[tokio::test]
    async fn the_persons_words_are_written_into_their_own_table() {
        let (dir, _path) = client_toml("[ui]\ntheme = \"default\"\n");
        let (desk, queue) = writer();

        desk.apply(&Change {
            key: "person.instructions".into(),
            value: Some(json_text("Always answer in Spanish.")),
        })
        .await
        .expect("a key of the person's file");
        desk.apply(&Change {
            key: "person.tone.warmth".into(),
            value: Some(json_text("more")),
        })
        .await
        .expect("one of the four axes");

        let saved = std::fs::read_to_string(dir.path().join("client.toml")).expect("the file");
        assert!(saved.contains("[person]"), "{saved}");
        assert!(saved.contains("instructions = \"Always answer in Spanish.\""), "{saved}");
        assert!(saved.contains("warmth = \"more\""), "{saved}");
        assert_eq!(queue.lock().unwrap().len(), 2, "both changes are announced");

        // And the reader — the same one the next turn's prompt uses — reports
        // what the writer saved, as a block the prompt can carry.
        let entries = desk.entries().await.expect("the desk reads it back");
        assert_eq!(
            value_of(&entries, "person.instructions"),
            Some(&text("Always answer in Spanish."))
        );
        let person = crate::tui::config_paths::personalization_in_force()
            .expect("the file the turn reads has a [person]");
        let block = person.instructions_block().expect("a block");
        assert!(block.contains("Always answer in Spanish."), "{block}");
        assert!(block.contains("- Be a little warmer"), "{block}");
    }

    /// The one-reader rule of 135a, now for writing: what the writer saves is
    /// what `read_config` reports, because both go through the same reader.
    #[tokio::test]
    async fn what_the_writer_saves_the_reader_reports() {
        let (_dir, _path) = client_toml(PERSONAL);
        let (desk, _queue) = writer();
        desk.apply(&Change {
            key: "connection.model_context_sizes.qwen4".into(),
            value: Some(serde_json::json!(32768)),
        })
        .await
        .expect("a number in a table the file already has");

        let entries = desk.entries().await.expect("the desk reads it back");
        assert_eq!(
            value_of(&entries, "connection.model_context_sizes.qwen4"),
            Some(&serde_json::json!(32768))
        );
    }

    /// `null` forgets a key, and the file is read back without it.
    #[tokio::test]
    async fn removing_a_key_is_a_change_too() {
        let (dir, _path) = client_toml(PERSONAL);
        let (desk, queue) = writer();
        let applied = desk
            .apply(&Change {
                key: "recap.model".into(),
                value: None,
            })
            .await
            .expect("removing a key the file does not have is a no-op that saves");

        assert_eq!(applied.value, None, "{applied:?}");
        let saved = std::fs::read_to_string(dir.path().join("client.toml")).expect("the file");
        assert!(saved.contains("theme = \"default\""), "{saved}");
        assert_eq!(queue.lock().unwrap().len(), 1);
    }

    fn json_text(value: &str) -> serde_json::Value {
        serde_json::Value::String(value.to_string())
    }

    /// Every warning the registry names is a sentence in both languages. The
    /// card of 135c prints it, and a missing key shows `{missing: …}` to the
    /// person mid-question.
    #[test]
    fn every_note_in_the_registry_speaks_both_languages() {
        let mut seen = 0;
        for row in blazer_common::config_keys::listed() {
            let Some(note) = row.note else { continue };
            seen += 1;
            for lang in [crate::tui::i18n::lang_es(), crate::tui::i18n::lang_en()] {
                let sentence = crate::tui::i18n::t_simple(&lang, note);
                assert!(
                    !sentence.contains("missing"),
                    "{} carries `{note}`, which the .ftl does not have: {sentence}",
                    row.key
                );
                assert!(
                    sentence.trim().len() > 20,
                    "`{note}` is too short to be a warning: {sentence}"
                );
            }
        }
        assert!(
            seen >= 3,
            "the registry lost its warnings: the card would ask a question with no reason"
        );
    }

    fn text(value: &str) -> serde_json::Value {
        serde_json::Value::String(value.to_string())
    }
}
