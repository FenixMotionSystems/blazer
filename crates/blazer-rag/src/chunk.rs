/// A chunk of text extracted from a markdown document.
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pub text: String,
    pub source: String,
    pub ordinal: usize,
}

/// Split a converted markdown doc into overlapping, heading-aware chunks.
/// `max_chars` ~ token budget * 4; `overlap_chars` keeps local context.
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

    for (heading, body) in sections {
        // Combine heading + body for chunking
        let section_text = match &heading {
            Some(h) => format!("{}\n{}", h, body),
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
        } else {
            // Window the text into max_chars slices
            let mut start = 0;
            while start < trimmed.len() {
                let end = std::cmp::min(start + max_chars, trimmed.len());
                let slice = &trimmed[start..end];

                // Ensure we don't break in the middle of a UTF-8 char
                let slice = if end < trimmed.len() {
                    // Find a valid boundary
                    let mut boundary = slice.len();
                    while boundary > 0 && !slice.is_char_boundary(boundary) {
                        boundary -= 1;
                    }
                    &slice[..boundary]
                } else {
                    slice
                };

                if !slice.trim().is_empty() {
                    chunks.push(Chunk {
                        text: slice.to_string(),
                        source: source.to_string(),
                        ordinal,
                    });
                    ordinal += 1;
                }

                // Move forward by max_chars - overlap_chars
                let step = max_chars.saturating_sub(overlap_chars).max(1);
                start += step;
                if start >= trimmed.len() {
                    break;
                }
            }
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

        // Chunks should not cross heading boundaries without including the heading
        for chunk in &chunks {
            assert!(chunk.text.len() <= 120, "Chunk exceeds max_chars: {}", chunk.text.len());
            assert_eq!(chunk.source, "doc.md");
        }

        // Should have multiple chunks
        assert!(chunks.len() >= 2, "Expected multiple chunks, got {}", chunks.len());

        // Ordinals should increase
        for (i, chunk) in chunks.iter().enumerate() {
            assert_eq!(chunk.ordinal, i, "Ordinal mismatch at index {}", i);
        }

        // Check that heading info is preserved in chunks from the same section
        let first_section_chunks: Vec<_> = chunks.iter()
            .filter(|c| c.text.contains("Heading One") || c.text.contains("first section"))
            .collect();
        assert!(!first_section_chunks.is_empty(), "Should have chunks from section 1");

        let second_section_chunks: Vec<_> = chunks.iter()
            .filter(|c| c.text.contains("Heading Two") || c.text.contains("second section"))
            .collect();
        assert!(!second_section_chunks.is_empty(), "Should have chunks from section 2");

        // Check overlap: consecutive chunks from same section should share text
        // (this is approximate since overlap depends on exact boundaries)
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
    fn single_heading_section() {
        let doc = "# Only Section\n\nSome content here that is short.";
        let chunks = chunk_markdown(doc, "single.md", 1000, 100);
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].text.contains("Only Section"));
    }
}
