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
}
