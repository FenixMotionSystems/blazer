//! `read_config` and `set_config`: the desk each surface answers from, and the
//! two answers themselves.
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
use blazer_common::config_change::{Applied, Change, Preview};
use blazer_common::config_keys::{self, ConfigKey, Kind};

/// What this runtime answers when it has no desk: the truth, and the file to
/// edit instead.
pub const NOT_A_CONFIG_DESK: &str = "This surface cannot read Blazer's settings: the desk that \
     knows where the files are is not installed here. Edit `client.toml` (or the server's own \
     files) by hand, and see `docs/configuration.md`.";

/// What a desk that only reads answers when it is asked to write: the design's
/// §2.7 rule, said as a sentence — the tool is offered where a desk exists, and
/// a desk with no writer says so instead of pretending.
pub const NOT_A_CONFIG_DESK_TO_WRITE: &str = "This surface cannot change Blazer's settings: the \
     desk that knows where the files are is not installed here, or it only reads them. Edit \
     `client.toml` (or the server's own files) by hand, and see `docs/configuration.md`.";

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

    /// What the change would look like, without writing anything: the diff the
    /// permission card paints. The default is the truth for a desk that only
    /// reads — `read_config` keeps working on it, and `set_config` refuses.
    async fn preview(&self, _change: &Change) -> Result<Preview, String> {
        Err(NOT_A_CONFIG_DESK_TO_WRITE.to_string())
    }

    /// Write one key. Re-reads the file, changes that key only, re-validates
    /// the result with the reader the application itself uses, and renames a
    /// temporary file over the original. A desk that cannot write keeps the
    /// default.
    async fn apply(&self, _change: &Change) -> Result<Applied, String> {
        Err(NOT_A_CONFIG_DESK_TO_WRITE.to_string())
    }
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

// ===========================================================================
// set_config: one key, checked against the registry before anything is written
// ===========================================================================

/// One call, checked: the row it landed on and the value that row accepts.
///
/// Everything here happens before a file is opened. The registry is the whole
/// policy — a key that is not a row is not written, and a row with
/// `Gate::Never` is refused without a question — so this is the one place a
/// model's `key` becomes a decision.
pub struct Checked {
    pub row: &'static ConfigKey,
    pub change: Change,
}

/// Check one `set_config` call against the registry.
///
/// The refusals carry the three things a model cannot guess: that the list is
/// closed, the file to edit by hand, and what a value has to be. Each one is a
/// sentence the model can act on, and none of them depends on a desk: a call
/// this function refuses never opens a file.
pub fn check(args: &serde_json::Value) -> Result<Checked, String> {
    let key = args
        .get("key")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or_else(|| {
            "set_config needs a `key`: one of the keys `read_config` prints, exactly as it \
             spells it (`ui.theme`, `recap.model`, `connection.model_context_sizes.qwen4`)."
                .to_string()
        })?;
    let Some((row, _holes)) = config_keys::lookup(key) else {
        return Err(format!(
            "`{key}` is not a key I may touch: the list is the closed one `read_config` \
             prints. Any other setting is edited by hand in `client.toml` (or the server's \
             own file) — see `docs/configuration.md`."
        ));
    };
    if row.gate == config_keys::Gate::Never {
        return Err(format!(
            "`{key}` is not a key I may touch: {}. It is edited by hand in {}.",
            row.doc,
            row.home.file()
        ));
    }
    // A value the file cannot hold is refused here, before the desk opens it.
    // `null` means «forget this key», and a call that names no value at all is
    // refused instead of read as one: a model that forgot the argument must not
    // delete a setting.
    let value = match args.get("value") {
        None => {
            return Err(format!(
                "`{key}` was not changed: set_config needs a `value`. Pass `null` to remove the \
                 key and get the built-in default back."
            ));
        }
        Some(serde_json::Value::Null) => None,
        Some(value) => Some(check_value(row, key, value)?),
    };
    Ok(Checked {
        row,
        change: Change {
            key: key.to_string(),
            value,
        },
    })
}

