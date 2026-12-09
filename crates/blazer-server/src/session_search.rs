// session_search.rs — «Buscar a fondo»: the words inside the conversations.
//
// The sidebar's search filters sessions by title and preview, which is what the
// list already has in hand. When that finds nothing, the person can ask for the
// same words inside the messages themselves — their own and the agent's — of
// their saved conversations (09-12).
//
// There is no index for this, and none is invented: `blazer-rag` is the
// knowledge base's embedder and has nothing to do with a transcript, while a
// conversation is a few hundred lines of JSONL that read in milliseconds. What
// is worth writing carefully is the matching rule — case and accents must not
// get in the way of finding a sentence somebody wrote — and the cap, so a
// common word does not return a whole session.
//
//   GET /api/sessions/deep-search?q=configuracion&limit=40

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use blazer_core::session::{load_entries_from_path, session_file_path};
use blazer_core::{load_session_index_in_dir, SessionEntry};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

/// How many fragments one session may contribute. A session that says the word
/// eleven times is not eleven results: it is one conversation that talks about
/// it, and three places inside it are enough to recognize it.
pub const MAX_FRAGMENTS_PER_SESSION: usize = 3;

/// Fragments returned when the caller does not say. Chosen so the modal fits a
/// phone screen's worth of scrolling without asking for more.
pub const DEFAULT_LIMIT: usize = 40;
pub const MAX_LIMIT: usize = 100;

/// Characters of context kept on each side of the match. A little before and a
/// little after, enough to read the sentence — the encargo's words.
pub const CONTEXT_CHARS: usize = 60;

/// Under this, searching every conversation in the account is a lot of reading
/// for nothing: one letter matches everything.
pub const MIN_QUERY_CHARS: usize = 2;

#[derive(Debug, Deserialize)]
pub struct DeepSearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One place inside a message where the words appear, already cut for showing.
///
/// The three pieces come apart so the client does not have to find the match
/// again — that would be a second normalization rule, on the other side of the
/// wire, and the two would drift apart.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fragment {
    /// `"user"` or `"assistant"`.
    pub role: String,
    /// Where the message sits in the conversation the chat will hydrate, so a
    /// click can land on it.
    pub message_index: usize,
    pub before: String,
    pub matched: String,
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionHits {
    pub session_id: String,
    pub title: String,
    pub updated_at: String,
    pub fragments: Vec<Fragment>,
}

/// A character as the search sees it: no case, no accents.
///
/// `ñ` folds into `n` and `á` into `a` on purpose — «sin acentos que estorben»
/// is the request, and whoever types `configuracion` means the same word as the
/// one who wrote `Configuración`.
fn fold_char(c: char) -> char {
    let folded = match c {
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'Á' | 'À' | 'Ä' | 'Â' | 'Ã' => 'a',
        'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'Ó' | 'Ò' | 'Ö' | 'Ô' | 'Õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
        'ñ' | 'Ñ' => 'n',
        'ç' | 'Ç' => 'c',
        other => other,
    };
    folded.to_lowercase().next().unwrap_or(folded)
}

/// The text folded for matching, plus where each of its bytes came from.
///
/// Matching happens on the folded text, but the fragment is cut from the text
/// the person wrote — accents, capitals and all — so every folded byte
/// remembers the original char it stands for, as `(start, end)` in bytes.
fn fold_with_origin(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut folded = String::with_capacity(text.len());
    let mut origin: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (start, c) in text.char_indices() {
        let end = start + c.len_utf8();
        let before = folded.len();
        folded.push(fold_char(c));
        let width = folded.len() - before;
        origin.extend(std::iter::repeat((start, end)).take(width));
    }
    (folded, origin)
}

/// Runs of whitespace become one space, and the ends lose theirs: a message is
/// a paragraph in the file and a line in the results.
pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(c);
    }
    out
}

/// The folded query. Empty when there is nothing worth searching for.
pub fn fold_query(query: &str) -> String {
    fold_with_origin(query.trim()).0
}

