//! `read_config`: the desk each surface answers from, and the answer itself.
//!
//! The registry (`blazer_common::config_keys`) says *what* keys exist and when
//! each one applies. It does not know where a file is today, and it must not:
//! `[connection] model_context_sizes` is the person's `client.toml` in direct
//! mode and the server's `providers.json` in server mode. That half is the
//! desk, and there is one per surface — the TUI's in
//! `blazer-client/src/tui/config_desk.rs`, the server's in
//! `blazer-server/src/config_desk.rs` (lote 135d).
//!
//! [`read`] is the whole tool: it asks the desk what the files say, throws away
//! anything the registry does not know (a desk is code, and code drifts), never
//! prints a `Gate::Never` row, and redacts any value that looks like a
//! credential. The model gets a list it can trust to be the whole list.

use std::sync::Arc;

use async_trait::async_trait;
use blazer_common::config_keys::{self, ConfigKey};

/// What this runtime answers when it has no desk: the truth, and the file to
/// edit instead.
pub const NOT_A_CONFIG_DESK: &str = "This surface cannot read Blazer's settings: the desk that \
     knows where the files are is not installed here. Edit `client.toml` (or the server's own \
     files) by hand, and see `docs/configuration.md`.";

/// One key as a desk found it: the key with its holes filled, the value in
/// force (`None` when the file says nothing about it), and the file.
///
/// `None` is not "unset forever": the default of a key that the file does not
/// mention is the application's, and the answer says so by leaving the value
/// null rather than inventing one.
#[derive(Debug, Clone)]
pub struct KeyInForce {
    pub key: String,
    pub value: Option<serde_json::Value>,
    /// The file as the person would type it: an absolute path for the TUI's
    /// own `client.toml`, a name for the server's stores.
    pub file: String,
}

/// Where a surface reads its settings from.
///
/// `async` because the server's half will read stores behind `RwLock`s and, in
/// server mode, may ask itself for them — the same shape `DesignerDesk` and
/// `McpToolExecutor` already have.
#[async_trait]
pub trait ConfigDesk: Send + Sync {
    /// The keys of the registry this surface can read, each with its value and
    /// its file. A key the desk cannot read is simply absent: the answer names
    /// the file it did not read instead of guessing a value.
    async fn entries(&self) -> anyhow::Result<Vec<KeyInForce>>;
}

/// The answer `read_config` prints.
///
/// `args` carries one optional field: `keys`, a list of patterns with `*` for
/// anything (`ui.*`), to narrow the list. Everything else is the registry's.
pub async fn read(
    desk: Option<Arc<dyn ConfigDesk>>,
    args: &serde_json::Value,
) -> anyhow::Result<String> {
    let Some(desk) = desk else {
        return Ok(NOT_A_CONFIG_DESK.to_string());
    };
    let patterns = patterns(args);
    let entries = desk.entries().await?;
    Ok(answer(&entries, &patterns))
}

/// The `keys` argument, as the patterns it holds.
fn patterns(args: &serde_json::Value) -> Vec<String> {
    args.get("keys")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str())
                .map(|item| item.trim().to_string())
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// A pattern with `*` for anything, matched against a key.
///
/// `*` crosses dots on purpose: `ui.*` has to reach `ui.bar.spend`, because the
/// model writing a filter has a shape in mind, not the table's arity.
fn matches(pattern: &str, key: &str) -> bool {
    if !pattern.contains('*') {
        return pattern == key;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let last = parts.len() - 1;
    let mut rest = key;
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if index == 0 {
            // A pattern that does not start with a `*` starts with this.
            let Some(after) = rest.strip_prefix(part) else {
                return false;
            };
            rest = after;
        } else if index == last {
            // The tail lands at the end: `ui.theme` is not `ui.theme.dark`.
            let Some(before) = rest.strip_suffix(part) else {
                return false;
            };
            rest = before;
        } else {
            let Some(at) = rest.find(part) else {
                return false;
            };
            rest = &rest[at + part.len()..];
        }
    }
    true
}

