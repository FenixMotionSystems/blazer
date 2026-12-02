//! The configuration draft the config designer fills, kept beside its session.
//!
//! It is the same shape the agent designer's draft has (DA2): a file next to the
//! session, written by a tool that runs on the server, read back by the panel as
//! a diff. What changes is what it holds — one entry for `providers.json` or one
//! family for `generation-models.json` — and how it is judged: not with a
//! catalogue of names but with the **same strict reader Blazer loads those files
//! with**, run against a copy of the real file.
//!
//! Nothing here writes `providers.json` or `generation-models.json`. Saving is
//! the person's button, and it lives in the server (`POST …/apply`).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// Which file the draft would change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Provider,
    GenerationModel,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::GenerationModel => "generation_model",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "provider" | "providers" => Some(Self::Provider),
            "generation_model" | "generation-model" | "generation" | "model" => {
                Some(Self::GenerationModel)
            }
            _ => None,
        }
    }

    /// The file this kind lives in, as the person knows it.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Provider => "providers.json",
            Self::GenerationModel => "generation-models.json",
        }
    }
}

/// One change, as the panel and the designer both see it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub kind: Option<Kind>,
    /// The entry that would be written, exactly as the file spells it.
    pub entry: Option<Value>,
    /// What the strict reader said. Empty means the draft would load.
    pub problems: Vec<String>,
    /// Its name in the file: the provider id or the family id.
    pub target: Option<String>,
    /// Whether this family was read from fal's own schemas (`import_fal_model`).
    /// The save uses it: a fal import is written by the importer, which also
    /// leaves the schemas beside the JSON, so the model offers its qualities.
    pub fal_import: bool,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.kind.is_none() && self.entry.is_none() && self.target.is_none()
    }

    /// Whether saving it would write something Blazer can read back. The
    /// button in the panel is disabled until this is true, and `apply`
    /// re-checks it: a draft that stopped validating can never be saved.
    pub fn is_valid(&self) -> bool {
        self.kind.is_some() && self.entry.is_some() && self.problems.is_empty()
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        if let Some(kind) = self.kind {
            map.insert("kind".into(), Value::String(kind.as_str().into()));
            map.insert("file".into(), Value::String(kind.file_name().into()));
        }
        if let Some(entry) = &self.entry {
            map.insert("entry".into(), entry.clone());
        }
        if let Some(target) = &self.target {
            map.insert("target".into(), Value::String(target.clone()));
        }
        if self.fal_import {
            map.insert("fal_import".into(), Value::Bool(true));
        }
        map.insert(
            "problems".into(),
            Value::Array(self.problems.iter().cloned().map(Value::String).collect()),
        );
        map.insert("valid".into(), Value::Bool(self.is_valid()));
        Value::Object(map)
    }

    /// Read back what was stored. A kind this build does not know is a draft it
    /// cannot check, so the whole thing reads as empty instead of half-true.
    pub fn from_json(value: &Value) -> Self {
        let kind = value
            .get("kind")
            .and_then(Value::as_str)
            .and_then(Kind::parse);
        if kind.is_none() && value.get("entry").is_some() {
            return Self::default();
        }
        Self {
            kind,
            entry: value.get("entry").cloned().filter(|entry| entry.is_object()),
            problems: value
                .get("problems")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            target: value
                .get("target")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|target| !target.is_empty())
                .map(str::to_string),
            fal_import: value
                .get("fal_import")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }
}

/// One line of the diff: the field, what the file has now, what the draft says.
///
/// `before` is `None` for a brand-new entry, which is how the panel tells «this
/// is new» from «this field changed». A field the draft sets to nothing is
/// `after: None`, so erasing is visible too.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldDiff {
    pub field: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl FieldDiff {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "field": self.field,
            "before": self.before,
            "after": self.after,
        })
    }
}

/// A value as the diff paints it: text as it stands, lists as a sorted set of
/// names (the order a model wrote them in is not a change), objects compactly.
fn as_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if value.is_null() {
        return None;
    }
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Array(items) => {
            let mut names: Vec<String> = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect();
            names.sort();
            names.dedup();
            (!names.is_empty()).then(|| names.join(", "))
        }
        Value::Object(_) => Some(value.to_string()),
        other => Some(other.to_string()),
    }
}

