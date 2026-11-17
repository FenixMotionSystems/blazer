//! Config I/O for `/agents` modal.
//!
//! Reads and writes `[agents.<name>]` sections in the blazer-server config
//! TOML, preserving comments and formatting via `toml_edit::DocumentMut`.
//!
//! Path resolution matches `blazer-server::Config::find_config_file`:
//!   1. CWD walk for `blazer-server.toml`
//!   2. Fallback `~/.blazer/config.toml`
//! When no file exists, we materialise the fallback path on first write.

use std::path::{Path, PathBuf};
use toml_edit::{value, DocumentMut, Item, Table};
use unicode_normalization::UnicodeNormalization;

/// Summary of a profile shown in the list modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileEntry {
    /// The TOML section key — what every action (edit/delete/spawn) uses.
    pub name: String,
    /// What the person wrote when creating the profile. Older profiles have
    /// none, and then the identifier is the name.
    pub display_name: Option<String>,
    pub base: String,
    pub provider: Option<String>,
    /// Pins a specific model within `provider` (V3). None = that provider's
    /// default model.
    pub model: Option<String>,
    pub description: Option<String>,
}

impl ProfileEntry {
    /// The name to show: what the person typed, else the identifier.
    pub fn display(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }
}


/// Fields gathered from the create/edit form before writing. Also used to
/// carry the full record read back off disk when opening the editor
/// (`load_profile_full`), since `ProfileEntry` omits `system_prompt`/
/// `max_iterations` (not needed for the list view).
#[derive(Clone, Debug, Default)]
pub struct NewProfile {
    /// Identifier: the TOML section key (`barato-multiusos`).
    pub name: String,
    /// The name as the person wrote it (`Barato Multiusos`). None on disk
    /// means "the identifier was the name", as every pre-existing profile.
    pub display_name: Option<String>,
    pub base: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub description: Option<String>,
    pub system_prompt: Option<String>,
    pub max_iterations: Option<usize>,
    /// `low` / `medium` / `high` / `max`, or whatever the provider accepts.
    /// The reason to define two profiles on the same model is usually this
    /// one field, so an editor that could not set it left the interesting
    /// half of a profile to hand-editing.
    pub reasoning_effort: Option<String>,
}

#[derive(Debug)]
pub enum AgentsConfigError {
    Io(std::io::Error),
    Parse(String),
    Validation(String),
    NotFound(String),
}

impl std::fmt::Display for AgentsConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {}", e),
            Self::Parse(e) => write!(f, "parse error: {}", e),
            Self::Validation(e) => write!(f, "validation error: {}", e),
            Self::NotFound(s) => write!(f, "not found: {}", s),
        }
    }
}

impl std::error::Error for AgentsConfigError {}

impl From<std::io::Error> for AgentsConfigError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Resolve the blazer-server config path. Mirrors the cwd-walk + global
/// fallback used by `blazer-server::Config::find_config_file`. When no
/// file currently exists, returns the global fallback path so callers
/// can use it as the write destination.
pub fn config_path() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        let mut dir: &Path = &cwd;
        loop {
            let candidate = dir.join("blazer-server.toml");
            if candidate.exists() {
                return candidate;
            }
            match dir.parent() {
                Some(p) => dir = p,
                None => break,
            }
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".blazer").join("config.toml")
}

/// Names that may not be used for new profiles because they would collide
/// with builtin agent types. Kept as a free-function so tests can call it
/// without needing access to `blazer_core`.
pub fn builtin_agent_names() -> Vec<String> {
    blazer_core::builtin_agent_definitions()
        .keys()
        .cloned()
        .collect()
}

/// Why a proposed profile identifier is not usable. Kept as data (not a
/// preformatted message) so the TUI can say it in the user's language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameProblem {
    Empty,
    Format,
    Builtin,
    Exists,
}

