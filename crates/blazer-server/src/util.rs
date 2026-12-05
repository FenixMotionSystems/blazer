use anyhow::Result;
use std::path::PathBuf;

use blazer_core::{run_git, sanitize_session_preview, sanitize_session_title};

pub(crate) fn normalize_inline_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn truncate_inline(value: &str, max_chars: usize) -> String {
    let normalized = normalize_inline_text(value);
    if normalized.chars().count() <= max_chars {
        return normalized;
    }
    format!(
        "{}…",
        normalized
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim()
    )
}

/// Try to extract a value from a line like "Title: some text" or "TITLE: some text".
pub(crate) fn extract_labeled_line(raw: &str, label: &str) -> Option<String> {
    // Accept the English label and common Spanish equivalents (the model often
    // replies in the user's language), each optionally wrapped in markdown bold
    // (`**Title:**`) or other leading punctuation/emphasis. Match on the part
    // before the first colon, after stripping `*`, `#`, `-` and whitespace.
    let label_lower = label.to_lowercase();
    let labels: Vec<&str> = match label_lower.as_str() {
        "title" => vec!["title", "título", "titulo"],
        "summary" => vec!["summary", "resumen", "sumario"],
        other => vec![other],
    };
    for line in raw.lines() {
        let Some(colon_pos) = line.find(':') else {
            continue;
        };
        let head = line[..colon_pos]
            .trim()
            .trim_matches(|c: char| {
                c == '*' || c == '#' || c == '-' || c == '_' || c.is_whitespace()
            })
            .to_lowercase();
        if labels.iter().any(|l| head == *l) {
            // Strip trailing markdown emphasis the colon may sit inside
            // (`**Title:** value` → the `**` after the colon).
            let after = line[colon_pos + 1..]
                .trim()
                .trim_start_matches(|c: char| c == '*' || c == '_' || c.is_whitespace());
            let content = normalize_inline_text(after);
            if !content.is_empty() {
                return Some(content);
            }
        }
    }
    None
}

/// Extract `<TAG>…</TAG>` content, tolerant of the sloppiness a local model
/// (e.g. qwen) emits: any case (`<title>`, `<Title>`), inner whitespace
/// (`< TITLE >`), and leaked reasoning before the real tag. Matches on a
/// lowercased, whitespace-stripped view but returns the slice from the original.
pub(crate) fn extract_meta_tag(raw: &str, tag: &str) -> Option<String> {
    let tag_lower = tag.to_lowercase();
    // Build a char-index map: for each byte offset in `raw`, the lowercase char.
    // Simpler: scan the lowercased string for `<...tag...>` allowing spaces.
    let lower = raw.to_lowercase();
    let bytes = lower.as_bytes();

    // Find an opening tag `<` [ws] tag [ws] `>` starting at or after `from`.
    let find_tag = |from: usize, closing: bool| -> Option<(usize, usize)> {
        let mut i = from;
        while let Some(rel) = lower[i..].find('<') {
            let lt = i + rel;
            let mut j = lt + 1;
            // optional slash for closing tag
            let want_slash = closing;
            let mut saw_slash = false;
            while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'/' {
                saw_slash = true;
                j += 1;
                while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                    j += 1;
                }
            }
            if saw_slash == want_slash && lower[j..].starts_with(&tag_lower) {
                let mut k = j + tag_lower.len();
                while k < bytes.len() && (bytes[k] as char).is_whitespace() {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'>' {
                    // (lt, end-after-`>`)
                    return Some((lt, k + 1));
                }
            }
            i = lt + 1;
        }
        None
    };

    let (_open_lt, open_end) = find_tag(0, false)?;
    let (close_lt, _close_end) = find_tag(open_end, true)?;
    // `open_end`/`close_lt` are byte offsets into `lower`. `to_lowercase()` can
    // change a string's byte length (e.g. 'İ' U+0130 → "i̇", +1 byte), so those
    // offsets may not line up with `raw` — a raw slice there could land mid-char
    // and panic. Use the original-case slice when the offsets still align; fall
    // back to the (boundary-safe) lowercased slice otherwise, never panicking.
    let content = match raw.get(open_end..close_lt) {
        Some(s) => normalize_inline_text(s),
        None => normalize_inline_text(&lower[open_end..close_lt]),
    };
    if content.is_empty() {
        None
    } else {
        Some(content)
    }
}

pub(crate) fn fallback_session_title(first_user: &str) -> String {
    let normalized = normalize_inline_text(first_user).to_lowercase();
    let normalized_trimmed = normalized
        .trim_start_matches(|ch: char| {
            matches!(ch, '.' | ',' | ':' | ';' | '!' | '?' | '-' | '¡' | '¿')
        })
        .trim()
        .to_string();
    let greetings = ["hola", "hello", "hi", "hey", "buenas"];
    if greetings.iter().any(|greeting| {
        normalized_trimmed == *greeting
            || normalized_trimmed.starts_with(&format!("{} ", greeting))
            || normalized_trimmed.starts_with(&format!("{}.", greeting))
            || normalized_trimmed.starts_with(&format!("{}?", greeting))
    }) {
        return "Saludo amistoso".to_string();
    }
    if normalized_trimmed.starts_with("que es ")
        || normalized_trimmed.starts_with("qué es ")
        || normalized_trimmed.starts_with("what is ")
    {
        return "Consulta conceptual".to_string();
    }
    if normalized_trimmed.contains("debug") && normalized_trimmed.contains("ui") {
        return "Debug de la UI web".to_string();
    }
    if normalized_trimmed.contains("markdown") {
        return "Test de renderizado Markdown".to_string();
    }
    if normalized_trimmed.contains("system prompt") {
        return "Inspección del system prompt".to_string();
    }
    truncate_inline(first_user, 48)
}

