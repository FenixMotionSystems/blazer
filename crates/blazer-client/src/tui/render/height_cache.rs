use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// Key that fully describes a message's render inputs for cache purposes.
/// A cached height is valid only when ALL fields match.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MessageRenderKey {
    pub msg_id: String,
    pub content_len: usize,
    /// A message that changes kind (a skill proposal once answered) draws
    /// differently with the same length.
    pub kind: Option<String>,
    pub width: u16,
    pub thinking_collapsed: bool,
    pub compaction_collapsed: bool,
    pub show_thinking: bool,
    pub collapsed_tools_hash: u64,
    /// Hash of each tool's (id, status-discriminant, has_result) in order.
    /// Needed because a tool going AwaitingApproval -> Running -> Success
    /// changes the rendered lines (inline result block appears) without
    /// changing `content_len` or `collapsed_tools_hash` — without this field
    /// a message could serve a stale cache hit across that transition.
    pub tools_state_hash: u64,
}

/// Compute a hash of the collapsed tool IDs for a given message.
/// This is used as part of the cache key to detect when a tool fold changes.
pub fn collapsed_tools_hash_for_msg(
    tool_ids: &[String],
    collapsed_tools: &std::collections::HashSet<String>,
) -> u64 {
    use std::collections::BTreeSet;
    let relevant: BTreeSet<&str> = tool_ids
        .iter()
        .filter(|id| collapsed_tools.contains(id.as_str()))
        .map(|s| s.as_str())
        .collect();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    relevant.hash(&mut hasher);
    hasher.finish()
}

/// Compute a hash over each tool's (id, status-discriminant, has_result)
/// signature, in the message's own tool order (order matters: it affects
/// tool-card layout). See `MessageRenderKey::tools_state_hash` for why this
/// exists. Kept generic (no `ToolStatus` dependency) so this module stays a
/// pure, `blazer_common`-free type — callers compute the discriminant.
pub fn tools_state_hash_for_msg(signatures: &[(String, u8, bool)]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (id, variant, has_result) in signatures {
        id.hash(&mut hasher);
        variant.hash(&mut hasher);
        has_result.hash(&mut hasher);
    }
    hasher.finish()
}

/// Per-message height cache. Maps msg_id → (key, rows).
///
/// Sessions have bounded messages, so a plain HashMap suffices (no LRU).
/// `retain_ids` prevents unbounded growth across session switches.
#[derive(Debug, Clone, Default)]
pub struct TranscriptHeightCache {
    inner: HashMap<String, (MessageRenderKey, u16)>,
}

impl TranscriptHeightCache {
    /// Test-only: the cache is born from `Default` where the TUI builds one.
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return cached row count only if the FULL key matches.
    pub fn get(&self, key: &MessageRenderKey) -> Option<u16> {
        self.inner
            .get(&key.msg_id)
            .and_then(|(k, rows)| if k == key { Some(*rows) } else { None })
    }

    /// Store a height entry.
    pub fn put(&mut self, key: MessageRenderKey, rows: u16) {
        self.inner.insert(key.msg_id.clone(), (key, rows));
    }

    /// Drop cache entries for messages no longer present in the transcript.
    pub fn retain_ids<'a>(&mut self, live: impl Iterator<Item = &'a str>) {
        let live_set: std::collections::HashSet<&str> = live.collect();
        self.inner.retain(|id, _| live_set.contains(id.as_str()));
    }

    /// Clear the entire cache (e.g. on session switch).
    /// Test-only: a session switch keeps the entries and prunes them with
    /// `retain_ids`, so nothing clears the whole map.
    #[cfg(test)]
    pub fn clear(&mut self) {
        self.inner.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_key(msg_id: &str, content_len: usize, width: u16) -> MessageRenderKey {
        MessageRenderKey {
            msg_id: msg_id.to_string(),
            content_len,
            kind: None,
            width,
            thinking_collapsed: false,
            compaction_collapsed: false,
            show_thinking: true,
            collapsed_tools_hash: 0,
            tools_state_hash: 0,
        }
    }

    #[test]
    fn hit_on_same_key() {
        let mut cache = TranscriptHeightCache::new();
        let key = make_key("msg1", 100, 80);
        cache.put(key.clone(), 12);
        assert_eq!(cache.get(&key), Some(12));
    }

    #[test]
    fn miss_on_width_change() {
        let mut cache = TranscriptHeightCache::new();
        let key1 = make_key("msg1", 100, 80);
        let key2 = make_key("msg1", 100, 120);
        cache.put(key1.clone(), 12);
        assert_eq!(cache.get(&key2), None);
    }

    #[test]
    fn miss_on_content_len_change() {
        let mut cache = TranscriptHeightCache::new();
        let key1 = make_key("msg1", 100, 80);
        let key2 = make_key("msg1", 200, 80);
        cache.put(key1.clone(), 12);
        assert_eq!(cache.get(&key2), None);
    }

    #[test]
    fn miss_on_collapse_change() {
        let mut cache = TranscriptHeightCache::new();
        let mut key1 = make_key("msg1", 100, 80);
        key1.thinking_collapsed = false;
        let mut key2 = make_key("msg1", 100, 80);
        key2.thinking_collapsed = true;
        cache.put(key1.clone(), 12);
        assert_eq!(cache.get(&key2), None);
    }

    #[test]
    fn miss_on_tools_hash_change() {
        let mut cache = TranscriptHeightCache::new();
        let mut key1 = make_key("msg1", 100, 80);
        key1.collapsed_tools_hash = 42;
        let mut key2 = make_key("msg1", 100, 80);
        key2.collapsed_tools_hash = 99;
        cache.put(key1.clone(), 12);
        assert_eq!(cache.get(&key2), None);
    }

    #[test]
    fn miss_on_tools_state_hash_change() {
        let mut cache = TranscriptHeightCache::new();
        let mut key1 = make_key("msg1", 100, 80);
        key1.tools_state_hash = 42;
        let mut key2 = make_key("msg1", 100, 80);
        key2.tools_state_hash = 99;
        cache.put(key1.clone(), 12);
        assert_eq!(cache.get(&key2), None);
    }

    #[test]
    fn tools_state_hash_changes_when_a_tool_gains_a_result() {
        // Same id, same status discriminant would be equal, but flipping
        // has_result (e.g. AwaitingApproval -> Success) must change the hash.
        let no_result = tools_state_hash_for_msg(&[("t1".to_string(), 1, false)]);
        let with_result = tools_state_hash_for_msg(&[("t1".to_string(), 3, true)]);
        assert_ne!(no_result, with_result);
    }

    #[test]
    fn retain_ids_drops_dead_entries() {
        let mut cache = TranscriptHeightCache::new();
        cache.put(make_key("msg1", 100, 80), 10);
        cache.put(make_key("msg2", 200, 80), 20);
        cache.put(make_key("msg3", 300, 80), 30);

        cache.retain_ids(["msg1", "msg3"].iter().copied());

        assert_eq!(cache.get(&make_key("msg1", 100, 80)), Some(10));
        assert_eq!(cache.get(&make_key("msg2", 200, 80)), None);
        assert_eq!(cache.get(&make_key("msg3", 300, 80)), Some(30));
    }

    #[test]
    fn clear_empties_cache() {
        let mut cache = TranscriptHeightCache::new();
        cache.put(make_key("msg1", 100, 80), 10);
        cache.clear();
        assert_eq!(cache.get(&make_key("msg1", 100, 80)), None);
    }
}
