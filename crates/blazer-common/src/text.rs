//! Cutting text where it means something.
//!
//! Every place text is shortened before a model or a person sees it — a chunk
//! for the embedder, a truncated document, a fetched web page, the preview of a
//! command's output — the naive cut is a byte or character slice, and it ends
//! inside a word: `"…the configuration val"`. That reads as corruption rather
//! than as a deliberate cut, and invites a model to complete the fragment it was
//! handed instead of asking for the rest.
//!
//! This module is the single implementation of "cut somewhere meaningful". It
//! lives in `blazer-common` because the callers are spread across the RAG
//! engine, the server's attachment handling and the core's web/exec tools, and
//! a subtle algorithm duplicated three times drifts.

/// Largest char boundary `<= i`, so slicing at the result never panics on
/// multibyte UTF-8. (`str::floor_char_boundary` is still unstable.)
pub fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// A name as a file or a URL can carry it: lowercase ASCII letters and digits,
/// with a dash wherever there was anything else. Empty when nothing is left.
pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut last_was_dash = false;
    for c in name.chars() {
        // Transliterate common accented Latin chars to ASCII so Spanish names
        // (Niño, Café, Diseño) keep their letters instead of losing them.
        let mapped = match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' | 'Á' | 'À' | 'Ä' | 'Â' | 'Ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'Ó' | 'Ò' | 'Ö' | 'Ô' | 'Õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            'ç' | 'Ç' => 'c',
            other => other,
        };
        if mapped.is_ascii_alphanumeric() {
            slug.push(mapped.to_ascii_lowercase());
            last_was_dash = false;
        } else if !last_was_dash {
            slug.push('-');
            last_was_dash = true;
        }
    }
    slug.trim_matches('-').to_string()
}

/// Offset just past the last `c` in `s` for which `c` is one of `marks` AND is
/// followed by whitespace (or ends the slice). Requiring the trailing space is
/// what keeps `v1.2`, `3.5s` or `main.rs` from being read as sentence ends.
fn rfind_break(s: &str, marks: &[char]) -> Option<usize> {
    let mut best = None;
    for (i, c) in s.char_indices() {
        if !marks.contains(&c) {
            continue;
        }
        let after = i + c.len_utf8();
        let followed_by_space = s[after..]
            .chars()
            .next()
            .is_none_or(|next| next.is_whitespace());
        if followed_by_space {
            best = Some(after);
        }
    }
    best
}

/// Byte offset at which to cut `s` so the first piece is at most `max` bytes,
/// choosing the most meaningful boundary available.
///
/// Cutting on a raw byte budget produces chunks that end mid-word — `"hola"`
/// arriving as `"ho"` — which is noise for the embedder and reads as corruption
/// to whoever gets the chunk. So the cut walks down a preference ladder:
/// paragraph, line, sentence, clause, word, and only then a hard character
/// boundary.
///
/// Each tier has its own minimum fill, because a short chunk is only worth it
/// when the boundary buys something. A paragraph break is a real semantic unit,
/// so it is worth taking at a quarter of the budget; a mere word boundary is
/// worth nothing extra, so it must sit near the end or it just wastes space.
/// The hard boundary is the final fallback and only fires for content with no
/// boundaries at all inside the budget (a base64 blob, a minified line, a URL).
pub fn split_point(s: &str, max: usize) -> usize {
    if s.len() <= max {
        return s.len();
    }
    let hard = floor_char_boundary(s, max);
    let window = &s[..hard];

    // Paragraph, then line: markdown's own structure beats punctuation.
    if let Some(i) = window.rfind("\n\n") {
        if i + 2 > max / 4 {
            return i + 2;
        }
    }
    if let Some(i) = window.rfind('\n') {
        if i + 1 > max / 3 {
            return i + 1;
        }
    }
    // Sentence, then clause: this is the path plain `.txt` takes, since it has
    // no headings or blank lines to steer by.
    for marks in [['.', '!', '?', '…'].as_slice(), [';', ':', ','].as_slice()] {
        if let Some(i) = rfind_break(window, marks) {
            if i > max / 2 {
                return i;
            }
        }
    }
    // Any whitespace: still a real word boundary, but only near the end.
    if let Some((i, c)) = window.char_indices().rev().find(|(_, c)| c.is_whitespace()) {
        if i + c.len_utf8() > max / 2 {
            return i + c.len_utf8();
        }
    }
    hard
}