/// Turn what the person typed into the identifier that names the TOML
/// section: lowercase, accents folded, every run of anything else collapsed
/// to one dash, no leading/trailing dash, capped at 80 characters.
///
/// An empty result means the name carried no letters or digits at all — the
/// caller reports that rather than inventing a name.
pub fn profile_identifier(name: &str) -> String {
    let folded: String = name
        .trim()
        .nfd()
        .filter(|ch| !unicode_normalization::char::is_combining_mark(*ch))
        .flat_map(char::to_lowercase)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let slug = folded
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    slug.chars().take(80).collect()
}

/// The first reason `name` cannot be used as a profile identifier.
pub fn profile_name_problem(name: &str, existing: &[String]) -> Option<NameProblem> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Some(NameProblem::Empty);
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Some(NameProblem::Format);
    }
    if builtin_agent_names().iter().any(|n| n == trimmed) {
        return Some(NameProblem::Builtin);
    }
    if existing.iter().any(|n| n == trimmed) {
        return Some(NameProblem::Exists);
    }
    None
}

/// Validate a profile name. Must be:
///   * non-empty
///   * alphanumeric or `_`/`-`
///   * not collide with a builtin agent name
///   * not collide with an existing profile in `existing`
pub fn validate_profile_name(name: &str, existing: &[String]) -> Result<(), AgentsConfigError> {
    let trimmed = name.trim();
    match profile_name_problem(trimmed, existing) {
        None => Ok(()),
        Some(NameProblem::Empty) => Err(AgentsConfigError::Validation(
            "Name must not be empty".into(),
        )),
        Some(NameProblem::Format) => Err(AgentsConfigError::Validation(format!(
            "Name '{}' must be alphanumeric (underscore/hyphen allowed)",
            trimmed
        ))),
        Some(NameProblem::Builtin) => Err(AgentsConfigError::Validation(format!(
            "Name '{}' collides with a builtin agent type",
            trimmed
        ))),
        Some(NameProblem::Exists) => Err(AgentsConfigError::Validation(format!(
            "Profile '{}' already exists",
            trimmed
        ))),
    }
}

/// Same rules as [`validate_profile_name`], but for the profile editor: the
/// profile being edited keeps its own name out of the collision check, so
/// saving without renaming doesn't trip "already exists" against itself.
pub fn validate_profile_name_allow_existing(
    name: &str,
    existing: &[String],
    editing_name: &str,
) -> Result<(), AgentsConfigError> {
    let filtered: Vec<String> = existing
        .iter()
        .filter(|n| n.as_str() != editing_name)
        .cloned()
        .collect();
    validate_profile_name(name, &filtered)
}

pub fn validate_base(base: &str) -> Result<(), AgentsConfigError> {
    if base.trim().is_empty() {
        return Err(AgentsConfigError::Validation("Base is required".into()));
    }
    if !builtin_agent_names().iter().any(|n| n == base) {
        return Err(AgentsConfigError::Validation(format!(
            "Base '{}' is not a builtin agent type",
            base
        )));
    }
    Ok(())
}

/// Parse a config TOML string and return all `[agents.<name>]` profiles.
pub fn parse_profiles_from_str(text: &str) -> Result<Vec<ProfileEntry>, AgentsConfigError> {
    let doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| AgentsConfigError::Parse(e.to_string()))?;
    Ok(profiles_from_doc(&doc))
}

