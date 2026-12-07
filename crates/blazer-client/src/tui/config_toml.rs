//! One key of a TOML file, changed without rewriting the file.
//!
//! The registry says *which* keys exist and the desk says *where* they live;
//! this is the third piece, and it is deliberately the dumbest one: it takes
//! the text of a file, the dotted path of one leaf and a value, and answers the
//! text that would result. No file is opened here, which is what makes it
//! testable and what lets the desk compute the diff the card paints before
//! anything is written.
//!
//! It writes through `toml_edit`, the same crate the `/agents` modal uses
//! (`agents_config_io.rs`) and for the same reason: a document, not a
//! `toml::Value`, so the comments, the order of the tables and every key the
//! registry does not know survive a change untouched. The TUI's own
//! `save_client_toml` re-serialises and takes the comments with it; this one
//! does not.
//!
//! The diff is computed from the two texts instead of from the document, and
//! that is on purpose: the person is shown the lines a text editor would show
//! them, not a description of the edit.

use toml_edit::{DocumentMut, Item, Table, Value};

/// How many lines a preview may carry. The card is a question, and a question
/// taller than a screen is not read; a change of one setting is one or two.
pub(crate) const MAX_PREVIEW_LINES: usize = blazer_common::config_change::MAX_PREVIEW_LINES;

/// The text of `text` with `key` set to `value`, or with the key removed when
/// `value` is `None`.
///
/// Every intermediate table the path needs is created, and a segment that is
/// already there and is *not* a table is refused: writing `ui.theme` into a
/// file that says `ui = 3` would silently throw the number away, and a file the
/// person wrote is not ours to guess about.
pub(crate) fn set_key(
    text: &str,
    key: &str,
    value: Option<&serde_json::Value>,
) -> Result<String, String> {
    let mut doc: DocumentMut = text.parse().map_err(|error: toml_edit::TomlError| {
        // The sentence the desk passes on: the key, and the truth that
        // nothing was written.
        format!("`{key}` was not written: the file does not parse ({error}). Nothing was changed.")
    })?;
    let segments: Vec<&str> = key.split('.').filter(|part| !part.is_empty()).collect();
    let Some((leaf, parents)) = segments.split_last() else {
        return Err(format!("`{key}` is not a key: it has no segments."));
    };

    let mut table = doc.as_table_mut();
    for (index, segment) in parents.iter().enumerate() {
        let path = segments[..=index].join(".");
        if !table.contains_key(segment) {
            // Implicit, so a table with nothing but subtables does not print an
            // empty `[ui]` header of its own.
            let mut created = Table::new();
            created.set_implicit(true);
            table.insert(segment, Item::Table(created));
        }
        let item = table.get_mut(segment).expect("the table was just inserted");
        if matches!(item, Item::Value(Value::InlineTable(_))) {
            // `ui = { theme = "latte" }` is a table written the other way. It
            // becomes a regular one, which is how the rest of the file reads.
            let taken = std::mem::take(item);
            match taken.into_table() {
                Ok(regular) => *item = Item::Table(regular),
                Err(other) => *item = other,
            }
        }
        table = match item {
            Item::Table(child) => child,
            other => {
                return Err(format!(
                    "`{key}` was not written: `{path}` holds {} instead of a table in this \
                     file. Nothing was changed.",
                    other.type_name()
                ));
            }
        };
    }

    match value {
        Some(value) => {
            if matches!(
                table.get(leaf),
                Some(Item::Table(_)) | Some(Item::ArrayOfTables(_))
            ) {
                return Err(format!(
                    "`{key}` was not written: `{key}` is a table in this file, not a value. \
                     Nothing was changed."
                ));
            }
            table.insert(leaf, Item::Value(item_value(value)?));
        }
        None => {
            table.remove(leaf);
        }
    }
    Ok(doc.to_string())
}

/// One JSON value as the TOML value the reader will find.
///
/// The kinds the registry allows are four — a bool, a whole number, a string
/// and nothing — so anything else is refused instead of guessed: a float or an
/// array written where the application reads a string is a file that no longer
/// loads.
fn item_value(value: &serde_json::Value) -> Result<Value, String> {
    match value {
        serde_json::Value::Bool(flag) => Ok(Value::from(*flag)),
        serde_json::Value::Number(number) => match number.as_i64() {
            Some(number) => Ok(Value::from(number)),
            None => Err(format!(
                "`{number}` is not a whole number. Nothing was changed."
            )),
        },
        serde_json::Value::String(text) => Ok(Value::from(text.as_str())),
        other => Err(format!(
            "`{other}` is not a value a setting can hold. Nothing was changed."
        )),
    }
}