/// Longest prefix of `s` that fits in `max_bytes`, cut on the most meaningful
/// boundary available rather than mid-word.
///
/// Anywhere text is capped before reaching a model — a whole knowledge document,
/// an OCR transcript, a tool result — the naive cut is a byte or char slice, and
/// it ends the text inside a word: `"…the configuration val"`. That reads as
/// corruption and invites the model to guess at the fragment. This walks the
/// same boundary ladder the chunker uses, so a truncated document ends at a
/// paragraph, a line or at worst a whole word.
///
/// Returns the whole string when it already fits, so callers can compare
/// lengths to decide whether to append a "truncated" notice.
pub fn truncate_on_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let cut = split_point(s, max_bytes);
    let head = &s[..cut];

    // `split_point` is tuned for *windowing*, where a very short chunk is a real
    // cost, so it will accept a hard cut over an early boundary. Truncation
    // happens once and is never resumed, so the opposite trade applies: a
    // shorter clean cut always beats a longer broken one. Back off to the last
    // whole word when the ladder had to fall through.
    if head.ends_with(char::is_whitespace) || s[cut..].starts_with(char::is_whitespace) {
        return head;
    }
    match head.char_indices().rev().find(|(_, c)| c.is_whitespace()) {
        Some((i, c)) => &head[..i + c.len_utf8()],
        // No whitespace at all: one token longer than the budget. A hard cut is
        // the only option left.
        None => head,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_paragraph_then_line_then_sentence() {
        let para = "uno dos tres.\n\nSEGUNDO parrafo que sigue aqui y es largo.";
        assert_eq!(&para[..split_point(para, 40)], "uno dos tres.\n\n");

        let line = "uno dos tres cuatro cinco\nsiguiente linea que continua.";
        assert_eq!(
            &line[..split_point(line, 40)],
            "uno dos tres cuatro cinco\n"
        );

        // Plain text with no newlines at all falls to the sentence rule.
        let sent = "Primera frase completa. Segunda frase que sigue despues.";
        assert_eq!(&sent[..split_point(sent, 40)], "Primera frase completa.");
    }

    /// `v1.2` and `main.rs` are not sentence ends. Without the
    /// followed-by-whitespace rule the cut lands inside the version number.
    #[test]
    fn a_dot_inside_a_token_is_not_a_sentence_end() {
        let s = "Actualiza a la version v1.2.3 del fichero main.rs ahora mismo por favor";
        let cut = split_point(s, 40);
        let head = &s[..cut];
        assert!(!head.ends_with("v1."), "cut inside a version: {head:?}");
        assert!(!head.ends_with("main."), "cut inside a filename: {head:?}");
        assert!(head.len() <= 40);
    }

    #[test]
    fn truncate_returns_the_whole_string_when_it_fits() {
        let s = "cabe entero";
        assert_eq!(truncate_on_boundary(s, 1000), s);
        assert_eq!(truncate_on_boundary(s, s.len()), s);
    }

    #[test]
    fn truncate_never_ends_mid_word() {
        let s = "La configuración del módulo requiere un valor numérico positivo";
        for cap in 10..s.len() {
            let head = truncate_on_boundary(s, cap);
            assert!(head.len() <= cap, "over cap {cap}: {}", head.len());
            if head.len() == s.len() {
                continue;
            }
            let tail = s[head.len()..].chars().next().unwrap_or(' ');
            let ends_clean = head.ends_with(char::is_whitespace)
                || tail.is_whitespace()
                // Single oversized token: a hard cut is the only option.
                || !s[..head.len()].contains(char::is_whitespace);
            assert!(ends_clean, "cut mid-word at {cap}: {head:?}");
        }
    }

    #[test]
    fn truncate_is_char_safe_on_multibyte_input() {
        let s = "🔥🚀 ñandú corazón 🔥🚀 ñandú corazón";
        for cap in 1..s.len() {
            let head = truncate_on_boundary(s, cap);
            assert!(head.len() <= cap);
            // Slicing already proved the boundary is valid; assert it round-trips.
            assert_eq!(head, &s[..head.len()]);
        }
    }

    #[test]
    fn truncate_prefers_a_paragraph_over_a_word() {
        let s =
            "Primer parrafo corto.\n\nSegundo parrafo que continua bastante mas alla del limite.";
        let head = truncate_on_boundary(s, 50);
        assert_eq!(head, "Primer parrafo corto.\n\n");
    }
}