/// Build the answer. Kept separate from [`read`] so the shape can be tested
/// with no desk and no file.
///
/// The order is the registry's, not the desk's: `[ui]` first, and the same
/// answer twice looks the same twice. A row the desk invented is dropped here
/// — twice, because a desk is code and code drifts.
fn answer(entries: &[KeyInForce], patterns: &[String]) -> String {
    let mut keys: Vec<serde_json::Value> = Vec::new();
    let mut files_read: Vec<&'static str> = Vec::new();
    let mut files_wanted: Vec<&'static str> = Vec::new();

    for row in config_keys::listed() {
        // Every entry of the desk that lands on this row, already narrowed by
        // the model's filter. A hole in the row is what makes several entries
        // land on one row.
        let hits: Vec<&KeyInForce> = entries
            .iter()
            .filter(|entry| row_of(&entry.key).is_some_and(|(found, _)| found.key == row.key))
            .filter(|entry| wanted(patterns, &entry.key))
            .collect();
        let speaks = patterns.is_empty()
            || wanted(patterns, row.key)
            || entries
                .iter()
                .any(|entry| row_of(&entry.key).is_some_and(|(found, _)| found.key == row.key) && wanted(patterns, &entry.key));
        if !speaks {
            continue;
        }
        if !hits.is_empty() {
            files_read.push(row.home.file());
        } else {
            files_wanted.push(row.home.file());
        }
        for entry in hits {
            keys.push(serde_json::json!({
                "key": entry.key,
                "value": config_keys::redact(entry.value.clone().unwrap_or_default()),
                "file": entry.file,
                "applies": row.applies.as_str(),
                "doc": row.doc,
                "note": row.note,
            }));
        }
    }

    let mut answer = serde_json::json!({ "keys": keys });
    let mut not_read: Vec<&'static str> = Vec::new();
    for file in files_wanted {
        if !files_read.contains(&file) && !not_read.contains(&file) {
            not_read.push(file);
        }
    }
    if !not_read.is_empty() {
        answer["not_read_here"] = serde_json::json!(not_read);
        answer["not_read_here_note"] = serde_json::json!(
            "These files were not read from here, so their keys are not in the list at all: \
             that is not «unset». Set those values where they live."
        );
    }
    serde_json::to_string_pretty(&answer).unwrap_or_else(|_| String::from("{}"))
}

/// The row a concrete key belongs to, whoever asks.
fn row_of(key: &str) -> Option<(&'static ConfigKey, Vec<String>)> {
    config_keys::lookup(key)
}