/// What changed between the entry the file has and the one the draft proposes.
///
/// A brand-new entry answers every field the draft sets, `before: None`. An
/// entry that would come out identical answers nothing at all, and the tool
/// says so instead of congratulating the model: re-proposing the same thing is
/// the one call that must not look like progress.
pub fn diff_entry(before: Option<&Value>, after: &Value) -> Vec<FieldDiff> {
    let Some(entry) = after.as_object() else {
        return Vec::new();
    };
    let stored = before.and_then(Value::as_object);
    let mut fields: Vec<String> = entry.keys().cloned().collect();
    if let Some(stored) = stored {
        for key in stored.keys() {
            if !fields.iter().any(|field| field == key) {
                fields.push(key.clone());
            }
        }
    }
    fields.sort();
    let mut out = Vec::new();
    for field in fields {
        let before_text = as_text(stored.and_then(|stored| stored.get(&field)));
        let after_text = as_text(entry.get(&field));
        if before_text == after_text {
            continue;
        }
        out.push(FieldDiff {
            field,
            before: before_text,
            after: after_text,
        });
    }
    out
}

/// `diff_entry` as the model reads it: one line per field, and what a new entry
/// means spelled out.
pub fn diff_text(before: Option<&Value>, after: &Value) -> String {
    let rows = diff_entry(before, after);
    if rows.is_empty() {
        return "Nothing changes: the draft says exactly what the file already has.".to_string();
    }
    let new_entry = before.is_none();
    let mut text = if new_entry {
        String::from("New entry. The diff the person sees:\n")
    } else {
        String::from("Changes against what the file has now:\n")
    };
    for row in rows {
        let before = row.before.unwrap_or_else(|| "—".to_string());
        let after = row.after.unwrap_or_else(|| "—".to_string());
        text.push_str(&format!("- {}: {before} → {after}\n", row.field));
    }
    text
}

/// Where one config-designer session's draft lives: a file beside the session,
/// like the agent designer's, so it is deleted with it.
pub fn draft_path(sessions_dir: &Path, session_id: &str) -> PathBuf {
    crate::session_state_dir(sessions_dir, session_id).join("config_draft.json")
}

pub fn load(sessions_dir: &Path, session_id: &str) -> Draft {
    let path = draft_path(sessions_dir, session_id);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Draft::default();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => Draft::from_json(&value),
        // A half-written file (the server died mid-save) must not take the
        // designer down with it: the draft is the cheapest thing to lose.
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "unreadable config draft ignored");
            Draft::default()
        }
    }
}