/// Byte ranges of `needle` inside `haystack`, in the ORIGINAL text's bytes.
///
/// Case and accents are folded on both sides, so `CONFIGURACIÓN` finds
/// `configuracion` and the other way round.
pub fn find_matches(haystack: &str, needle: &str) -> Vec<(usize, usize)> {
    let needle = fold_query(needle);
    if needle.is_empty() {
        return Vec::new();
    }
    let (folded, origin) = fold_with_origin(haystack);
    let mut ranges = Vec::new();
    let mut from = 0usize;
    while let Some(at) = folded[from..].find(needle.as_str()) {
        let start = from + at;
        let end = start + needle.len();
        // `origin` has one entry per byte of `folded`, and both ends of the
        // match are byte positions inside it.
        if let (Some(&(orig_start, _)), Some(&(_, orig_end))) =
            (origin.get(start), origin.get(end - 1))
        {
            ranges.push((orig_start, orig_end));
        }
        if end >= folded.len() {
            break;
        }
        from = end;
    }
    ranges
}

/// Cut one line around one match: a little before, the words, a little after.
fn fragment_around(
    role: &str,
    message_index: usize,
    line: &str,
    (start, end): (usize, usize),
) -> Fragment {
    let mut before_start = start;
    for _ in 0..CONTEXT_CHARS {
        match line[..before_start].char_indices().next_back() {
            Some((at, _)) => before_start = at,
            None => break,
        }
    }
    let mut after_end = end;
    for _ in 0..CONTEXT_CHARS {
        match line[after_end..].chars().next() {
            Some(c) => after_end += c.len_utf8(),
            None => break,
        }
    }
    let cut_before = before_start > 0;
    let cut_after = after_end < line.len();
    Fragment {
        role: role.to_string(),
        message_index,
        before: if cut_before {
            format!("…{}", &line[before_start..start])
        } else {
            line[before_start..start].to_string()
        },
        matched: line[start..end].to_string(),
        after: if cut_after {
            format!("{}…", &line[end..after_end])
        } else {
            line[end..after_end].to_string()
        },
    }
}

/// What one transcript contributes, matched against its messages in order.
///
/// `message_index` counts the messages the chat will hydrate — user and
/// assistant — so a click lands on the right row. Bookkeeping entries (a
/// compaction marker, a failed turn's card, a skill mark) are not messages and
/// do not advance it, exactly like `protocol_session_from_entries`.
fn fragments_in_entries(entries: &[SessionEntry], needle: &str, limit: usize) -> Vec<Fragment> {
    let mut fragments = Vec::new();
    let mut message_index = 0usize;
    for entry in entries {
        if fragments.len() >= limit {
            break;
        }
        let (role, text): (&str, &str) = match entry {
            SessionEntry::User { content, kind, .. } => {
                // A message the runtime wrote into the user slot was never said
                // by the person, and finding it would blame them for it.
                if kind.as_deref() == Some("injected")
                    || blazer_core::session::is_hidden_injected_user_content(content)
                {
                    continue;
                }
                ("user", content.as_str())
            }
            SessionEntry::Assistant { content, kind, .. } => {
                // A compaction marker is the ladder's bookkeeping, not an
                // answer; the failed-turn card is not a message either.
                if kind.as_deref() == Some("compaction") {
                    continue;
                }
                ("assistant", content.as_str())
            }
            SessionEntry::TurnFailed { .. } => continue,
            _ => continue,
        };
        let index = message_index;
        message_index += 1;
        let line = one_line(text);
        for range in find_matches(&line, needle) {
            fragments.push(fragment_around(role, index, &line, range));
            if fragments.len() >= limit {
                break;
            }
        }
    }
    fragments
}

/// The title to show above a group: the one the list shows, or — for a session
/// the index never named — its first words.
fn title_for(entries: &[SessionEntry], indexed: Option<&str>) -> String {
    if let Some(title) = indexed.map(str::trim).filter(|t| !t.is_empty()) {
        return title.to_string();
    }
    for entry in entries {
        if let SessionEntry::User { content, kind, .. } = entry {
            if kind.as_deref() == Some("injected") {
                continue;
            }
            let line = one_line(content);
            if line.is_empty() {
                continue;
            }
            return line.chars().take(80).collect();
        }
    }
    String::new()
}