/// Whether the model asked for this key: no filter asks for everything.
fn wanted(patterns: &[String], key: &str) -> bool {
    patterns.is_empty() || patterns.iter().any(|pattern| matches(pattern, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A desk with no file behind it: it answers exactly what the test wrote,
    /// including the keys and the values a real desk would never produce. That
    /// is the point — `read` must not trust it.
    struct Fake(Vec<KeyInForce>);

    #[async_trait]
    impl ConfigDesk for Fake {
        async fn entries(&self) -> anyhow::Result<Vec<KeyInForce>> {
            Ok(self.0.clone())
        }
    }

    fn desk(entries: Vec<(String, serde_json::Value)>) -> Arc<dyn ConfigDesk> {
        Arc::new(Fake(
            entries
                .into_iter()
                .map(|(key, value)| KeyInForce {
                    key,
                    value: Some(value),
                    file: "/home/ana/.blazer/client.toml".to_string(),
                })
                .collect(),
        ))
    }

    async fn read_of(entries: Vec<(String, serde_json::Value)>, args: serde_json::Value) -> String {
        read(Some(desk(entries)), &args).await.expect("the answer")
    }

    /// Every writable row of the registry shows up with its value, and a key
    /// the registry does not know never does — the desk is code, and code
    /// drifts.
    #[tokio::test]
    async fn every_writable_key_shows_and_an_invented_one_does_not() {
        let mut entries: Vec<(String, serde_json::Value)> = Vec::new();
        for row in config_keys::listed() {
            // The concrete spelling of a row with holes, so `lookup` answers.
            let concrete = row
                .key
                .replace("{model}", "qwen4")
                .replace("{mode}", "direct")
                .replace("{task}", "title")
                .replace("{name}", "investigador")
                .replace("{id}", "mistral");
            entries.push((concrete, json!(1)));
        }
        entries.push(("ui.theme.dark".to_string(), json!("\"nord\"")));
        entries.push((
            "connection.api_key".to_string(),
            json!("\"sk-live-0123456789\""),
        ));

        let answer = read_of(entries.clone(), json!({})).await;
        let parsed: serde_json::Value = serde_json::from_str(&answer).expect("valid JSON");
        let keys: Vec<String> = parsed["keys"]
            .as_array()
            .expect("a list of keys")
            .iter()
            .map(|row| row["key"].as_str().unwrap_or_default().to_string())
            .collect();

        for (key, _) in &entries {
            let known = config_keys::lookup(key)
                .is_some_and(|(row, _)| row.gate == config_keys::Gate::Asks);
            assert_eq!(
                keys.iter().any(|shown| shown == key),
                known,
                "{key}: the registry says it is {known} and the answer says the opposite"
            );
        }
        assert!(!answer.contains("ui.theme.dark"));
        assert!(!answer.contains("sk-live"));
    }

    /// The other half of the same rule, and the one the design's §2.4 states:
    /// a `Gate::Never` row is in the registry and never in the answer, whatever
    /// the desk says. The desk here lies on purpose — a real one would not
    /// return these — because the refusal must not depend on the desk's good
    /// behaviour.
    #[tokio::test]
    async fn a_never_row_never_leaves() {
        let never: Vec<&str> = config_keys::KEYS
            .iter()
            .filter(|row| row.gate == config_keys::Gate::Never)
            .map(|row| row.key)
            .collect();
        assert!(!never.is_empty());

        // The rows as a file spells them, holes filled, and a value that does
        // not look like a credential so redaction cannot be what hides them.
        let concrete: Vec<String> = never
            .iter()
            .map(|key| {
                key.replace("{id}", "mistral")
                    .replace("{provider}", "mistral")
            })
            .collect();
        let mut entries: Vec<(String, serde_json::Value)> = concrete
            .iter()
            .map(|key| (key.clone(), json!("value")))
            .collect();
        entries.push(("auth.mistral".to_string(), json!("token")));
        entries.push(("providers.mistral.api_key".to_string(), json!("token")));

        let answer = read_of(entries, json!({})).await;
        let parsed: serde_json::Value = serde_json::from_str(&answer).expect("valid JSON");
        let shown: Vec<&str> = parsed["keys"]
            .as_array()
            .expect("a list of keys")
            .iter()
            .map(|row| row["key"].as_str().unwrap_or_default())
            .collect();

        for key in &shown {
            let gate = config_keys::lookup(key).map(|(row, _)| row.gate);
            assert_eq!(
                gate,
                Some(config_keys::Gate::Asks),
                "{key} came back from the desk and is not a writable key"
            );
        }
        for key in &concrete {
            assert!(
                !shown.contains(&key.as_str()),
                "{key} is Gate::Never and the answer carries it"
            );
        }
    }

    /// The net under «no value with the shape of a credential leaves»: the
    /// registry has no credential, and a token somebody pasted into a model
    /// name still does not travel.
    #[tokio::test]
    async fn a_value_that_looks_like_a_credential_is_redacted() {
        let answer = read_of(
            vec![
                (
                    "recap.provider".to_string(),
                    json!("sk-proj-abcdefghijklmnop"),
                ),
                ("recap.model".to_string(), json!("qwen3-coder")),
            ],
            json!({}),
        )
        .await;
        assert!(!answer.contains("sk-proj"), "{answer}");
        assert!(answer.contains(config_keys::REDACTED), "{answer}");
        assert!(answer.contains("qwen3-coder"), "an innocent value survives");
    }

    /// The filter is a shape, not a list: `ui.*` reaches the three-level
    /// `ui.bar.spend`, and `ui.theme` does not reach `ui.theme.dark`.
    #[tokio::test]
    async fn the_keys_argument_narrows_the_list() {
        let answer = read_of(
            vec![
                ("ui.theme".to_string(), json!("\"latte\"")),
                ("ui.lang".to_string(), json!("\"es\"")),
                ("ui.bar.spend".to_string(), json!(false)),
                ("connection.model_context_sizes.qwen4".to_string(), json!(32768)),
                ("notify.desktop".to_string(), json!(true)),
            ],
            json!({ "keys": ["ui.*"] }),
        )
        .await;
        assert!(answer.contains("ui.theme"), "{answer}");
        assert!(
            answer.contains("ui.bar.spend"),
            "`*` has to cross the dots a nested table adds: {answer}"
        );
        assert!(!answer.contains("notify.desktop"), "{answer}");
        assert!(!answer.contains("qwen4"), "{answer}");

        let answer = read_of(
            vec![
                ("ui.theme".to_string(), json!("\"latte\"")),
                ("notify.desktop".to_string(), json!(true)),
            ],
            json!({ "keys": ["notify.*"] }),
        )
        .await;
        assert!(answer.contains("notify.desktop"), "{answer}");
        assert!(!answer.contains("ui.theme"), "{answer}");
    }

    /// A row whose file this surface did not read is named, not zeroed: a null
    /// the model reads as "unset" is a value somebody will write over.
    #[tokio::test]
    async fn what_this_surface_did_not_read_is_named() {
        let answer = read(
            Some(desk(vec![(
                "ui.theme".to_string(),
                json!("\"latte\""),
            )])),
            &json!({}),
        )
        .await
        .expect("the answer");
        let parsed: serde_json::Value = serde_json::from_str(&answer).expect("valid JSON");
        let not_read = parsed["not_read_here"]
            .as_array()
            .expect("the files this surface did not read");
        let named: Vec<&str> = not_read.iter().filter_map(|item| item.as_str()).collect();
        assert!(named.contains(&"providers.json"), "{named:?}");
        assert!(named.contains(&"permissions.json"), "{named:?}");
        assert!(
            !named.contains(&"client.toml"),
            "the client file WAS read: {named:?}"
        );
    }

    /// A value a file does not mention is null, and the row still shows: the
    /// list is what makes a key writable, not the file's luck.
    #[tokio::test]
    async fn a_key_the_file_does_not_mention_shows_with_no_value() {
        let answer = read_of(vec![("ui.theme".to_string(), json!(null))], json!({})).await;
        let parsed: serde_json::Value = serde_json::from_str(&answer).expect("valid JSON");
        let theme = parsed["keys"]
            .as_array()
            .expect("keys")
            .iter()
            .find(|row| row["key"] == "ui.theme")
            .expect("ui.theme is in the list");
        assert!(theme["value"].is_null());
    }

    /// No desk is not an error: it is a runtime that has no configuration
    /// folder, and it says where to edit by hand.
    #[tokio::test]
    async fn without_a_desk_it_says_so() {
        let answer = read(None, &json!({})).await.expect("an answer, not an error");
        assert_eq!(answer, NOT_A_CONFIG_DESK);
    }
}