/// Whether this value is one the row's kind takes, and the value as it is
/// spelled in a file.
///
/// Two kinds are not a shape of their own and the registry cannot answer them:
/// `Kind::Theme` — the catalogue in force is the client's (`themes/` plus the
/// ones inside the binary) — and `Kind::Json`, a block whose rules live in the
/// reader that loads the file (a variant's `body`, a sampling block, one MCP
/// server). For both, the desk is what accepts or refuses, and this function
/// says only «a name» and «an object».
fn check_value(
    row: &ConfigKey,
    key: &str,
    value: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    // The key the model wrote, not the row's pattern: it echoes what it was
    // given (`connection.model_context_sizes.qwen4`, not `…sizes.{model}`).
    let bad = |allowed: &str| {
        Err(format!(
            "{} is not valid for `{key}`: it takes {}.",
            display(value),
            allowed
        ))
    };
    match row.kind {
        Kind::Bool => match value {
            serde_json::Value::Bool(_) => Ok(value.clone()),
            _ => bad("`true` or `false`"),
        },
        Kind::U32 => match value.as_u64() {
            // A window of zero is not a small window: it is a turn that cannot
            // read its own prompt, so the floor is one.
            Some(number) if number > 0 && number <= u32::MAX as u64 => {
                Ok(serde_json::json!(number))
            }
            _ => bad("a whole number of tokens, one or more"),
        },
        Kind::Text => match value {
            serde_json::Value::String(text) if !text.trim().is_empty() => Ok(value.clone()),
            _ => bad("a name, not a blank"),
        },
        Kind::OneOf(options) => match value {
            serde_json::Value::String(text)
                if options.iter().any(|option| *option == text.trim()) =>
            {
                Ok(serde_json::json!(text.trim()))
            }
            _ => bad(&format!(
                "one of {}",
                options
                    .iter()
                    .map(|option| format!("`{option}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        },
        // The catalogue is the desk's, and so is this refusal. The registry
        // only says «a theme name», which is what a string is.
        Kind::Theme => match value {
            serde_json::Value::String(text) if !text.trim().is_empty() => Ok(value.clone()),
            _ => bad("a theme name, as the catalogue spells it"),
        },
        // A permission rule. Since lote 204 every rule row is `Never`, so this
        // arm is the kind's spelling rather than a path a call takes today; it
        // is the one place a rule is checked before a file holds it, and it
        // stays for the day a surface opens one of those rows.
        Kind::Rule => match value {
            serde_json::Value::String(text) => {
                let rule = text.trim();
                match blazer_common::permission_rules::validate_rule(rule) {
                    Ok(rule) => Ok(serde_json::json!(rule)),
                    Err(error) => Err(format!(
                        "`{rule}` is not valid for `{key}`, which takes a permission rule: \
                         {error}"
                    )),
                }
            }
            _ => bad("a rule: a tool name, or `bash(git push*)`"),
        },
        // A block: what it may contain is the reader's answer, not this
        // function's (lote 135d). A `modelSampling` block, a `modelVariants`
        // entry and one MCP server are objects; a scalar or a list is not one
        // of them, and letting it through would only be refused a file later.
        Kind::Json => match value {
            serde_json::Value::Object(_) => Ok(value.clone()),
            _ => bad("a JSON object, as the file spells it"),
        },
    }
}

/// A value as the person reads it in a sentence: a word between backticks, a
/// number or a switch as it is.
fn display(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => format!("`{text}`"),
        other => other.to_string(),
    }
}

/// What the card paints, or `None` when the call could not be carried out at
/// all (the registry refuses it, or the desk cannot read the file).
///
/// `None` is not an error here on purpose: the preview is decoration on the
/// question, and a question that failed to build its diff is still the
/// question the mode asked for. The refusal itself is delivered when the tool
/// runs.
pub async fn preview(
    desk: Option<Arc<dyn ConfigDesk>>,
    args: &serde_json::Value,
) -> Option<Preview> {
    let desk = desk?;
    let checked = check(args).ok()?;
    desk.preview(&checked.change).await.ok()
}

/// The whole `set_config` tool: check, write through the desk, and say what
/// happened.
///
/// The writer re-validates with the real reader before renaming, so a desk that
/// answers `Ok` is a file the application can read back. When it answers `Err`,
/// nothing was written and the model gets the reason.
pub async fn set(
    desk: Option<Arc<dyn ConfigDesk>>,
    args: &serde_json::Value,
) -> anyhow::Result<String> {
    let Some(desk) = desk else {
        return Ok(NOT_A_CONFIG_DESK_TO_WRITE.to_string());
    };
    let checked = check(args).map_err(|error| anyhow::anyhow!(error))?;
    let applied = match desk.apply(&checked.change).await {
        Ok(applied) => applied,
        // The desk's refusal (a theme the catalogue does not have, a file that
        // does not parse, a rename that failed) is the model's answer, and it
        // already says nothing was changed.
        Err(error) => return Err(anyhow::anyhow!("{error}")),
    };
    Ok(answer_written(&checked, &applied))
}

/// What the model reads after a save: the key, its value, the file, and when
/// the change is felt.
pub fn answer_written(checked: &Checked, applied: &Applied) -> String {
    let key = &applied.key;
    let head = match &applied.value {
        Some(value) => format!("`{key}` = {} · saved to {}", display(value), applied.file),
        None => format!(
            "`{key}` was removed from {}: the built-in default is back",
            applied.file
        ),
    };
    let when = match checked.row.applies {
        config_keys::Applies::Now => {
            "It applies now: the interface re-reads the file, and the rest is read on use."
        }
        config_keys::Applies::NextTurn => "It applies from the next turn.",
        config_keys::Applies::NextSession => {
            "It applies the next time a session that was closed is opened."
        }
        config_keys::Applies::Restart => "It applies when you restart.",
    };
    format!("{head}.\n{when}")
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
        assert!(
            !named.contains(&"permissions.json"),
            "every rule row is `Never` since lote 204, so no key of that file is in \
             `read_config` at all and there is nothing the model could write over: {named:?}"
        );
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

    // ----------------------------------------------------------------------
    // set_config
    // ----------------------------------------------------------------------

    /// A desk that writes nothing: it remembers the changes it was handed, so
    /// a test can prove which refusals never reached it, and it can refuse on
    /// demand (the file that does not parse, the theme the catalogue does not
    /// have).
    #[derive(Default)]
    struct Writer {
        applied: std::sync::Mutex<Vec<Change>>,
        previewed: std::sync::Mutex<Vec<Change>>,
        refuse: Option<String>,
    }

    impl Writer {
        fn refusing(reason: &str) -> Arc<Self> {
            Arc::new(Self {
                refuse: Some(reason.to_string()),
                ..Default::default()
            })
        }

        fn changes(&self) -> Vec<Change> {
            self.applied.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl ConfigDesk for Writer {
        async fn entries(&self) -> anyhow::Result<Vec<KeyInForce>> {
            Ok(Vec::new())
        }

        async fn preview(&self, change: &Change) -> Result<Preview, String> {
            self.previewed.lock().unwrap().push(change.clone());
            Ok(Preview {
                file: "/home/ana/.blazer/client.toml".into(),
                lines: vec![
                    "-theme = \"default\"".to_string(),
                    "+theme = \"latte\"".to_string(),
                ],
            })
        }

        async fn apply(&self, change: &Change) -> Result<Applied, String> {
            if let Some(reason) = &self.refuse {
                return Err(reason.clone());
            }
            self.applied.lock().unwrap().push(change.clone());
            Ok(Applied {
                key: change.key.clone(),
                value: change.value.clone(),
                file: "/home/ana/.blazer/client.toml".to_string(),
            })
        }
    }

    /// The list is closed, and the refusal names what to do instead: this is
    /// the one refusal a model meets by guessing a key.
    #[tokio::test]
    async fn a_key_outside_the_registry_is_refused_and_nothing_is_written() {
        let desk = Arc::new(Writer::default());
        let error = set(
            Some(desk.clone()),
            &json!({ "key": "connection.model", "value": "qwen4" }),
        )
        .await
        .expect_err("a key that is not a row is not written");
        let text = error.to_string();
        assert!(text.contains("connection.model"), "{text}");
        assert!(
            text.contains("client.toml") && text.contains("docs/configuration.md"),
            "the refusal has to say where the setting is edited: {text}"
        );
        assert!(
            desk.changes().is_empty(),
            "the desk was asked to write it anyway"
        );

        // Nothing to preview either: the card would be decoration on a call
        // that cannot happen.
        assert!(
            preview(Some(desk), &json!({ "key": "connection.model" }))
                .await
                .is_none()
        );
    }

    /// A `Gate::Never` row is in the table so the refusal can say *why*: a
    /// credential, a permission rule, the mode. The reason is the row's own
    /// line, and the file is the one to edit by hand.
    ///
    /// The three permission rules are here since lote 204, point 3: the owner
    /// decided the agent writes none of them in the first version, neither the
    /// one that loosens nor the two that tighten.
    #[tokio::test]
    async fn a_never_row_is_refused_with_its_reason() {
        let desk = Arc::new(Writer::default());
        for (key, needle) in [
            ("connection.api_key", "credential"),
            ("permissions.allow", "loosening"),
            ("permissions.deny", "permission rules"),
            ("permissions.ask", "permission rules"),
            ("remote.all", "remote control"),
        ] {
            let error = set(Some(desk.clone()), &json!({ "key": key, "value": null }))
                .await
                .expect_err("a Never row is never written");
            let text = error.to_string();
            assert!(text.contains(key), "{text}");
            assert!(
                text.to_lowercase().contains(needle),
                "`{key}`'s refusal does not say why ({needle}): {text}"
            );
        }
        assert!(desk.changes().is_empty(), "{:?}", desk.changes());
    }

    /// A value the file cannot hold is refused before the desk opens it: a
    /// switch is a bool, a window is a whole number, a language is one of two,
    /// a rule is a rule. The answer says what the key takes.
    #[tokio::test]
    async fn a_value_the_kind_does_not_take_is_refused_and_nothing_is_written() {
        let desk = Arc::new(Writer::default());
        for (key, value, needle) in [
            ("ui.skills_enabled", json!("yes"), "true` or `false"),
            (
                "connection.model_context_sizes.qwen4",
                json!(0),
                "one or more",
            ),
            (
                "connection.model_output_tokens.qwen4",
                json!(-4),
                "one or more",
            ),
            ("ui.lang", json!("fr"), "`es`"),
            // Lote 156: the four tone axes take three words. `warmer` is what
            // somebody would type, and it would read as the default.
            ("person.tone.warmth", json!("warmer"), "`less`"),
            ("person.instructions", json!("   "), "a name"),
            ("recap.model", json!(""), "a name"),
            // A block is an object: a bare string would only be refused by the
            // file's own reader, after the write.
            ("mcp.servers.mine", json!("stdio"), "a JSON object"),
        ] {
            let error = set(Some(desk.clone()), &json!({ "key": key, "value": value }))
                .await
                .expect_err("a value of the wrong shape is not written");
            let text = error.to_string();
            assert!(
                text.contains(key),
                "the refusal has to name the key it refused: {text}"
            );
            assert!(
                text.contains(needle),
                "`{key}` refused without saying what it takes ({needle}): {text}"
            );
        }
        assert!(desk.changes().is_empty(), "{:?}", desk.changes());

        // The one that is not a shape: a theme is whatever the catalogue in
        // force says, so the registry passes it and the desk decides.
        set(
            Some(desk.clone()),
            &json!({ "key": "ui.theme", "value": "mine-from-themes-dir" }),
        )
        .await
        .expect("a theme name is the desk's to refuse");
        assert_eq!(desk.changes().len(), 1);
    }

    /// The answer is what closes the loop for the model: the key, its value,
    /// the file, and when the change is felt.
    #[tokio::test]
    async fn a_good_call_says_what_was_saved_where_and_when_it_applies() {
        let desk = Arc::new(Writer::default());
        let answer = set(
            Some(desk.clone()),
            &json!({ "key": "ui.skills_enabled", "value": false }),
        )
        .await
        .expect("a switch is a switch");
        assert!(answer.contains("ui.skills_enabled"), "{answer}");
        assert!(answer.contains("false"), "{answer}");
        assert!(
            answer.contains("/home/ana/.blazer/client.toml"),
            "the answer names the file in force: {answer}"
        );
        assert!(
            answer.contains("next turn"),
            "`ui.skills_enabled` is read at the next turn, and the answer says so: {answer}"
        );
        assert_eq!(
            desk.changes(),
            vec![Change {
                key: "ui.skills_enabled".into(),
                value: Some(json!(false)),
            }]
        );
    }

    /// A call that names no value is refused, not read as «remove it»: a
    /// missing argument and a null one are one keystroke apart, and only one of
    /// them was meant.
    #[tokio::test]
    async fn a_call_with_no_value_is_refused_instead_of_removing_the_key() {
        let desk = Arc::new(Writer::default());
        let error = set(Some(desk.clone()), &json!({ "key": "recap.model" }))
            .await
            .expect_err("no value is not «remove the key»");
        let text = error.to_string();
        assert!(text.contains("recap.model"), "{text}");
        assert!(
            text.contains("null"),
            "the refusal says how to remove it: {text}"
        );
        assert!(desk.changes().is_empty(), "{:?}", desk.changes());
    }

    /// `null` forgets the key, which is how a person undoes an override; the
    /// answer says the default is back rather than «= null».
    #[tokio::test]
    async fn a_null_value_removes_the_key_and_says_so() {
        let desk = Arc::new(Writer::default());
        let answer = set(
            Some(desk.clone()),
            &json!({ "key": "recap.model", "value": null }),
        )
        .await
        .expect("removing is a change");
        assert!(answer.contains("removed"), "{answer}");
        assert!(!answer.contains("= null"), "{answer}");
        assert_eq!(desk.changes()[0].value, None);
    }

    /// The desk re-validates with the real reader, and its refusal is the
    /// model's answer: nothing was written, and the sentence says why.
    #[tokio::test]
    async fn the_desks_refusal_reaches_the_model() {
        let desk = Writer::refusing(
            "`/home/ana/.blazer/client.toml` does not parse: expected `]`. Nothing was changed.",
        );
        let error = set(Some(desk), &json!({ "key": "ui.theme", "value": "latte" }))
            .await
            .expect_err("a file that does not parse is not overwritten");
        let text = error.to_string();
        assert!(text.contains("does not parse"), "{text}");
        assert!(text.contains("Nothing was changed"), "{text}");
    }

    /// The preview comes from the desk, and it is the same `Change` the write
    /// would carry: a card that previewed one thing and saved another is worse
    /// than no card.
    #[tokio::test]
    async fn the_preview_is_the_desks_and_carries_the_change() {
        let desk = Arc::new(Writer::default());
        let shown = preview(
            Some(desk.clone()),
            &json!({ "key": "ui.theme", "value": "latte" }),
        )
        .await
        .expect("a diff to paint");
        assert!(
            shown.lines.iter().any(|line| line.starts_with('+')),
            "{shown:?}"
        );
        assert_eq!(
            desk.previewed.lock().unwrap().clone(),
            vec![Change {
                key: "ui.theme".into(),
                value: Some(json!("latte")),
            }]
        );
        assert!(
            desk.changes().is_empty(),
            "previewing is not writing: {}",
            desk.changes().len()
        );
    }

    /// A desk that only reads keeps answering `read_config` and refuses to
    /// write, which is what §2.7 asks for in the runtimes that have none.
    #[tokio::test]
    async fn a_desk_with_no_writer_refuses_a_change() {
        let answer = set(None, &json!({ "key": "ui.theme", "value": "latte" }))
            .await
            .expect("an answer, not an error");
        assert_eq!(answer, NOT_A_CONFIG_DESK_TO_WRITE);
        assert!(preview(None, &json!({ "key": "ui.theme" })).await.is_none());
    }
}
