//! What the model receives when the person cites a file with `@`.
//!
//! The decision (the maintainer, 03-12, bloque B punto 10) is that `@` means «the user
//! attaches this: read it with priority», so the file's **content** travels in
//! the message instead of a bare path the model may or may not open. This is
//! the same bargain the attachment note already makes on the server — text up
//! to its cap, the whole file still on disk for the tools — applied to the
//! files a person can see on their own machine.
//!
//! Kept in the core, and not in the TUI, because it is a contract with the
//! model: the markers (`[File 1]`) are written by the client and documented in
//! the surface prompt, and the cap is the same one the server's attachment note
//! uses. Two surfaces that disagreed about either would teach the model two
//! different languages for one sentence.
//!
//! A cited image is NOT here. It rides as an image attachment of the turn
//! (`ImageAttachment`), which is how it reaches a model that can see; this note
//! only names it, so a sentence that points at `[Image 2]` still makes sense
//! next to the text.

use std::path::Path;

/// How much of one cited file's text is inlined. The same number the server's
/// attachment note uses (`ATTACHMENT_TEXT_INJECTION_CAP` in `blazer-server`) so
/// the two paths cost a model the same context for the same document.
pub const CITATION_TEXT_LIMIT: usize = 12_000;

/// How many citations travel in one message. Past this the person is told, and
/// the extra ones are not added — a turn with fifteen documents inlined is not
/// a turn any model reads well.
pub const MAX_CITATIONS: usize = 10;

/// One file the person attached with `@`, by its path on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Citation {
    pub path: String,
}

impl Citation {
    pub fn new(path: impl Into<String>) -> Self {
        Self { path: path.into() }
    }

    /// What the note calls it: the file's own name, so the person recognizes in
    /// the transcript what they picked. The full path is printed beside it.
    pub fn name(&self) -> String {
        Path::new(&self.path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.clone())
    }
}

/// Extensions that are binary whatever their bytes look like. Checked before
/// the sniffing below because a PDF's first bytes are ASCII (`%PDF-1.4`) and a
/// short one holds no NUL early enough to give it away.
const BINARY_EXTENSIONS: &[&str] = &[
    "pdf", "docx", "xlsx", "xls", "pptx", "ppt", "odt", "ods", "odp", "zip", "gz", "tgz", "bz2",
    "xz", "7z", "rar", "tar", "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico",
    "mp3", "wav", "ogg", "oga", "opus", "flac", "m4a", "mp4", "m4v", "mov", "webm", "avi", "wmv",
    "mkv", "exe", "dll", "so", "dylib", "wasm", "bin", "ttf", "otf", "woff", "woff2", "class",
    "jar", "pyc",
];

fn extension(path: &Path) -> String {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Whether the bytes read as text a model can use.
///
/// Sniffed, not guessed from the name: a `.md` that is really an image and a
/// `NOTES` with no extension at all both exist. A NUL in the first 8 KiB, or
/// bytes that are not UTF-8, mean the answer is no.
fn looks_like_text(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(8 * 1024)];
    if head.contains(&0) {
        return false;
    }
    std::str::from_utf8(head).is_ok()
}

/// Where to cut `text` so it fits in `limit` chars without splitting a
/// character or a word. A cut in the middle of a line reads like a broken
/// document; the server's note cuts at a line end too.
fn cut_at(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    match text[..end].rfind('\n') {
        Some(newline) if newline > limit / 2 => &text[..newline],
        _ => &text[..end],
    }
}