/// The lines that differ between two texts, at most [`MAX_PREVIEW_LINES`],
/// each with its own marker.
///
/// Only the window that changed is emitted (a common prefix and a common
/// suffix are dropped), which is what keeps a one-key change to one or two
/// lines even in a 400-line file.
pub(crate) fn diff_lines(before: &str, after: &str) -> Vec<String> {
    let before: Vec<&str> = before.lines().collect();
    let after: Vec<&str> = after.lines().collect();
    // The window that changed: everything the two texts share at the top and at
    // the bottom is dropped unread.
    let mut prefix = 0;
    while prefix < before.len() && prefix < after.len() && before[prefix] == after[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < before.len().saturating_sub(prefix)
        && suffix < after.len().saturating_sub(prefix)
        && before[before.len() - 1 - suffix] == after[after.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut lines = Vec::new();
    for line in &before[prefix..before.len() - suffix] {
        lines.push(format!("-{line}"));
    }
    for line in &after[prefix..after.len() - suffix] {
        lines.push(format!("+{line}"));
    }
    lines.truncate(MAX_PREVIEW_LINES);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The file a person actually has: comments that say why, a table the
    /// registry has never heard of, and the key that is about to change.
    const FILE: &str = r#"# mi configuración, no la toques sin querer
[connection]
mode = "direct"
provider = "custom"
# el endpoint de casa
base_url = "http://localhost:11434/v1"

[ui]
theme = "default"   # el de siempre
lang = "es"

[ui.bar]
spend = true

[mi.tabla]
lo_que_sea = 42
"#;

    fn set(text: &str, key: &str, value: serde_json::Value) -> String {
        set_key(text, key, Some(&value)).expect("a well-formed file takes the change")
    }

    /// The reason `toml_edit` is here at all: a save must not cost the person
    /// their comments, and must not delete a table Blazer has never heard of.
    #[test]
    fn comments_and_unknown_keys_survive_one_key_being_set() {
        let after = set(FILE, "ui.theme", json!("latte"));

        assert!(after.contains("theme = \"latte\""), "{after}");
        assert!(
            after.contains("# mi configuración, no la toques sin querer"),
            "the header comment was eaten:\n{after}"
        );
        assert!(
            after.contains("# el endpoint de casa"),
            "a comment inside [connection] was eaten:\n{after}"
        );
        assert!(
            after.contains("[mi.tabla]") && after.contains("lo_que_sea = 42"),
            "a table the registry does not know was dropped:\n{after}"
        );
        assert!(
            after.contains("base_url = \"http://localhost:11434/v1\""),
            "{after}"
        );
        // And exactly one line differs: what the card paints is this diff.
        assert_eq!(
            diff_lines(FILE, &after),
            vec![
                "-theme = \"default\"   # el de siempre".to_string(),
                "+theme = \"latte\"".to_string(),
            ]
        );
    }

    /// A key the file does not mention yet: the table appears where it belongs
    /// (or is reused if it is already there), and nothing else moves.
    #[test]
    fn a_missing_key_is_added_inside_its_own_table() {
        let after = set(FILE, "notify.desktop", json!(true));
        assert!(after.contains("[notify]"), "{after}");
        assert!(after.contains("desktop = true"), "{after}");
        assert!(after.contains("theme = \"default\""), "{after}");
        assert!(after.contains("[mi.tabla]"), "{after}");

        // A deeper table that already exists keeps its shape: `[ui.bar]` is
        // reused instead of a second `ui.bar` being invented elsewhere.
        let after = set(FILE, "ui.bar.branch", json!(false));
        assert_eq!(after.matches("[ui.bar]").count(), 1, "{after}");
        assert!(after.contains("branch = false"), "{after}");
        assert!(after.contains("spend = true"), "{after}");
    }

    /// `null` forgets the key: the line goes and the table stays, because the
    /// other keys in it are not the ones being changed.
    #[test]
    fn removing_a_key_leaves_its_table_and_the_rest_alone() {
        let after = set_key(FILE, "ui.lang", None).expect("removing is a change");
        assert!(!after.contains("lang = \"es\""), "{after}");
        assert!(after.contains("theme = \"default\""), "{after}");
        assert!(after.contains("[ui.bar]"), "{after}");
        assert!(after.contains("# mi configuración"), "{after}");
    }

    /// The preview is the change and only the change: a common prefix and a
    /// common suffix are dropped, so a big file is still a short card.
    #[test]
    fn the_diff_is_the_window_that_changed() {
        let before = "a\nb\nc\nd\n";
        let after = "a\nb\nCAMBIADO\nd\n";
        assert_eq!(
            diff_lines(before, after),
            vec!["-c".to_string(), "+CAMBIADO".to_string()]
        );

        // An added line at the end, and a capped list.
        assert_eq!(
            diff_lines("a\n", "a\nb\n"),
            vec!["+b".to_string()],
            "an addition is a `+` with nothing to take away"
        );
        let long = (0..40)
            .map(|n| format!("linea-{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let capped = diff_lines("", &long);
        assert_eq!(capped.len(), MAX_PREVIEW_LINES, "{capped:?}");
        assert!(
            capped.iter().all(|line| line.starts_with('+')),
            "{capped:?}"
        );
    }

    /// An editor's half-written file and a path that runs into a value are
    /// both refused, and the sentence names the key: the desk turns this into
    /// the model's answer and writes nothing.
    #[test]
    fn what_cannot_be_written_is_refused_with_the_key_in_the_sentence() {
        let error = set_key("[ui\ntheme = \"latte\"\n", "ui.theme", Some(&json!("nord")))
            .expect_err("a file that does not parse is not rewritten");
        assert!(error.contains("does not parse"), "{error}");

        let error = set_key("ui = 3\n", "ui.theme", Some(&json!("nord")))
            .expect_err("`ui` is a number, not a table");
        assert!(error.contains("ui.theme"), "{error}");
        assert!(error.contains("ui"), "{error}");
    }

    /// The item of a value is the value a real reader reads back: a switch is a
    /// bool, a window is an integer, a name is a string.
    #[test]
    fn the_value_is_written_in_the_type_the_reader_expects() {
        let after = set(FILE, "connection.model_context_sizes.qwen4", json!(32768));
        let parsed: toml::Value = toml::from_str(&after).expect("still a TOML file");
        assert_eq!(
            parsed
                .get("connection")
                .and_then(|c| c.get("model_context_sizes"))
                .and_then(|t| t.get("qwen4"))
                .and_then(|v| v.as_integer()),
            Some(32768),
            "{after}"
        );
    }
}