fn session_is_ephemeral(entries: &[SessionEntry]) -> bool {
    entries.iter().any(|entry| {
        matches!(
            entry,
            SessionEntry::SessionMeta {
                ephemeral: Some(true),
                ..
            }
        )
    })
}

/// Every conversation in `dir` that says the words, grouped by session.
///
/// Archived copies are left out for the same reason the list leaves them out:
/// put away means put away. Temporary chats are left out too — a chat that never
/// belonged to the account is not something to find under its name later, or it
/// was never temporary.
pub fn search_sessions_in_dir(
    dir: &std::path::Path,
    query: &str,
    limit: usize,
) -> Vec<SessionHits> {
    let needle = fold_query(query);
    if needle.chars().count() < MIN_QUERY_CHARS {
        return Vec::new();
    }
    let mut index = load_session_index_in_dir(dir).unwrap_or_default();
    // Most recent first: the conversation somebody half remembers is usually
    // the one they had last week, not last year.
    index.sort_by(|a, b| b.last_updated.cmp(&a.last_updated));

    let mut results = Vec::new();
    let mut budget = limit;
    for row in index {
        if budget == 0 {
            break;
        }
        if !blazer_core::is_safe_session_id(&row.id)
            || crate::sessions::session_is_archived(dir, &row.id)
        {
            continue;
        }
        let path = session_file_path(dir, &row.id);
        let Ok(entries) = load_entries_from_path(&path) else {
            continue;
        };
        if session_is_ephemeral(&entries) {
            continue;
        }
        let take = budget.min(MAX_FRAGMENTS_PER_SESSION);
        let fragments = fragments_in_entries(&entries, &needle, take);
        if fragments.is_empty() {
            continue;
        }
        budget -= fragments.len();
        results.push(SessionHits {
            session_id: row.id.clone(),
            title: title_for(&entries, row.title.as_deref()),
            updated_at: row.last_updated.clone(),
            fragments,
        });
    }
    results
}

