/// A chunk of text extracted from a markdown document.
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pub text: String,
    pub source: String,
    pub ordinal: usize,
}

/// Largest char boundary `<= i`, so slicing at the result never panics on
/// multibyte UTF-8. (`str::floor_char_boundary` is still unstable.)
fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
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
            .map_or(true, |next| next.is_whitespace());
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
pub(crate) fn split_point(s: &str, max: usize) -> usize {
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

/// Where the next window starts, given the previous one ended at `end`.
/// Snapped forward to the start of a word so a chunk never *begins* mid-word
/// either — the overlap exists to carry context, not to repeat half a token.
fn resume_point(s: &str, end: usize, overlap: usize) -> usize {
    let target = floor_char_boundary(s, end.saturating_sub(overlap));
    if target == 0 {
        return 0;
    }
    // Walk forward off the middle of a word, but never past `end` (that would
    // drop the overlap entirely, or worse, skip content).
    let mut i = target;
    while i < end && !s.is_char_boundary(i) {
        i += 1;
    }
    match s[i..end].char_indices().find(|(_, c)| c.is_whitespace()) {
        Some((off, c)) => i + off + c.len_utf8(),
        None => i,
    }
}

/// A section whose body is empty carries no information, only a title. Left on
/// its own it becomes a chunk that scores well on topic (it is *all* title) and
/// answers nothing — a pure retrieval slot leak. Merge it into the following
/// section as a breadcrumb instead, so `## Detail` arrives as `# Guide\n## Detail`.
fn merge_empty_sections(sections: Vec<(Option<String>, String)>) -> Vec<(Option<String>, String)> {
    let mut merged: Vec<(Option<String>, String)> = Vec::with_capacity(sections.len());
    let mut carried: Vec<String> = Vec::new();

    for (heading, body) in sections {
        if body.trim().is_empty() {
            if let Some(h) = heading {
                carried.push(h);
            }
            continue;
        }
        let heading = match (carried.is_empty(), heading) {
            (true, h) => h,
            (false, Some(h)) => {
                carried.push(h);
                Some(std::mem::take(&mut carried).join("\n"))
            }
            (false, None) => Some(std::mem::take(&mut carried).join("\n")),
        };
        carried.clear();
        merged.push((heading, body));
    }

    // Trailing headings with no body at all: keep them rather than lose content,
    // but only as one combined chunk.
    if !carried.is_empty() {
        merged.push((Some(carried.join("\n")), String::new()));
    }
    merged
}

/// Split a converted markdown doc into overlapping, heading-aware chunks.
/// `max_chars` is a byte budget (see `engine::max_chunk_chars`); `overlap_chars`
/// keeps local context across a split.
pub fn chunk_markdown(
    markdown: &str,
    source: &str,
    max_chars: usize,
    overlap_chars: usize,
) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut ordinal = 0;

    // Split into sections on heading lines (lines starting with #)
    let mut sections: Vec<(Option<String>, String)> = Vec::new();
    let mut current_heading: Option<String> = None;
    let mut current_body = String::new();

    for line in markdown.lines() {
        if line.starts_with('#') {
            // Save previous section
            if !current_body.is_empty() || current_heading.is_some() {
                sections.push((current_heading.take(), current_body.clone()));
                current_body.clear();
            }
            current_heading = Some(line.to_string());
        } else {
            current_body.push_str(line);
            current_body.push('\n');
        }
    }
    // Push the last section
    if !current_body.is_empty() || current_heading.is_some() {
        sections.push((current_heading, current_body));
    }

    // If no sections found (no headings), treat the whole doc as one section
    if sections.is_empty() && !markdown.trim().is_empty() {
        sections.push((None, markdown.to_string()));
    }

    for (heading, body) in merge_empty_sections(sections) {
        let section_text = match &heading {
            Some(h) if !body.trim().is_empty() => format!("{}\n{}", h, body),
            Some(h) => h.clone(),
            None => body,
        };

        let trimmed = section_text.trim();
        if trimmed.is_empty() {
            continue;
        }

        if trimmed.len() <= max_chars {
            chunks.push(Chunk {
                text: trimmed.to_string(),
                source: source.to_string(),
                ordinal,
            });
            ordinal += 1;
            continue;
        }

        // Long section: window it, repeating the heading on every window so a
        // chunk retrieved from the middle still says which section it came from.
        // Skipped when the heading would eat the budget it is supposed to label.
        let prefix = heading
            .as_deref()
            .filter(|h| h.len() * 3 < max_chars)
            .map(|h| format!("{h}\n"))
            .unwrap_or_default();
        let budget = max_chars.saturating_sub(prefix.len()).max(1);

        let mut start = 0;
        while start < trimmed.len() {
            let end = start + split_point(&trimmed[start..], budget);
            let slice = &trimmed[start..end];
            if !slice.trim().is_empty() {
                // The first window already opens with the heading.
                let text = if start == 0 || prefix.is_empty() {
                    slice.to_string()
                } else {
                    format!("{prefix}{slice}")
                };
                chunks.push(Chunk {
                    text,
                    source: source.to_string(),
                    ordinal,
                });
                ordinal += 1;
            }
            if end >= trimmed.len() {
                break;
            }
            let next = start + resume_point(&trimmed[start..], end - start, overlap_chars);
            start = if next > start { next } else { end };
        }
    }

    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_headings_with_overlap() {
        let doc = "# Heading One\n\nThis is the first section with enough content to exceed a small max chars limit. It has multiple sentences to ensure we get proper chunks.\n\nMore text in section one to make it longer.\n\n## Heading Two\n\nThis is the second section also with plenty of content to fill multiple chunks and test the overlap behavior correctly.\n\nEven more text in the second section to ensure coverage.\n";

        let chunks = chunk_markdown(doc, "doc.md", 120, 20);

        for chunk in &chunks {
            assert!(
                chunk.text.len() <= 120,
                "Chunk exceeds max_chars: {}",
                chunk.text.len()
            );
            assert_eq!(chunk.source, "doc.md");
        }

        assert!(
            chunks.len() >= 2,
            "Expected multiple chunks, got {}",
            chunks.len()
        );

        for (i, chunk) in chunks.iter().enumerate() {
            assert_eq!(chunk.ordinal, i, "Ordinal mismatch at index {}", i);
        }

        let first_section_chunks: Vec<_> = chunks
            .iter()
            .filter(|c| c.text.contains("Heading One") || c.text.contains("first section"))
            .collect();
        assert!(
            !first_section_chunks.is_empty(),
            "Should have chunks from section 1"
        );

        let second_section_chunks: Vec<_> = chunks
            .iter()
            .filter(|c| c.text.contains("Heading Two") || c.text.contains("second section"))
            .collect();
        assert!(
            !second_section_chunks.is_empty(),
            "Should have chunks from section 2"
        );
    }

    #[test]
    fn short_doc_is_single_chunk() {
        let doc = "# Short Doc\n\nJust a few words.";
        let chunks = chunk_markdown(doc, "short.md", 1000, 100);

        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].source, "short.md");
        assert_eq!(chunks[0].ordinal, 0);
        assert!(chunks[0].text.contains("Short Doc"));
        assert!(chunks[0].text.contains("Just a few words."));
    }

    #[test]
    fn empty_doc_returns_no_chunks() {
        let chunks = chunk_markdown("", "empty.md", 100, 10);
        assert!(chunks.is_empty());
    }

    #[test]
    fn windows_multibyte_utf8_without_panic() {
        // Spanish accents + emoji, longer than max_chars so it windows. The old
        // byte-offset slicing panicked here ("byte index is not a char boundary").
        let doc = "# Título de sección\n\n".to_string()
            + &"Árboles, niños, camión, corazón — ñoño. 🔥🚀 ".repeat(40);
        let chunks = chunk_markdown(&doc, "es.md", 50, 10);
        assert!(!chunks.is_empty());
        for c in &chunks {
            assert!(c.text.len() <= 50, "chunk over budget: {}", c.text.len());
            assert_eq!(c.source, "es.md");
        }
        for (i, c) in chunks.iter().enumerate() {
            assert_eq!(c.ordinal, i);
        }
    }

    #[test]
    fn single_heading_section() {
        let doc = "# Only Section\n\nSome content here that is short.";
        let chunks = chunk_markdown(doc, "single.md", 1000, 100);
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].text.contains("Only Section"));
    }

    // ── Boundary quality ─────────────────────────────────────────────────────

    /// The defect this file was rewritten for: a byte budget alone cuts words in
    /// half, so a chunk could end in `"ho"` and the next begin with `"la"`.
    #[test]
    fn never_splits_a_word_in_half() {
        let doc = "palabra ".repeat(400);
        let chunks = chunk_markdown(&doc, "plain.txt", 200, 20);
        assert!(chunks.len() > 1, "should have windowed");
        for c in &chunks {
            let t = c.text.trim();
            for piece in [t.split_whitespace().next(), t.split_whitespace().last()] {
                let piece = piece.unwrap_or("");
                assert!(
                    piece.is_empty() || piece == "palabra",
                    "chunk edge cut a word: {piece:?} in {t:?}"
                );
            }
        }
    }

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

    /// One token longer than the whole budget has no boundary to find; the hard
    /// character cut must still fire rather than loop or panic.
    #[test]
    fn falls_back_to_a_hard_cut_when_there_is_no_boundary() {
        let doc = "A".repeat(500);
        let chunks = chunk_markdown(&doc, "blob.txt", 100, 10);
        assert!(chunks.len() >= 5);
        for c in &chunks {
            assert!(c.text.len() <= 100);
        }
        let joined: String = chunks.iter().map(|c| c.text.as_str()).collect();
        assert!(joined.len() >= 500, "no content may be lost");
    }

    // ── Heading handling ─────────────────────────────────────────────────────

    /// A heading with no body used to become its own chunk. Being pure title it
    /// scored high on any query about the topic while answering nothing, wasting
    /// a slot in every batch.
    #[test]
    fn heading_only_sections_merge_into_the_next_one() {
        let doc = "# Guia\n\n## Instalacion\n\nEjecuta el instalador y espera.";
        let chunks = chunk_markdown(doc, "g.md", 1000, 100);
        assert_eq!(chunks.len(), 1, "expected one merged chunk: {chunks:?}");
        let t = &chunks[0].text;
        assert!(t.contains("# Guia"), "breadcrumb lost: {t}");
        assert!(t.contains("## Instalacion"));
        assert!(t.contains("Ejecuta el instalador"));
    }

    /// Windows past the first used to lose their heading entirely, so a chunk
    /// retrieved from the middle of a long section arrived unlabelled.
    #[test]
    fn every_window_of_a_long_section_carries_its_heading() {
        let doc = format!(
            "## Protocolo de arranque\n\n{}",
            "detalle tecnico ".repeat(60)
        );
        let chunks = chunk_markdown(&doc, "p.md", 300, 30);
        assert!(chunks.len() > 2, "expected several windows");
        for (i, c) in chunks.iter().enumerate() {
            assert!(
                c.text.contains("## Protocolo de arranque"),
                "window {i} lost its heading: {:?}",
                &c.text[..c.text.len().min(60)]
            );
            assert!(c.text.len() <= 300);
        }
    }

    /// A heading that would eat its own budget is not worth repeating.
    #[test]
    fn oversized_heading_is_not_repeated_on_every_window() {
        let heading = format!("## {}", "titulo largisimo ".repeat(8));
        let doc = format!("{heading}\n\n{}", "cuerpo del texto ".repeat(40));
        let chunks = chunk_markdown(&doc, "h.md", 120, 12);
        assert!(chunks.len() > 2);
        for c in &chunks {
            assert!(c.text.len() <= 120, "over budget: {}", c.text.len());
        }
    }

    // ── Public truncation helper ─────────────────────────────────────────────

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

    #[test]
    fn no_chunk_starts_or_ends_with_a_partial_word_in_spanish() {
        let doc = "# Configuración\n\n".to_string()
            + &"El módulo de simulación envía telemetría continuamente. ".repeat(30);
        let chunks = chunk_markdown(&doc, "es.md", 250, 25);
        assert!(chunks.len() > 2);
        let known: std::collections::HashSet<&str> = [
            "#",
            "Configuración",
            "El",
            "módulo",
            "de",
            "simulación",
            "envía",
            "telemetría",
            "continuamente.",
        ]
        .into_iter()
        .collect();
        for c in &chunks {
            for w in [
                c.text.split_whitespace().next(),
                c.text.split_whitespace().last(),
            ]
            .into_iter()
            .flatten()
            {
                assert!(known.contains(w), "partial word at a chunk edge: {w:?}");
            }
        }
    }
}
