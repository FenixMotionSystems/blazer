use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// =============================================================================
// Session entries — JSONL format
// =============================================================================

/// A single entry in the session JSONL file.
/// Tagged union serialized as `{"type": "user", ...}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEntry {
    /// First line of every session file — metadata for indexing and sync.
    SessionStart {
        session_id: String,
        project_dir: Option<String>,
        ts: String,
    },
    User       { content: String, ts: String },
    Assistant  { content: String, ts: String },
    ToolCall   { name: String, args: Value, result: String, ts: String },
    Compaction { summary: String, part: u32, ts: String },
}

// =============================================================================
// Session store — append-only JSONL at ~/.blazer/sessions/{id}.jsonl
// =============================================================================

/// Append-only JSONL session store.
/// Each session is one file: `~/.blazer/sessions/{session_id}.jsonl`
/// The first line is always a `SessionStart` entry (written only when creating).
pub struct SessionStore {
    path: PathBuf,
    writer: BufWriter<File>,
}

impl SessionStore {
    /// Opens (or creates) the session file for `session_id`.
    /// If the file is new, writes a `SessionStart` entry as the first line.
    pub fn new(session_id: &str) -> anyhow::Result<Self> {
        let dir = blazer_sessions_dir();
        std::fs::create_dir_all(&dir)?;

        let path = dir.join(format!("{}.jsonl", session_id));
        let is_new = !path.exists() || std::fs::metadata(&path).map(|m| m.len() == 0).unwrap_or(true);

        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let mut store = Self { path, writer: BufWriter::new(file) };

        if is_new {
            let project_dir = find_project_root(std::env::current_dir().ok().as_deref())
                .map(|p| p.to_string_lossy().to_string());

            store.append(&SessionEntry::SessionStart {
                session_id: session_id.to_string(),
                project_dir: project_dir.clone(),
                ts: now_ts(),
            })?;

            // Update the local index
            update_session_index(session_id, project_dir.as_deref())?;
        }

        Ok(store)
    }

    /// Append one entry to the session file (flushed immediately).
    pub fn append(&mut self, entry: &SessionEntry) -> anyhow::Result<()> {
        let line = serde_json::to_string(entry)?;
        writeln!(self.writer, "{}", line)?;
        self.writer.flush()?;
        Ok(())
    }

    /// Load all entries from the session file (for resuming a session).
    pub fn load(&self) -> anyhow::Result<Vec<SessionEntry>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let reader = BufReader::new(File::open(&self.path)?);
        let mut entries = Vec::new();
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(e) = serde_json::from_str::<SessionEntry>(&line) {
                entries.push(e);
            }
        }
        Ok(entries)
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }
}

// =============================================================================
// Session index — ~/.blazer/sessions/index.json
// =============================================================================

/// One record in the session index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionIndexEntry {
    pub id: String,
    pub project_dir: Option<String>,
    pub created_at: String,
    pub last_updated: String,
}

/// Append or update the local session index.
/// Index is at `~/.blazer/sessions/index.json`.
pub fn update_session_index(session_id: &str, project_dir: Option<&str>) -> anyhow::Result<()> {
    let index_path = blazer_sessions_dir().join("index.json");

    let mut entries: Vec<SessionIndexEntry> = if index_path.exists() {
        let data = std::fs::read_to_string(&index_path).unwrap_or_default();
        serde_json::from_str(&data).unwrap_or_default()
    } else {
        Vec::new()
    };

    let ts = now_ts();
    if let Some(existing) = entries.iter_mut().find(|e| e.id == session_id) {
        existing.last_updated = ts;
    } else {
        entries.push(SessionIndexEntry {
            id: session_id.to_string(),
            project_dir: project_dir.map(|s| s.to_string()),
            created_at: ts.clone(),
            last_updated: ts,
        });
    }

    let json = serde_json::to_string_pretty(&entries)?;
    std::fs::write(&index_path, json)?;
    Ok(())
}

/// Load the session index. Returns empty vec if index doesn't exist yet.
pub fn load_session_index() -> anyhow::Result<Vec<SessionIndexEntry>> {
    let index_path = blazer_sessions_dir().join("index.json");
    if !index_path.exists() {
        return Ok(Vec::new());
    }
    let data = std::fs::read_to_string(&index_path)?;
    Ok(serde_json::from_str(&data).unwrap_or_default())
}

/// Returns sessions for the given project directory (exact match).
pub fn sessions_for_project(project_dir: &str) -> anyhow::Result<Vec<SessionIndexEntry>> {
    Ok(load_session_index()?
        .into_iter()
        .filter(|e| e.project_dir.as_deref() == Some(project_dir))
        .collect())
}

// =============================================================================
// Project root detection — walks up from `from` looking for .blazer/config.toml
// or .git/ as fallback. Used for Ring 3 config and session metadata.
// =============================================================================

/// Walk up the directory tree from `from` to find the project root.
///
/// A directory is considered a project root if it contains:
///   1. `.blazer/config.toml`  — explicit Blazer project marker (preferred)
///   2. `.git/`                — git repo root (fallback)
///
/// Returns `None` if neither is found (e.g. in a temp dir or home).
pub fn find_project_root(from: Option<&Path>) -> Option<PathBuf> {
    let start = from?;
    for ancestor in start.ancestors() {
        if ancestor.join(".blazer").join("config.toml").exists() {
            return Some(ancestor.to_path_buf());
        }
        if ancestor.join(".git").exists() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

// =============================================================================
// Helpers
// =============================================================================

/// `~/.blazer/sessions/`
pub fn blazer_sessions_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".blazer")
        .join("sessions")
}

/// `~/.blazer/` root
pub fn blazer_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".blazer")
}

/// Current UTC timestamp in RFC 3339 format.
pub fn now_ts() -> String {
    Utc::now().to_rfc3339()
}