/// Write it back, beside the target and renamed: a reader sees the old draft or
/// the new one, never half of either.
pub fn save(sessions_dir: &Path, session_id: &str, draft: &Draft) -> anyhow::Result<()> {
    let path = draft_path(sessions_dir, session_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(&draft.to_json())?;
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, &path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "blazer-config-draft-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn provider(id: &str, url: &str, models: &[&str]) -> Value {
        json!({
            "id": id,
            "label": "Mistral",
            "base_url": url,
            "provider": "openai_compat",
            "source": "cloud",
            "models": models,
            "api_key_env": "MISTRAL_API_KEY",
        })
    }

    /// A saved draft comes back whole: the panel reloads, the next turn reads
    /// the same copy. Same half the agent designer had to learn in DA2 (P17).
    #[test]
    fn a_saved_draft_comes_back_whole() {
        let dir = temp_dir("roundtrip");
        let draft = Draft {
            kind: Some(Kind::Provider),
            entry: Some(provider("mistral", "https://api.mistral.ai/v1", &["a", "b"])),
            problems: vec![],
            target: Some("mistral".into()),
            fal_import: false,
        };
        save(&dir, "s1", &draft).unwrap();
        let back = load(&dir, "s1");
        assert_eq!(back, draft);
        assert!(back.is_valid(), "{back:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A session nobody wrote for is an empty draft, not an error.
    #[test]
    fn a_session_without_a_draft_reads_as_an_empty_one() {
        let dir = temp_dir("missing");
        let draft = load(&dir, "never-written");
        assert!(draft.is_empty(), "{draft:?}");
        assert!(!draft.is_valid());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A new entry is shown field by field, and the fields that would be added
    /// say «—» before them: the panel needs that to paint a diff of something
    /// that does not exist yet.
    #[test]
    fn a_brand_new_entry_diffs_every_field_it_sets() {
        let entry = provider("mistral", "https://api.mistral.ai/v1", &["b", "a"]);
        let rows = diff_entry(None, &entry);
        let fields: Vec<&str> = rows.iter().map(|row| row.field.as_str()).collect();
        assert!(fields.contains(&"base_url"), "{fields:?}");
        assert!(fields.contains(&"models"), "{fields:?}");
        let models = rows.iter().find(|row| row.field == "models").unwrap();
        assert_eq!(models.before, None, "nothing was there");
        assert_eq!(models.after.as_deref(), Some("a, b"), "a list as a set");
        let text = diff_text(None, &entry);
        assert!(text.contains("New entry"), "{text}");
    }

    /// An entry that only moves its base URL answers one line, not six: a diff
    /// that repeats what did not change is a diff nobody reads.
    #[test]
    fn a_changed_entry_diffs_only_what_moved() {
        let before = provider("mistral", "https://old.example/v1", &["a", "b"]);
        let after = provider("mistral", "https://api.mistral.ai/v1", &["b", "a"]);
        let rows = diff_entry(Some(&before), &after);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].field, "base_url");
        assert_eq!(rows[0].before.as_deref(), Some("https://old.example/v1"));
        assert_eq!(rows[0].after.as_deref(), Some("https://api.mistral.ai/v1"));
    }

    /// Re-proposing the same thing says so. The agent designer learned this the
    /// hard way: an answer that reads like success makes the model call again.
    #[test]
    fn an_identical_entry_says_nothing_changes() {
        let entry = provider("mistral", "https://api.mistral.ai/v1", &["a"]);
        assert!(diff_entry(Some(&entry), &entry).is_empty());
        assert!(diff_text(Some(&entry), &entry).contains("Nothing changes"));
    }

    /// A field the draft takes away is in the diff, with the value it had.
    #[test]
    fn a_field_the_draft_drops_is_in_the_diff() {
        let before = provider("mistral", "https://api.mistral.ai/v1", &["a"]);
        let mut after = before.clone();
        after.as_object_mut().unwrap().remove("api_key_env");
        let rows = diff_entry(Some(&before), &after);
        let key = rows
            .iter()
            .find(|row| row.field == "api_key_env")
            .expect("the field the draft dropped");
        assert_eq!(key.after, None);
        assert_eq!(key.before.as_deref(), Some("MISTRAL_API_KEY"));
    }

    /// The panel decides whether «Guardar» is enabled by reading `valid`. A
    /// draft with a problem must be invalid even when it carries an entry.
    #[test]
    fn a_draft_with_a_problem_is_not_valid() {
        let draft = Draft {
            kind: Some(Kind::Provider),
            entry: Some(provider("mistral", "not a url", &[])),
            problems: vec!["`base_url` is not a URL".into()],
            target: Some("mistral".into()),
            fal_import: false,
        };
        assert!(!draft.is_valid());
        assert_eq!(draft.to_json()["valid"], json!(false));
        assert_eq!(draft.to_json()["file"], json!("providers.json"));
    }

    /// A kind this build does not know cannot be checked, so the whole draft
    /// reads as empty rather than as a change somebody might save.
    #[test]
    fn a_draft_of_an_unknown_kind_reads_as_empty() {
        let draft = Draft::from_json(&json!({
            "kind": "hook",
            "entry": {"id": "x"},
            "problems": [],
            "target": "x",
        }));
        assert!(draft.is_empty(), "{draft:?}");
        assert!(!draft.is_valid());
    }
}