/// llama.cpp serves `/infill` at the root, while a provider base URL is often
/// `…/v1` (the OpenAI-compatible base). Strip a trailing `/v1` and append
/// `/infill`.
pub(crate) fn infill_url_from_base(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let root = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
    format!("{}/infill", root)
}

pub(crate) fn metadata_needs_refresh(
    session_name: &str,
    session_preview: Option<&str>,
    first_user: &str,
) -> bool {
    let normalized_name = normalize_inline_text(session_name).to_lowercase();
    let raw_title = normalize_inline_text(&truncate_inline(first_user, 60)).to_lowercase();
    let title_is_valid = sanitize_session_title(session_name).is_some();
    let preview_is_valid = session_preview.and_then(sanitize_session_preview).is_some();
    // Sessions without a preview always need metadata — covers project chats
    // and any session where ensure_session_metadata hasn't run yet.
    normalized_name.is_empty()
        || !title_is_valid
        || normalized_name == "new conversation"
        || normalized_name == "nueva conversación"
        || normalized_name == "nuevo chat"
        || normalized_name == raw_title
        || !preview_is_valid
}

pub(crate) fn copy_dir_recursive(from: &std::path::Path, to: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)?.flatten() {
        let source_path = entry.path();
        let target_path = to.join(entry.file_name());
        if source_path.is_dir() {
            copy_dir_recursive(&source_path, &target_path)?;
        } else {
            std::fs::copy(&source_path, &target_path)?;
        }
    }
    Ok(())
}

pub(crate) fn move_dir_with_fallback(from: &std::path::Path, to: &std::path::Path) -> Result<()> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_dir_recursive(from, to)?;
            std::fs::remove_dir_all(from)?;
            Ok(())
        }
    }
}

/// Resolve a chat turn's project root from its slug (`agentes-phase3-knowledge-rag`:
/// knowledge_search resolves from "the session's current project"). Returns the
/// project dir under `projects_root` when the slug is safe and the dir exists,
/// else None. Pure (no `AppState`) so it is unit-testable.
///
/// There is no second answer. A turn with no project has none: the server's own
/// folder is where its configuration lives, not a conversation's, and a coder
/// job that guessed it would clone and push in somebody else's repository
/// (107 report §6.4).
pub(crate) fn project_root_for_slug(
    projects_root: &std::path::Path,
    project: Option<&str>,
) -> Option<PathBuf> {
    project
        .map(str::trim)
        .filter(|s| !s.is_empty() && crate::sync::is_safe_slug(s))
        .map(|slug| projects_root.join(slug))
        .filter(|p| p.is_dir())
}

pub(crate) fn is_git_repo(path: &std::path::Path) -> bool {
    run_git(path, &["rev-parse", "--is-inside-work-tree"]).is_ok()
}

pub(crate) fn git_branch(path: &std::path::Path) -> Option<String> {
    run_git(path, &["branch", "--show-current"])
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bug: extract_meta_tag computed byte offsets on `raw.to_lowercase()` but sliced
    // `raw` with them. to_lowercase() can change byte length ('İ' U+0130 → "i̇", +1
    // byte), so with multi-byte content after the tag the raw slice landed mid-char
    // and panicked. Must not panic.
    #[test]
    fn extract_meta_tag_no_panic_when_lowercase_changes_byte_length() {
        let raw = "İ<title>áéíóú</title>";
        let got = extract_meta_tag(raw, "title");
        assert!(got.is_some(), "should extract without panicking: {got:?}");
        assert!(got.unwrap().contains('á'));
    }

    #[test]
    fn extract_meta_tag_common_case_preserves_original_case() {
        // No length-changing chars → original case is preserved (not lowercased).
        let raw = "<title>Hola Mundo</title>";
        assert_eq!(
            extract_meta_tag(raw, "title").as_deref(),
            Some("Hola Mundo")
        );
    }

    #[test]
    fn metadata_needs_refresh_for_unnamed_session() {
        // A session with no title and no preview always needs refresh.
        assert!(metadata_needs_refresh("", None, "hola"));
        assert!(metadata_needs_refresh("Nueva conversación", None, "hola"));
    }

    #[test]
    fn metadata_needs_refresh_when_title_matches_user_message() {
        // Title derived from first user message → needs real title.
        assert!(metadata_needs_refresh("hola", Some("preview"), "hola"));
    }

    #[test]
    fn metadata_needs_refresh_skips_already_titled_session() {
        // Session with a real LLM-generated title and preview → no refresh needed.
        assert!(!metadata_needs_refresh(
            "Saludo amistoso",
            Some("Bienvenido al asesor"),
            "hola"
        ));
    }
}