fn profiles_from_doc(doc: &DocumentMut) -> Vec<ProfileEntry> {
    let mut out = Vec::new();
    let agents = match doc.get("agents") {
        Some(Item::Table(t)) => t,
        _ => return out,
    };
    for (name, item) in agents.iter() {
        let table = match item {
            Item::Table(t) => t,
            Item::Value(toml_edit::Value::InlineTable(_)) => {
                // Inline tables — convert to Table for uniform access
                continue;
            }
            _ => continue,
        };
        let base = table
            .get("base")
            .and_then(|i| i.as_str())
            .unwrap_or("")
            .to_string();
        let provider = table
            .get("provider")
            .and_then(|i| i.as_str())
            .map(|s| s.to_string());
        let model = table
            .get("model")
            .and_then(|i| i.as_str())
            .map(|s| s.to_string());
        let description = table
            .get("description")
            .and_then(|i| i.as_str())
            .map(|s| s.to_string());
        let display_name = table
            .get("name")
            .and_then(|i| i.as_str())
            .map(|s| s.to_string());
        out.push(ProfileEntry {
            name: name.to_string(),
            display_name,
            base,
            provider,
            model,
            description,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn load_profiles_from_path(path: &Path) -> Result<Vec<ProfileEntry>, AgentsConfigError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(path)?;
    parse_profiles_from_str(&text)
}

/// Load the full record for a single profile — including `system_prompt`/
/// `max_iterations`, which `ProfileEntry` omits since the list view doesn't
/// need them. Used to prefill the in-TUI editor.
pub fn load_profile_full(path: &Path, name: &str) -> Result<NewProfile, AgentsConfigError> {
    if !path.exists() {
        return Err(AgentsConfigError::NotFound(format!(
            "config file does not exist: {}",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)?;
    let doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| AgentsConfigError::Parse(e.to_string()))?;
    let agents = match doc.get("agents") {
        Some(Item::Table(t)) => t,
        _ => {
            return Err(AgentsConfigError::NotFound(format!(
                "profile '{}' not found",
                name
            )))
        }
    };
    let table = match agents.get(name) {
        Some(Item::Table(t)) => t,
        _ => {
            return Err(AgentsConfigError::NotFound(format!(
                "profile '{}' not found",
                name
            )))
        }
    };
    let base = table
        .get("base")
        .and_then(|i| i.as_str())
        .unwrap_or("")
        .to_string();
    let provider = table
        .get("provider")
        .and_then(|i| i.as_str())
        .map(|s| s.to_string());
    let model = table
        .get("model")
        .and_then(|i| i.as_str())
        .map(|s| s.to_string());
    let description = table
        .get("description")
        .and_then(|i| i.as_str())
        .map(|s| s.to_string());
    let display_name = table
        .get("name")
        .and_then(|i| i.as_str())
        .map(|s| s.to_string());
    let system_prompt = table
        .get("system_prompt")
        .and_then(|i| i.as_str())
        .map(|s| s.to_string());
    let max_iterations = table
        .get("max_iterations")
        .and_then(|i| i.as_integer())
        .map(|n| n as usize);
    let reasoning_effort = table
        .get("reasoning_effort")
        .and_then(|i| i.as_str())
        .map(|s| s.to_string());
    Ok(NewProfile {
        name: name.to_string(),
        display_name,
        base,
        provider,
        model,
        description,
        system_prompt,
        max_iterations,
        reasoning_effort,
    })
}

/// Build the `[agents.<name>]` table contents shared by `append_profile_to_path`
/// and `update_profile_in_path`.
fn build_profile_table(profile: &NewProfile) -> Table {
    let mut profile_table = Table::new();
    profile_table.insert("base", value(profile.base.clone()));
    if let Some(display) = profile.display_name.as_ref() {
        if !display.trim().is_empty() && display.trim() != profile.name {
            profile_table.insert("name", value(display.trim().to_string()));
        }
    }
    if let Some(provider) = profile.provider.as_ref() {
        if !provider.trim().is_empty() {
            profile_table.insert("provider", value(provider.clone()));
        }
    }
    if let Some(model) = profile.model.as_ref() {
        if !model.trim().is_empty() {
            profile_table.insert("model", value(model.clone()));
        }
    }
    if let Some(desc) = profile.description.as_ref() {
        if !desc.trim().is_empty() {
            profile_table.insert("description", value(desc.clone()));
        }
    }
    if let Some(sp) = profile.system_prompt.as_ref() {
        if !sp.trim().is_empty() {
            profile_table.insert("system_prompt", value(sp.clone()));
        }
    }
    if let Some(effort) = profile.reasoning_effort.as_ref() {
        if !effort.trim().is_empty() {
            profile_table.insert("reasoning_effort", value(effort.clone()));
        }
    }
    if let Some(mx) = profile.max_iterations {
        profile_table.insert("max_iterations", value(mx as i64));
    }
    profile_table
}

/// Write the editor's fields onto a profile table, leaving everything else
/// exactly as it was.
///
/// A field the editor models and the user cleared is REMOVED rather than left
/// behind: without that, a profile could never go back to inheriting a default
/// once it had been set once.
fn apply_profile_edits(table: &mut Table, profile: &NewProfile) {
    table.insert("base", value(profile.base.clone()));

    let mut set_or_clear = |key: &str, new_value: Option<&str>| match new_value
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        Some(text) => {
            table.insert(key, value(text.to_string()));
        }
        None => {
            table.remove(key);
        }
    };
    set_or_clear("provider", profile.provider.as_deref());
    set_or_clear("model", profile.model.as_deref());
    set_or_clear("description", profile.description.as_deref());
    set_or_clear("system_prompt", profile.system_prompt.as_deref());
    set_or_clear("reasoning_effort", profile.reasoning_effort.as_deref());

    // The display name is not optional in the same way as the fields above:
    // None means "the identifier is the name", so a cleared value has to be
    // removed rather than written as an empty string.
    match profile.display_name.as_deref().map(str::trim) {
        Some(display) if !display.is_empty() && display != profile.name => {
            table.insert("name", value(display.to_string()));
        }
        _ => {
            table.remove("name");
        }
    }

    match profile.max_iterations {
        Some(max) => {
            table.insert("max_iterations", value(max as i64));
        }
        None => {
            table.remove("max_iterations");
        }
    }
}

pub fn append_profile_to_path(path: &Path, profile: &NewProfile) -> Result<(), AgentsConfigError> {
    let existing_text = if path.exists() {
        std::fs::read_to_string(path)?
    } else {
        String::new()
    };

    let mut doc: DocumentMut = existing_text
        .parse()
        .map_err(|e: toml_edit::TomlError| AgentsConfigError::Parse(e.to_string()))?;

    // Validate against in-memory profiles
    let existing_names: Vec<String> = profiles_from_doc(&doc)
        .into_iter()
        .map(|p| p.name)
        .collect();
    validate_profile_name(&profile.name, &existing_names)?;
    validate_base(&profile.base)?;

    // Ensure the `agents` table exists, as a regular non-inline table.
    if !matches!(doc.get("agents"), Some(Item::Table(_))) {
        let mut t = Table::new();
        t.set_implicit(true);
        doc.insert("agents", Item::Table(t));
    }

    let agents = doc["agents"].as_table_mut().expect("agents table");
    agents.insert(&profile.name, Item::Table(build_profile_table(profile)));

    // Ensure parent directory exists.
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    write_atomic(path, &doc.to_string())?;
    Ok(())
}

/// Update an existing `[agents.<original_name>]` section in place. Used by the
/// `[e] edit` flow. `original_name` is excluded from the "already exists"
/// collision check so keeping the same name (the common case — the TUI editor
/// treats the name field as read-only) doesn't reject itself. If
/// `profile.name` differs from `original_name` the old section is removed and
/// a new one inserted (the editor doesn't currently expose renaming, but this
/// keeps the function correct if a caller ever does).
pub fn update_profile_in_path(
    path: &Path,
    original_name: &str,
    profile: &NewProfile,
) -> Result<(), AgentsConfigError> {
    if !path.exists() {
        return Err(AgentsConfigError::NotFound(format!(
            "config file does not exist: {}",
            path.display()
        )));
    }
    let existing_text = std::fs::read_to_string(path)?;
    let mut doc: DocumentMut = existing_text
        .parse()
        .map_err(|e: toml_edit::TomlError| AgentsConfigError::Parse(e.to_string()))?;

    let existing_names: Vec<String> = profiles_from_doc(&doc)
        .into_iter()
        .map(|p| p.name)
        .collect();
    if !existing_names.iter().any(|n| n == original_name) {
        return Err(AgentsConfigError::NotFound(format!(
            "profile '{}' not found",
            original_name
        )));
    }
    validate_profile_name_allow_existing(&profile.name, &existing_names, original_name)?;
    // The base this profile already has is always allowed: a base the binary
    // dropped since must not be rewritten on an unrelated edit. A base the
    // profile never had still has to be a builtin.
    let previous_base = profiles_from_doc(&doc)
        .into_iter()
        .find(|entry| entry.name == original_name)
        .map(|entry| entry.base);
    if previous_base.as_deref() != Some(profile.base.as_str()) {
        validate_base(&profile.base)?;
    }

    let agents = doc["agents"]
        .as_table_mut()
        .expect("agents table must exist: original_name was found in profiles_from_doc above");

    // Patch the existing table rather than replacing it. `NewProfile` models a
    // handful of fields; a real profile can carry generation settings, an
    // effort, comments — and rebuilding from the struct silently deleted every
    // one of them the moment somebody opened the profile to change its model.
    let mut table = match agents.remove(original_name) {
        Some(Item::Table(existing)) => existing,
        _ => Table::new(),
    };
    apply_profile_edits(&mut table, profile);
    agents.insert(&profile.name, Item::Table(table));

    write_atomic(path, &doc.to_string())?;
    Ok(())
}

/// Atomic write (tmp + rename): a crash mid-write must not truncate the agents
/// config and lose the user's profiles.
fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

pub fn remove_profile_from_path(path: &Path, name: &str) -> Result<(), AgentsConfigError> {
    if !path.exists() {
        return Err(AgentsConfigError::NotFound(format!(
            "config file does not exist: {}",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| AgentsConfigError::Parse(e.to_string()))?;
    let removed = match doc.get_mut("agents") {
        Some(Item::Table(t)) => t.remove(name).is_some(),
        _ => false,
    };
    if !removed {
        return Err(AgentsConfigError::NotFound(format!(
            "profile '{}' not found",
            name
        )));
    }
    write_atomic(path, &doc.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const SAMPLE_TOML: &str = r#"# top-level comment
[server]
host = "127.0.0.1"
port = 8080

# Agents section
[agents.oracle_deepseek]
base = "plan"
provider = "deepseek-v4-flash"
description = "Oracle on deepseek"

[agents.oracle_deepseek.generation]
temperature = 0.5

[agents.swarm_minimax]
base = "execute"
provider = "minimax"
"#;

    #[test]
    fn load_profiles_from_synthetic_config() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();

        let profiles = load_profiles_from_path(&path).unwrap();
        assert_eq!(profiles.len(), 2);
        // alphabetical
        assert_eq!(profiles[0].name, "oracle_deepseek");
        assert_eq!(profiles[0].base, "plan");
        assert_eq!(profiles[0].provider.as_deref(), Some("deepseek-v4-flash"));
        assert_eq!(profiles[1].name, "swarm_minimax");
        assert_eq!(profiles[1].base, "execute");
    }

    #[test]
    fn load_profiles_missing_file_returns_empty() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("does-not-exist.toml");
        let profiles = load_profiles_from_path(&path).unwrap();
        assert!(profiles.is_empty());
    }

    #[test]
    fn append_profile_preserves_existing_content() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();

        let new = NewProfile {
            name: "extra_explore".into(),
            display_name: None,
            base: "explore".into(),
            provider: Some("openrouter".into()),
            model: Some("anthropic/claude-sonnet-4".into()),
            description: Some("extra".into()),
            system_prompt: None,
            max_iterations: Some(12),
            reasoning_effort: None,
        };
        append_profile_to_path(&path, &new).unwrap();

        let after = std::fs::read_to_string(&path).unwrap();
        // Comments preserved
        assert!(after.contains("# top-level comment"));
        assert!(after.contains("# Agents section"));
        // Existing profile still there
        assert!(after.contains("oracle_deepseek"));
        // New profile appended
        assert!(after.contains("extra_explore"));
        assert!(after.contains("max_iterations = 12"));
        assert!(after.contains("anthropic/claude-sonnet-4"));

        let profiles = load_profiles_from_path(&path).unwrap();
        assert_eq!(profiles.len(), 3);
        assert!(profiles.iter().any(|p| p.name == "extra_explore"));
        let extra = profiles.iter().find(|p| p.name == "extra_explore").unwrap();
        assert_eq!(extra.model.as_deref(), Some("anthropic/claude-sonnet-4"));
    }

    #[test]
    fn load_profile_full_reads_all_fields() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();

        let full = load_profile_full(&path, "oracle_deepseek").unwrap();
        assert_eq!(full.name, "oracle_deepseek");
        assert_eq!(full.base, "plan");
        assert_eq!(full.provider.as_deref(), Some("deepseek-v4-flash"));
        assert_eq!(full.description.as_deref(), Some("Oracle on deepseek"));
        // Not present in SAMPLE_TOML.
        assert_eq!(full.model, None);
        assert_eq!(full.system_prompt, None);
        assert_eq!(full.max_iterations, None);
    }

    #[test]
    fn load_profile_full_missing_profile_errors() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();

        let err = load_profile_full(&path, "does_not_exist").unwrap_err();
        assert!(matches!(err, AgentsConfigError::NotFound(_)));
    }

    #[test]
    fn update_profile_in_path_overwrites_fields_keeping_name() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();

        let updated = NewProfile {
            name: "oracle_deepseek".into(),
            display_name: None,
            base: "plan".into(),
            provider: Some("deepseek-v4-flash".into()),
            model: Some("deepseek-chat".into()),
            description: Some("Updated description".into()),
            system_prompt: Some("Be terse.".into()),
            max_iterations: Some(30),
            reasoning_effort: None,
        };
        update_profile_in_path(&path, "oracle_deepseek", &updated).unwrap();

        let profiles = load_profiles_from_path(&path).unwrap();
        // Same count: no new section, no orphaned old one.
        assert_eq!(profiles.len(), 2);
        let p = profiles
            .iter()
            .find(|p| p.name == "oracle_deepseek")
            .unwrap();
        assert_eq!(p.model.as_deref(), Some("deepseek-chat"));
        assert_eq!(p.description.as_deref(), Some("Updated description"));

        let full = load_profile_full(&path, "oracle_deepseek").unwrap();
        assert_eq!(full.system_prompt.as_deref(), Some("Be terse."));
        assert_eq!(full.max_iterations, Some(30));

        // The other profile and non-agents sections are untouched.
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("swarm_minimax"));
        assert!(after.contains("[server]"));
    }

    /// Editing a profile from the TUI must PATCH it, not rebuild it.
    ///
    /// `NewProfile` models a handful of fields; a real profile can carry
    /// generation settings, an effort, comments — none of which the editor
    /// knows about. Replacing the table wholesale meant opening a profile to
    /// change its model and silently deleting everything the user had tuned by
    /// hand, with the file rewritten before they could notice.
    #[test]
    fn editing_a_profile_keeps_the_keys_the_editor_does_not_know_about() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(
            &path,
            r#"[agents.worker]
base = "execute"
model = "old-model"
# hand-tuned for long refactors
temperature = 0.2
reasoning_effort = "max"
enable_thinking = true
top_p = 0.8
"#,
        )
        .unwrap();

        // The editor DOES model the effort, so it carries it through; what it
        // must not touch is everything else.
        let edited = NewProfile {
            name: "worker".into(),
            display_name: None,
            base: "execute".into(),
            provider: None,
            model: Some("new-model".into()),
            description: None,
            system_prompt: None,
            max_iterations: None,
            reasoning_effort: Some("max".into()),
        };
        update_profile_in_path(&path, "worker", &edited).expect("the edit applies");

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("new-model"), "the edit landed: {after}");
        for kept in [
            "temperature = 0.2",
            "reasoning_effort = \"max\"",
            "enable_thinking = true",
            "top_p = 0.8",
        ] {
            assert!(
                after.contains(kept),
                "the editor destroyed `{kept}`:\n{after}"
            );
        }
        assert!(
            after.contains("# hand-tuned for long refactors"),
            "and the user's comment:\n{after}"
        );
    }

    /// Clearing a field the editor DOES model has to remove it, or a profile
    /// could never go back to inheriting a default once it had been set.
    #[test]
    fn clearing_a_known_field_removes_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(
            &path,
            "[agents.worker]\nbase = \"execute\"\nmodel = \"pinned\"\nmax_iterations = 7\n",
        )
        .unwrap();

        let cleared = NewProfile {
            name: "worker".into(),
            display_name: None,
            base: "execute".into(),
            provider: None,
            model: None,
            description: None,
            system_prompt: None,
            max_iterations: None,
            reasoning_effort: None,
        };
        update_profile_in_path(&path, "worker", &cleared).expect("the edit applies");

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            !after.contains("pinned"),
            "a cleared model is removed:\n{after}"
        );
        assert!(
            !after.contains("max_iterations"),
            "a cleared limit is removed:\n{after}"
        );
        assert!(
            after.contains("base = \"execute\""),
            "base survives:\n{after}"
        );
    }

    #[test]
    fn update_profile_in_path_unknown_name_errors() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();

        let updated = NewProfile {
            name: "does_not_exist".into(),
            base: "plan".into(),
            ..Default::default()
        };
        let err = update_profile_in_path(&path, "does_not_exist", &updated).unwrap_err();
        assert!(matches!(err, AgentsConfigError::NotFound(_)));
    }

    #[test]
    fn validate_name_allow_existing_permits_same_name() {
        let existing = vec!["oracle_deepseek".to_string(), "swarm_minimax".to_string()];
        // Keeping its own name is fine…
        assert!(validate_profile_name_allow_existing(
            "oracle_deepseek",
            &existing,
            "oracle_deepseek"
        )
        .is_ok());
        // …but colliding with a DIFFERENT existing profile is still rejected.
        assert!(validate_profile_name_allow_existing(
            "swarm_minimax",
            &existing,
            "oracle_deepseek"
        )
        .is_err());
    }

    #[test]
    fn remove_profile_removes_section_only() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();

        remove_profile_from_path(&path, "oracle_deepseek").unwrap();

        let after = std::fs::read_to_string(&path).unwrap();
        // The other profile and the server section remain.
        assert!(after.contains("swarm_minimax"));
        assert!(after.contains("[server]"));
        assert!(after.contains("host = \"127.0.0.1\""));
        // Comments preserved.
        assert!(after.contains("# top-level comment"));
        // Oracle gone.
        assert!(!after.contains("oracle_deepseek"));

        let profiles = load_profiles_from_path(&path).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "swarm_minimax");
    }

    #[test]
    fn remove_unknown_profile_errors() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();

        let err = remove_profile_from_path(&path, "does_not_exist").unwrap_err();
        match err {
            AgentsConfigError::NotFound(_) => {}
            other => panic!("expected NotFound, got {:?}", other),
        }
    }

    /// A profile may name a base this binary no longer knows (a base that was
    /// renamed or dropped). Editing that profile must not rewrite the value
    /// behind the person's back, and refusing the save would lose the edit
    /// instead — so the base already on the profile is kept. Introducing one
    /// nobody knows is still refused.
    #[test]
    fn an_edit_keeps_a_base_this_binary_no_longer_knows() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, "[agents.oraculo]\nbase = \"oracle-2025\"\n").unwrap();

        let edit = NewProfile {
            name: "oraculo".into(),
            base: "oracle-2025".into(),
            description: Some("otra cosa".into()),
            ..Default::default()
        };
        update_profile_in_path(&path, "oraculo", &edit).unwrap();
        let saved = load_profile_full(&path, "oraculo").unwrap();
        assert_eq!(saved.base, "oracle-2025");
        assert_eq!(saved.description.as_deref(), Some("otra cosa"));

        let inventado = NewProfile {
            name: "oraculo".into(),
            base: "inventado".into(),
            ..Default::default()
        };
        assert!(
            update_profile_in_path(&path, "oraculo", &inventado).is_err(),
            "a base this profile never had is not something an edit may introduce"
        );
        assert_eq!(load_profile_full(&path, "oraculo").unwrap().base, "oracle-2025");
    }

    #[test]
    fn validate_name_rejects_invalid() {
        let existing = vec!["already_here".to_string()];
        assert!(validate_profile_name("", &existing).is_err());
        assert!(validate_profile_name("has spaces", &existing).is_err());
        assert!(validate_profile_name("dotted.name", &existing).is_err());
        assert!(validate_profile_name("slash/name", &existing).is_err());
        assert!(validate_profile_name("already_here", &existing).is_err());
        // valid
        assert!(validate_profile_name("good_name-1", &existing).is_ok());
    }

    #[test]
    fn validate_name_rejects_builtin_conflict() {
        let existing: Vec<String> = vec![];
        // "plan" is a builtin
        assert!(validate_profile_name("plan", &existing).is_err());
        assert!(validate_profile_name("execute", &existing).is_err());
        assert!(validate_profile_name("investigate", &existing).is_err());
    }

    #[test]
    fn append_validates_invalid_name_without_writing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();

        let bad = NewProfile {
            name: "plan".into(), // collides with builtin
            base: "plan".into(),
            ..Default::default()
        };
        let result = append_profile_to_path(&path, &bad);
        assert!(matches!(result, Err(AgentsConfigError::Validation(_))));

        // File unchanged.
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(after, SAMPLE_TOML);
    }

    #[test]
    fn append_to_missing_file_creates_it() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("blazer-server.toml");
        let new = NewProfile {
            name: "first".into(),
            base: "plan".into(),
            ..Default::default()
        };
        append_profile_to_path(&path, &new).unwrap();
        assert!(path.exists());
        let profiles = load_profiles_from_path(&path).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "first");
        assert_eq!(profiles[0].base, "plan");
    }

    #[test]
    fn validate_base_rejects_unknown_type() {
        assert!(validate_base("plan").is_ok());
        assert!(validate_base("execute").is_ok());
        assert!(validate_base("").is_err());
        assert!(validate_base("nonexistent").is_err());
    }

    /// A person writes the name they want to see; the TOML section key has to
    /// be something a shell and a config path can carry. `barato multiusos`
    /// only got as far as an English validation error before this.
    #[test]
    fn a_name_with_spaces_is_stored_as_a_hyphenated_identifier() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        let new = NewProfile {
            name: profile_identifier("Barato Multiusos"),
            display_name: Some("Barato Multiusos".into()),
            base: "plan".into(),
            ..Default::default()
        };
        append_profile_to_path(&path, &new).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[agents.barato-multiusos]"), "{text}");
        assert!(text.contains("name = \"Barato Multiusos\""), "{text}");

        let profiles = load_profiles_from_path(&path).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "barato-multiusos");
        assert_eq!(
            profiles[0].display_name.as_deref(),
            Some("Barato Multiusos"),
            "the list must show what the person wrote, not the identifier"
        );
    }

    /// Accents are folded, runs of punctuation collapse to one dash, and the
    /// result never starts or ends in one.
    #[test]
    fn the_identifier_folds_accents_and_punctuation() {
        assert_eq!(profile_identifier("  Revisión Rápida  "), "revision-rapida");
        assert_eq!(profile_identifier("Barato__multiusos"), "barato-multiusos");
        assert_eq!(profile_identifier("a & b"), "a-b");
        assert_eq!(profile_identifier("@@@"), "");
    }

    /// The collision is reported against the identifier the person can see in
    /// the file, and the TUI renders it in Spanish.
    #[test]
    fn an_existing_identifier_is_reported_as_such() {
        let existing = vec!["barato-multiusos".to_string()];
        assert_eq!(
            profile_name_problem("barato-multiusos", &existing),
            Some(NameProblem::Exists)
        );
        assert_eq!(profile_name_problem("otro", &existing), None);
    }

    /// A profile written before display names existed still lists and edits:
    /// the identifier is the name.
    #[test]
    fn a_profile_without_a_display_name_falls_back_to_its_identifier() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        std::fs::write(&path, SAMPLE_TOML).unwrap();
        let profiles = load_profiles_from_path(&path).unwrap();
        assert_eq!(profiles[0].display_name, None);
        assert_eq!(profiles[0].display(), "oracle_deepseek");
    }

}
