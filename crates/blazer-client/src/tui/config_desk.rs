//! The TUI's desk for `read_config` (lote 135b): the file in force, and the
//! profiles the `/agents` modal writes.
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

/// The TUI's desk. No state: the paths are resolved on every read, so a
/// `blazer-client.toml` that appears in the project is seen by the next call.
#[derive(Default)]
pub(crate) struct ClientDesk;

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
        ClientDesk.entries().await.expect("the desk answers")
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
        let error = ClientDesk.entries().await.expect_err("a broken file is an error");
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
