//! One change to one of Blazer's own settings, and the two things a surface
//! says about it: what it would look like, and what it looked like once saved.
//!
//! Three types, no logic: they are the words the tool (`set_config`) and the
//! desk of each surface pass to each other, and they travel in the wire
//! protocol, so they cannot live in `blazer-core` (the server's message enum
//! is here). Keeping the vocabulary in one place is what lets the TUI's desk
//! and the server's (lote 135d) answer with the same shape.
//!
//! Why the preview is a diff and not the whole file: the card that asks the
//! person for permission paints it, and a 400-line `client.toml` in a question
//! is a question nobody reads. The writer still re-reads and re-validates the
//! whole file before renaming — the diff is for the eyes, not for the save.

use serde::{Deserialize, Serialize};

/// One key of the registry, and what the person wants it to say.
///
/// `value: None` is «forget this key»: the writer removes the line instead of
/// setting it, which is how a person undoes an override and gets the built-in
/// default back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// The concrete key, holes filled: `ui.theme`, `recap.model`.
    pub key: String,
    /// The new value, or `None` to remove the key.
    pub value: Option<serde_json::Value>,
}

/// What a change would look like: the file, and the lines that differ.
///
/// `lines` carries its own markers (`-`, `+`, or a space for context), so a
/// surface paints them as they come and never has to diff anything itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    /// The file as the person would type it: an absolute path for the TUI's
    /// `client.toml`, a name for the server's stores.
    pub file: String,
    /// At most [`MAX_PREVIEW_LINES`] lines, in file order.
    pub lines: Vec<String>,
}

impl Preview {
    /// Nothing to show, which is what a surface paints for every tool that is
    /// not `set_config`.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// A change that was written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    pub key: String,
    /// The value as it was saved; `None` when the key was removed.
    pub value: Option<serde_json::Value>,
    pub file: String,
}

/// How many lines of a change the preview may carry.
///
/// A card is a question, and a question longer than a screen is not read. A
/// change of one setting is one or two lines; the twenty-line ceiling is for
/// the case that reflows a whole table (setting a value whose old one was
/// spelled across several lines).
pub const MAX_PREVIEW_LINES: usize = 12;

/// The lines that differ between two texts, each with its marker: `-` for a
/// line that goes, `+` for a line that comes.
///
/// One implementation for every desk, because the card paints the same thing
/// whoever wrote it: the TUI's `client.toml` (lote 135c) and the server's
/// `providers.json`, stores and `mcp.json` (lote 135d). It is a window, not a
/// diff algorithm: everything the two texts share at the top and at the bottom
/// is dropped unread, and what is left is the change — which for one setting is
/// the one line that moved.
pub fn diff_lines(before: &str, after: &str) -> Vec<String> {
    let before: Vec<&str> = before.lines().collect();
    let after: Vec<&str> = after.lines().collect();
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

    /// The card says «nothing to show» for every tool that is not this one, so
    /// an empty preview has to be the default.
    #[test]
    fn an_empty_preview_is_the_default() {
        assert!(Preview::default().is_empty());
        assert!(
            !Preview {
                file: "client.toml".into(),
                lines: vec!["-theme = \"default\"".into()],
            }
            .is_empty()
        );
    }

    /// The three types travel in two wire protocols (the TUI's and the
    /// server's), so a change has to survive a round trip with its null.
    #[test]
    fn a_change_with_no_value_survives_the_wire() {
        let change = Change {
            key: "recap.model".into(),
            value: None,
        };
        let text = serde_json::to_string(&change).expect("serialises");
        let back: Change = serde_json::from_str(&text).expect("round trips");
        assert_eq!(
            back, change,
            "«remove this key» must not read as «set it to null»"
        );
    }

    /// The diff is the window between two texts: what they share at the top and
    /// at the bottom is dropped, what moved is marked. One setting is one pair
    /// of lines, and a change of nothing is no lines at all.
    #[test]
    fn the_diff_is_the_window_that_moved() {
        let before = "{\n  \"theme\": \"default\",\n  \"lang\": \"es\"\n}";
        let after = "{\n  \"theme\": \"latte\",\n  \"lang\": \"es\"\n}";
        assert_eq!(
            diff_lines(before, after),
            vec!["-  \"theme\": \"default\",", "+  \"theme\": \"latte\","]
        );
        assert!(
            diff_lines(before, before).is_empty(),
            "a change that changes nothing paints nothing"
        );
        assert_eq!(
            diff_lines("", "{\n  \"a\": 1\n}"),
            vec!["+{", "+  \"a\": 1", "+}"],
            "a block that did not exist is all new lines"
        );
    }

    /// A card is a question, not a file: whatever the change, the preview stops
    /// at the ceiling instead of filling the screen.
    #[test]
    fn a_long_change_stops_at_the_ceiling() {
        let before: String = (0..40).map(|i| format!("fila {i}\n")).collect();
        let after: String = (0..40).map(|i| format!("otra {i}\n")).collect();
        assert_eq!(diff_lines(&before, &after).len(), MAX_PREVIEW_LINES);
    }
}