/// The note a turn with citations appends to its message. Empty when there are
/// none, so callers can append it unconditionally.
pub fn citation_note(citations: &[Citation]) -> String {
    // One file cited twice is one file: the person clicked twice, and paying
    // for the text twice is not what they asked for.
    let mut unique: Vec<&Citation> = Vec::new();
    for citation in citations {
        if !unique.iter().any(|seen| seen.path == citation.path) {
            unique.push(citation);
        }
    }
    if unique.is_empty() {
        return String::new();
    }

    let shown = unique.len().min(MAX_CITATIONS);
    let left_out = unique.len() - shown;
    let mut note = format!(
        "The person attached {} file{} with @ in this message: read {} with priority — {} what the \
         turn is about. The text is included here, so you do not need a tool to see a document's \
         content; a file marked \"not inlined\" has to be opened with your own tools.\n",
        unique.len(),
        if unique.len() == 1 { "" } else { "s" },
        if shown == 1 { "it" } else { "them" },
        if shown == 1 { "it is" } else { "they are" }
    );

    for (index, citation) in unique.iter().take(shown).enumerate() {
        let number = index + 1;
        let marker = blazer_common::llm::file_marker(number);
        let path = Path::new(&citation.path);
        let name = citation.name();
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                note.push_str(&format!(
                    "\n{marker} {name} — could not be read: {error}. Path: {}\n",
                    citation.path
                ));
                continue;
            }
        };
        let size = bytes.len();
        let inlinable = !BINARY_EXTENSIONS.contains(&extension(path).as_str())
            && looks_like_text(&bytes);
        if !inlinable {
            note.push_str(&format!(
                "\n{marker} {name} ({size} bytes) is not inlined: it is a binary or \
                 encoded document. Read it with your tools from {} — a PDF with the page tool, \
                 anything else with the shell or with read_file when it is text.\n",
                citation.path
            ));
            continue;
        }

        let text = String::from_utf8_lossy(&bytes);
        let cut = cut_at(&text, CITATION_TEXT_LIMIT);
        let truncated = cut.len() < text.len();
        note.push_str(&format!(
            "\n{marker} {name} ({size} bytes) — {}\n",
            citation.path
        ));
        note.push_str("----- begin -----\n");
        note.push_str(cut);
        if !cut.ends_with('\n') {
            note.push('\n');
        }
        if truncated {
            note.push_str(&format!(
                "----- end (truncated at {CITATION_TEXT_LIMIT} characters) — open {} to read the \
                 rest -----\n",
                citation.path
            ));
        } else {
            note.push_str("----- end -----\n");
        }
    }

    if left_out > 0 {
        note.push_str(&format!(
            "\n{left_out} more file{} were cited and left out: {MAX_CITATIONS} is the most one \
             message carries. Ask the person which they meant.\n",
            if left_out == 1 { "" } else { "s" }
        ));
    }
    note
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, body: &[u8]) -> String {
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write");
        path.to_string_lossy().into_owned()
    }

    /// The whole point of the change: the text is in the message, and the note
    /// says in words what `@` meant, so the model does not treat it as a stray
    /// filename it can ignore.
    #[test]
    fn the_text_travels_and_the_note_says_to_read_it_with_priority() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(&dir.path(), "informe.md", b"# Informe\n\nTodo bien.\n");

        let note = citation_note(&[Citation::new(&path)]);

        assert!(note.contains("read"), "the instruction is missing: {note}");
        assert!(
            note.to_lowercase().contains("priority"),
            "the note has to say it goes first: {note}"
        );
        assert!(note.contains("# Informe"), "the content is missing: {note}");
        assert!(note.contains("Todo bien."), "{note}");
        assert!(
            note.contains("[File 1]"),
            "the marker the sentence points at is missing: {note}"
        );
        assert!(note.contains("informe.md"), "{note}");
        assert!(note.contains(&path), "the path stays for the tools: {note}");
    }

    /// A big file is cut at the cap and says where the rest is. A note that
    /// silently stopped would read as the whole document.
    #[test]
    fn a_long_file_is_cut_at_the_cap_and_points_at_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let token = "linea-de-relleno\n";
        let body = token.repeat(2_000);
        let path = write(&dir.path(), "largo.txt", body.as_bytes());

        let note = citation_note(&[Citation::new(&path)]);

        let inlined = note.matches(token).count() * token.len();
        assert!(inlined > 0, "nothing was inlined: {note}");
        assert!(
            inlined <= CITATION_TEXT_LIMIT,
            "more than the cap was inlined: {inlined} chars"
        );
        assert!(
            note.to_lowercase().contains("truncated"),
            "it has to say it was cut: {note}"
        );
        assert!(note.contains(&path), "{note}");
    }

    /// A PDF is what it is today: the model gets the file and a tool, not a
    /// page of binary noise decoded as text.
    #[test]
    fn a_pdf_is_not_inlined_and_says_how_to_open_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(&dir.path(), "contrato.pdf", b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n");

        let note = citation_note(&[Citation::new(&path)]);

        assert!(
            !note.contains("PDF-1.4"),
            "binary bytes were inlined: {note}"
        );
        assert!(note.contains("contrato.pdf"), "{note}");
        assert!(note.contains(&path), "{note}");
        assert!(
            note.to_lowercase().contains("read"),
            "it has to point at a way to read it: {note}"
        );
    }

    /// The caller appends the note to every message that has citations; with
    /// none it must add nothing at all — not a header, not a newline.
    #[test]
    fn no_citations_add_nothing() {
        assert!(citation_note(&[]).is_empty());
    }

    /// The limit is a limit, and it is said out loud in the same note instead
    /// of the eleventh file quietly disappearing.
    #[test]
    fn only_ten_travel_and_the_rest_is_announced() {
        let dir = tempfile::tempdir().unwrap();
        let citations: Vec<Citation> = (0..12)
            .map(|n| Citation::new(write(&dir.path(), &format!("n{n}.md"), b"contenido\n")))
            .collect();

        let note = citation_note(&citations);

        assert!(note.contains("[File 10]"), "{note}");
        assert!(!note.contains("[File 11]"), "{note}");
        assert!(note.contains("n9.md"), "{note}");
        assert!(!note.contains("n11.md"), "{note}");
        assert!(
            note.contains("2 more"),
            "the note says how many were left out: {note}"
        );
    }

    /// Two citations of the same file are one file: the person clicked twice,
    /// and paying for the text twice is not what they asked for.
    #[test]
    fn the_same_file_twice_is_one_citation() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(&dir.path(), "notas.md", b"una vez\n");
        let note = citation_note(&[Citation::new(&path), Citation::new(&path)]);
        assert_eq!(note.matches("una vez").count(), 1, "{note}");
        assert!(!note.contains("[File 2]"), "{note}");
    }
}
