//! When each API key last opened a door, so a person can tell the keys that
//! are in use from the ones nobody remembers.
//!
//! In a file of its own beside the accounts store: that one holds the password
//! and the keys, and is not to be rewritten because a program said hello.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// A key in use writes to disk once in this long. A restart can lose that much
/// of the hour, never the day.
const WRITE_EVERY_MINUTES: i64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Book {
    /// Since when uses are written down: "never used" only means since then.
    since: DateTime<Utc>,
    #[serde(default)]
    last: BTreeMap<String, DateTime<Utc>>,
}

#[derive(Debug)]
struct Inner {
    /// `None` keeps them in memory only.
    path: Option<PathBuf>,
    book: Book,
    written: HashMap<String, DateTime<Utc>>,
}

/// Shared by every clone of the store it belongs to.
#[derive(Debug, Clone)]
pub struct KeyUses(Arc<Mutex<Inner>>);

impl Default for KeyUses {
    fn default() -> Self {
        Self::with(None, Book { since: Utc::now(), last: BTreeMap::new() })
    }
}

impl KeyUses {
    fn with(path: Option<PathBuf>, book: Book) -> Self {
        let written = book.last.clone().into_iter().collect();
        Self(Arc::new(Mutex::new(Inner { path, book, written })))
    }

    /// The uses that go with the accounts store at `accounts`. A file that
    /// cannot be read starts again: it opens nothing and closes nothing.
    pub fn beside(accounts: &Path) -> Self {
        let path = accounts.with_extension("key-uses.json");
        let book = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_else(|| Book { since: Utc::now(), last: BTreeMap::new() });
        Self::with(Some(path), book)
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn mark(&self, id: &str) {
        self.mark_at(id, Utc::now());
    }

    fn mark_at(&self, id: &str, now: DateTime<Utc>) {
        let mut inner = self.inner();
        inner.book.last.insert(id.to_string(), now);
        let due = inner
            .written
            .get(id)
            .is_none_or(|at| now - *at >= Duration::minutes(WRITE_EVERY_MINUTES));
        if due {
            inner.written.insert(id.to_string(), now);
            inner.save();
        }
    }

    pub fn forget(&self, id: &str) {
        let mut inner = self.inner();
        inner.written.remove(id);
        if inner.book.last.remove(id).is_some() {
            inner.save();
        }
    }

    pub fn last(&self, id: &str) -> Option<String> {
        self.inner().book.last.get(id).map(DateTime::to_rfc3339)
    }

    pub fn since(&self) -> String {
        self.inner().book.since.to_rfc3339()
    }
}

impl Inner {
    fn save(&self) {
        let Some(path) = &self.path else { return };
        let text = serde_json::to_string_pretty(&self.book).unwrap_or_default();
        // Letting the key in matters more than writing down that it came.
        if let Err(error) = crate::atomic_write::write_atomically(path, &text) {
            tracing::warn!(%error, path = %path.display(), "could not write when a key was used");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_use_survives_a_restart_and_a_busy_key_does_not_wear_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let accounts = dir.path().join("accounts.json");
        let uses = KeyUses::beside(&accounts);
        let start = Utc::now();
        uses.mark_at("k", start);
        uses.mark_at("k", start + Duration::minutes(5));
        assert_eq!(uses.last("k"), Some((start + Duration::minutes(5)).to_rfc3339()));

        let again = KeyUses::beside(&accounts);
        assert_eq!(again.last("k"), Some(start.to_rfc3339()), "the second one was not worth a write");
        assert_eq!(again.since(), uses.since(), "a restart does not move the start");
        again.mark_at("k", start + Duration::minutes(61));
        assert_eq!(KeyUses::beside(&accounts).last("k"), again.last("k"));

        again.forget("k");
        assert_eq!(KeyUses::beside(&accounts).last("k"), None);
        assert_eq!(again.last("nunca"), None);
    }
}