/// `GET /api/sessions/deep-search` — the words inside the conversations.
pub async fn deep_search_handler(
    State(state): State<Arc<crate::AppState>>,
    Query(query): Query<DeepSearchQuery>,
) -> impl IntoResponse {
    if fold_query(&query.q).chars().count() < MIN_QUERY_CHARS {
        // Not an error: the modal asks once there is something to ask, and two
        // letters is the floor. Said with a reason so a client can tell this
        // apart from "nobody ever said it".
        return Json(json!({
            "query": query.q,
            "results": [],
            "reason": "too_short",
        }))
        .into_response();
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let dir = crate::sessions_dir(&state.config);
    let asked = query.q;
    let search = asked.clone();
    match tokio::task::spawn_blocking(move || search_sessions_in_dir(&dir, &search, limit)).await {
        Ok(results) => Json(json!({ "query": asked, "results": results })).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_core::SessionStore;

    fn user(store: &mut SessionStore, text: &str, ts: &str) {
        store
            .append(&SessionEntry::User {
                content: text.to_string(),
                ts: ts.to_string(),
                kind: None,
            })
            .unwrap();
    }

    fn assistant(store: &mut SessionStore, text: &str, ts: &str) {
        store
            .append(&SessionEntry::Assistant {
                content: text.to_string(),
                thinking: None,
                ts: ts.to_string(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .unwrap();
    }

    /// The index's clock, which decides the order of the groups: written by
    /// hand because every real update stamps "now".
    fn stamped(dir: &std::path::Path, id: &str, updated_at: &str) {
        let path = dir.join("index.json");
        let mut rows: Vec<blazer_core::session::SessionIndexEntry> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for row in &mut rows {
            if row.id == id {
                row.last_updated = updated_at.to_string();
            }
        }
        std::fs::write(&path, serde_json::to_string(&rows).unwrap()).unwrap();
    }

    /// A session the index knows about, with the transcript the search reads.
    fn session(
        dir: &std::path::Path,
        id: &str,
        title: &str,
        updated_at: &str,
        write: impl FnOnce(&mut SessionStore),
    ) {
        let mut store = SessionStore::new_in_dir(dir, id).unwrap();
        write(&mut store);
        drop(store);
        blazer_core::update_session_index_in_dir(dir, id, None, Some(title), None, None).unwrap();
        stamped(dir, id, updated_at);
    }

    // ---- the matching rule -------------------------------------------------

    #[test]
    fn case_and_accents_do_not_get_in_the_way() {
        let text = "La CONFIGURACIÓN del servidor y la configuración del cliente.";
        let hits = find_matches(text, "configuracion");
        assert_eq!(hits.len(), 2, "both spellings are the same word: {hits:?}");
        assert_eq!(&text[hits[0].0..hits[0].1], "CONFIGURACIÓN");
        assert_eq!(&text[hits[1].0..hits[1].1], "configuración");

        // And the other way round: an accented query finds the plain word.
        let plain = "la configuracion del servidor";
        let hits = find_matches(plain, "CONFIGURACIÓN");
        assert_eq!(hits.len(), 1);
        assert_eq!(&plain[hits[0].0..hits[0].1], "configuracion");
    }

    #[test]
    fn the_match_comes_back_in_the_bytes_of_the_text_searched() {
        // Multi-byte characters before the match must not shift the range.
        let text = "¿Dónde está? La configuración, sí.";
        let hits = find_matches(text, "configuración");
        assert_eq!(hits.len(), 1);
        assert_eq!(&text[hits[0].0..hits[0].1], "configuración");

        let emoji = "🎛 la configuración";
        let hits = find_matches(emoji, "configuracion");
        assert_eq!(&emoji[hits[0].0..hits[0].1], "configuración");
    }

    #[test]
    fn a_paragraph_becomes_one_line() {
        assert_eq!(one_line("la configuración\n\n  del   proxy"), "la configuración del proxy");
        assert_eq!(one_line("   "), "");
    }

    #[test]
    fn a_fragment_carries_a_little_context_on_each_side() {
        let text = format!("{}configuración{}", "a".repeat(200), "b".repeat(200));
        let hits = find_matches(&text, "configuracion");
        let fragment = fragment_around("assistant", 4, &text, hits[0]);
        assert_eq!(fragment.role, "assistant");
        assert_eq!(fragment.message_index, 4);
        assert_eq!(fragment.matched, "configuración");
        assert_eq!(
            fragment.before.chars().count(),
            CONTEXT_CHARS + 1,
            "… plus the ellipsis that says it was cut"
        );
        assert!(fragment.before.starts_with('…'));
        assert!(fragment.after.ends_with('…'));
        assert_eq!(fragment.after.chars().count(), CONTEXT_CHARS + 1);
    }

    #[test]
    fn a_short_message_is_shown_whole() {
        let text = "¿Dónde está la configuración?";
        let hits = find_matches(text, "configuración");
        let fragment = fragment_around("user", 0, text, hits[0]);
        assert_eq!(fragment.before, "¿Dónde está la ");
        assert_eq!(fragment.after, "?");
    }

    #[test]
    fn three_fragments_at_most_all_point_at_the_same_message() {
        let entries: Vec<SessionEntry> = vec![
            SessionEntry::User {
                content: "primera".into(),
                ts: "2026-12-09T10:00:00Z".into(),
                kind: None,
            },
            SessionEntry::Assistant {
                content: "configuración configuración configuración configuración".into(),
                thinking: None,
                ts: "2026-12-09T10:00:01Z".into(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
        ];
        let fragments = fragments_in_entries(&entries, "configuracion", MAX_FRAGMENTS_PER_SESSION);
        assert_eq!(fragments.len(), MAX_FRAGMENTS_PER_SESSION);
        assert!(
            fragments
                .iter()
                .all(|f| f.message_index == 1 && f.role == "assistant"),
            "the cap is per session; the index still points at the answer: {fragments:?}"
        );
    }

    #[test]
    fn a_message_the_runtime_wrote_into_the_user_slot_is_not_the_persons() {
        let entries: Vec<SessionEntry> = vec![
            SessionEntry::User {
                content: "configuración inyectada".into(),
                ts: "2026-12-09T10:00:00Z".into(),
                kind: Some("injected".into()),
            },
            SessionEntry::User {
                content: "configuración mía".into(),
                ts: "2026-12-09T10:00:01Z".into(),
                kind: None,
            },
        ];
        let fragments = fragments_in_entries(&entries, "configuracion", 10);
        assert_eq!(fragments.len(), 1);
        assert_eq!(fragments[0].role, "user");
        assert_eq!(
            fragments[0].message_index, 0,
            "an entry that is not shown does not advance the message index"
        );
    }

    // ---- the scan ----------------------------------------------------------

    #[test]
    fn conversations_are_found_and_grouped_by_session() {
        let dir = tempfile::tempdir().unwrap();
        session(dir.path(), "s-uno", "Servidor casero", "2026-12-09T10:00:00Z", |s| {
            user(s, "¿cómo va la configuración del proxy?", "2026-12-09T09:00:00Z");
            assistant(s, "La configuración del proxy está en el perfil.", "2026-12-09T09:00:01Z");
        });
        session(dir.path(), "s-dos", "Otra charla", "2026-12-09T11:00:00Z", |s| {
            user(s, "configuración del TLS", "2026-12-09T10:30:00Z");
        });

        let results = search_sessions_in_dir(dir.path(), "CONFIGURACIÓN", DEFAULT_LIMIT);

        assert_eq!(results.len(), 2, "{results:?}");
        // The most recent conversation first.
        assert_eq!(results[0].session_id, "s-dos");
        assert_eq!(results[0].title, "Otra charla");
        assert_eq!(results[1].session_id, "s-uno");
        assert_eq!(results[1].fragments.len(), 2, "the question and the answer");
        assert_eq!(results[1].fragments[0].role, "user");
        assert_eq!(results[1].fragments[1].role, "assistant");
    }

    #[test]
    fn a_temporary_chat_is_not_searchable() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::new_in_dir(dir.path(), "s-efimera").unwrap();
        store
            .append_ephemeral_metadata(true)
            .expect("ephemeral marker");
        user(&mut store, "configuración de la efímera", "2026-12-09T10:00:00Z");
        drop(store);
        blazer_core::update_session_index_in_dir(
            dir.path(),
            "s-efimera",
            None,
            Some("Efímera"),
            None,
            None,
        )
        .unwrap();

        assert!(search_sessions_in_dir(dir.path(), "configuracion", DEFAULT_LIMIT).is_empty());
    }

    #[test]
    fn an_archived_conversation_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        session(dir.path(), "s-archivada", "Vieja", "2026-12-01T10:00:00Z", |s| {
            user(s, "configuración de la vieja", "2026-12-01T09:00:00Z");
        });
        let marker = crate::sessions::archived_marker_path(dir.path(), "s-archivada");
        std::fs::write(&marker, "{}").unwrap();

        assert!(search_sessions_in_dir(dir.path(), "configuracion", DEFAULT_LIMIT).is_empty());
    }

    #[test]
    fn the_total_limit_stops_the_scan() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..4 {
            let id = format!("s-{n}");
            let updated = format!("2026-12-0{}T10:00:00Z", n + 1);
            let inner = updated.clone();
            session(dir.path(), &id, "Charla", &updated, |s| {
                user(s, "configuración uno", &inner);
                user(s, "configuración dos", &inner);
            });
        }
        let results = search_sessions_in_dir(dir.path(), "configuracion", 5);
        let total: usize = results.iter().map(|r| r.fragments.len()).sum();
        assert_eq!(total, 5, "the limit is fragments, not sessions: {results:?}");
        assert_eq!(results.len(), 3, "two, two and one fill the budget");
    }

    #[test]
    fn a_word_nobody_said_finds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        session(dir.path(), "s-uno", "Servidor", "2026-12-09T10:00:00Z", |s| {
            user(s, "hablamos del proxy", "2026-12-09T09:00:00Z");
        });
        assert!(search_sessions_in_dir(dir.path(), "kubernetes", DEFAULT_LIMIT).is_empty());
    }

    #[test]
    fn one_letter_is_not_a_search() {
        let dir = tempfile::tempdir().unwrap();
        session(dir.path(), "s-uno", "Servidor", "2026-12-09T10:00:00Z", |s| {
            user(s, "a b c", "2026-12-09T09:00:00Z");
        });
        assert!(search_sessions_in_dir(dir.path(), "a", DEFAULT_LIMIT).is_empty());
    }
}
