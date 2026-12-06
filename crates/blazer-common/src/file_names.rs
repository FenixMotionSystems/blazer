//! The name a file is downloaded under, and the header that carries it.
//!
//! Three surfaces name the same file: the `Content-Disposition` of the two
//! download endpoints (`blazer-server`), the wire attachment `name` the web
//! feeds straight into `a.download` (`blazer-core`), and the stored name on
//! disk that both start from (`blazer-server`, `blazer-core`). Every one of
//! them used to decide the extension on its own, and a live bug (2026-07-12)
//! came from exactly that: a label without an extension downloaded as a "file
//! of unknown type" on Windows. The rule lives here so they cannot disagree.
//!
//! The 06-12 live bug had two halves, and both are why this module exists:
//!
//! - **An extension in the middle of the label.** The agent published
//!   `M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)`.
//!   `Path::extension` on that label is `ipynb (Opción B, validado en
//!   simulación)`, which is not `ipynb`, so the download name grew a second
//!   extension (06-12).
//! - **Raw UTF-8 in `filename=`.** Some characters cannot be written in a
//!   quoted-string at all, so the non-ASCII name travels in `filename*=…`
//!   (RFC 6266/5987) beside an ASCII-only `filename=` for whatever does not
//!   read the starred one. A browser that gets neither picks a name of its own.

use std::path::Path;

/// Compound extensions kept whole. `Path::extension` returns only the segment
/// after the last dot, so a `.tar.gz` was published as `.gz` — which hides that
/// it is a tarball and makes the download open with the wrong tool.
const COMPOUND_EXTENSIONS: &[&str] = &[
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz4", ".user.js", ".d.ts",
];

/// Windows rejects these out of hand, and the two separators are how a
/// suggested name walks out of the folder it was meant for.
const FORBIDDEN_IN_NAME: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// A name that is safe on every filesystem: Unicode letters and digits, dots,
/// underscores and dashes, and nothing else.
///
/// Still a whitelist — nothing unexpected reaches the filesystem. It just stops
/// being an ASCII-only one: `is_alphanumeric` covers Unicode letters and digits,
/// so "librería" survives instead of arriving as "librer_a". Restricting to A-Z
/// mangled every language that isn't English for no safety benefit, since path
/// separators and control characters are excluded either way.
pub fn sanitize_file_name(name: &str) -> String {
    let sanitized = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    // Dots survive the whitelist because real extensions need them, which means
    // ".." survives it too — and `artifacts_dir.join("..")` is the parent
    // directory, not a file. Anything that is only dots and underscores carries
    // no name, so treat it the same as an empty one.
    if sanitized
        .trim_matches(|ch| ch == '_' || ch == '.')
        .is_empty()
    {
        return "artifact.bin".to_string();
    }
    sanitized
}

/// Extension to preserve for `name`, compound ones included, without the dot.
///
/// Borrowed from `name` rather than built from the table, so the caller's own
/// casing survives: `Backup.TAR.GZ` keeps `TAR.GZ` instead of being rewritten
/// to lowercase. The index arithmetic is safe because every entry in
/// [`COMPOUND_EXTENSIONS`] is ASCII, so lowercasing cannot change byte length.
pub fn preserved_extension(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    if let Some(compound) = COMPOUND_EXTENSIONS
        .iter()
        .find(|ext| lower.ends_with(*ext) && lower.len() > ext.len())
    {
        // `+ 1` drops the leading dot, matching `Path::extension`.
        return Some(&name[name.len() - compound.len() + 1..]);
    }
    Path::new(name)
        .extension()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
}

/// The name an artifact is stored under: the label the agent chose (or the
/// source file's own name), sanitised and always ending in the source file's
/// real extension.
///
/// A stored name without its extension is what made the download endpoint
/// serve the wrong type and hand the browser a name it had to invent
/// (2026-07-12). An extension the label already carries in the middle — an
/// `.ipynb` followed by "(Opción B…)" — is dropped there and appended once, at
/// the end, so `Path::extension` and every MIME guess agree on what the file is.
pub fn artifact_stored_name(source_name: &str, label: Option<&str>) -> String {
    // Called with the source's file name by one surface and with its whole path
    // by the other; a path is never a name, so take the last component.
    let source_name = Path::new(source_name)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(source_name);
    let extension = preserved_extension(source_name).unwrap_or_default();
    let mut base = label
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(sanitize_file_name)
        .unwrap_or_else(|| sanitize_file_name(source_name));
    // Trailing underscores are the label's own punctuation, sanitised. They
    // carry no information and hide the extension: "Informe (.md)" became
    // `Informe__.md_`, whose MIME guess read `md_` (2026-10-21).
    while base.ends_with('_') {
        base.pop();
    }
    // A name ending in a dot or a space is invalid on Windows.
    base = base.trim_end_matches(['.', ' ']).to_string();
    if base.trim_matches(['.', '_']).is_empty() {
        base = "artifact.bin".to_string();
    }
    if extension.is_empty() {
        return base;
    }
    if base
        .to_ascii_lowercase()
        .ends_with(&format!(".{}", extension.to_ascii_lowercase()))
    {
        return base;
    }
    let base = strip_extension_mentions(&base, extension);
    format!("{}.{extension}", collapse_underscores(&base))
}

/// Sanitising punctuation into `_` leaves `B__validado` where the label had a
/// comma and a space. One separator reads the same and names the file.
fn collapse_underscores(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch == '_' && out.ends_with('_') {
            continue;
        }
        out.push(ch);
    }
    out
}

/// The user-facing name a published artifact should carry: the human label the
/// agent chose, but always ending in the stored file's real extension, and
/// carrying that extension exactly once.
///
/// The label is frequently chosen with no extension (e.g. "PowerToys Components
/// Overview"), while the stored file always keeps one; a name built from the
/// bare label landed on Windows/macOS as an extension-less "file of unknown
/// type" (live bug 2026-07-12). It can also carry the extension in the middle,
/// followed by a parenthetical: `M11_EC_ejercicio_LLM_alumno.ipynb (Opción B,
/// validado en simulación)` downloaded as `…simulación).ipynb__Opci_n_B_…`
/// because the tail sanitised into the stored name was read as the extension
/// (live bug 06-12). Two separate code paths compute this name — the download
/// `Content-Disposition` header (blazer-server) and the wire attachment `name`
/// that drives the browser's `a.download` (blazer-core) — so it lives here, to
/// keep them from diverging.
pub fn artifact_download_name(label: Option<&str>, stored_name: &str) -> String {
    let chosen = label.map(str::trim).filter(|value| !value.is_empty());
    let extension = download_extension(chosen, stored_name);
    let base = chosen.unwrap_or(stored_name);
    let stem = match extension.as_deref() {
        Some(extension) => clean_download_name(&strip_extension_mentions(base, extension)),
        None => clean_download_name(base),
    };
    let stem = if stem.is_empty() {
        "download".to_string()
    } else {
        stem
    };
    match extension {
        Some(extension)
            if !stem
                .to_ascii_lowercase()
                .ends_with(&format!(".{}", extension.to_ascii_lowercase())) =>
        {
            format!("{stem}.{extension}")
        }
        _ => stem,
    }
}

/// A complete `Content-Disposition` value for `file_name`.
///
/// `filename=` is a quoted-string: it cannot carry non-ASCII, and a raw `"` or
/// a newline in it is header injection. So the real name goes percent-encoded
/// in `filename*=UTF-8''…` (RFC 6266/5987, read by Chrome, Firefox, Safari and
/// Edge), with an ASCII-only transliteration in `filename=` for everything
/// else. The starred parameter is omitted when there is nothing to encode, so
/// plain-ASCII downloads keep the header they always had.
pub fn content_disposition(disposition: &str, file_name: &str) -> String {
    let name = clean_download_name(file_name);
    let ascii = ascii_file_name(&name);
    let fallback = if ascii.is_empty() {
        match preserved_extension(&name).filter(|extension| is_extension_like(extension)) {
            Some(extension) => format!("download.{extension}"),
            None => "download".to_string(),
        }
    } else {
        ascii
    };
    if name.is_ascii() {
        format!("{disposition}; filename=\"{fallback}\"")
    } else {
        format!(
            "{disposition}; filename=\"{fallback}\"; filename*=UTF-8''{}",
            rfc5987(&name)
        )
    }
}

/// The extension the file really has, wherever its name mentions it.
fn download_extension(label: Option<&str>, stored_name: &str) -> Option<String> {
    // The stored name is the file that exists, so its trailing extension wins —
    // unless that trailing segment is not an extension at all. Sanitising a
    // label's punctuation into the stored name turns "….ipynb (Opción B…)" into
    // `…ipynb__Opci_n_B__…`, whose `Path::extension` is all of that.
    if let Some(extension) = preserved_extension(stored_name).filter(|ext| is_extension_like(ext)) {
        return Some(extension.to_string());
    }
    label.and_then(extension_in_name)
}

/// Whether a dot-segment reads like a file extension: letters and digits (a
/// compound `tar.gz` included), short, and with at least one letter so that
/// `informe v1.2` does not turn its version number into one.
fn is_extension_like(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 12
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '.')
        && value.chars().any(|ch| ch.is_ascii_alphabetic())
        && !value.starts_with('.')
        && !value.ends_with('.')
}

/// The extension `name` mentions, wherever it mentions it.
///
/// A label is written for a person, not for a filesystem, so the extension can
/// sit in the middle: `M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en
/// simulación)`. The last one mentioned is the one that counts (`final.v2.pdf`
/// is a PDF, and `.tar.gz` is kept whole rather than read as `.gz`).
fn extension_in_name(name: &str) -> Option<String> {
    let mut found: Option<String> = None;
    let mut index = 0;
    while let Some(offset) = name[index..].find('.') {
        let dot = index + offset;
        let after = dot + 1;
        // A leading dot marks a hidden file, not an extension: `.gitignore` is
        // a name, not a document whose type is `gitignore`.
        if dot == 0 {
            index = after;
            continue;
        }
        let tail = &name[after..];
        let tail_lower = tail.to_ascii_lowercase();
        if let Some(compound) = COMPOUND_EXTENSIONS.iter().find(|entry| {
            let without_dot = &entry[1..];
            tail_lower.starts_with(without_dot) && delimited_at(name, after + without_dot.len())
        }) {
            let without_dot = &compound[1..];
            found = Some(name[after..after + without_dot.len()].to_string());
            index = after + without_dot.len();
            continue;
        }
        let run = tail.chars().take_while(char::is_ascii_alphanumeric).count();
        if run > 0 {
            let candidate = &tail[..run];
            if is_extension_like(candidate) && delimited_at(name, after + run) {
                found = Some(candidate.to_string());
            }
            index = after + run;
        } else {
            index = after;
        }
    }
    found
}

/// Whether the character at `pos` ends an extension (or the name ends there).
fn delimited_at(name: &str, pos: usize) -> bool {
    match name[pos..].chars().next() {
        None => true,
        Some(ch) => !ch.is_ascii_alphanumeric() && ch != '.',
    }
}

/// Drop the mentions of `extension` that sit inside `name`, keeping the one at
/// the end. `.ipynb (Opción B…)` loses its `.ipynb`; `Notas.IPYNB` keeps it.
fn strip_extension_mentions(name: &str, extension: &str) -> String {
    let needle = format!(".{extension}").to_ascii_lowercase();
    let lower = name.to_ascii_lowercase();
    let mut out = String::with_capacity(name.len());
    let mut index = 0;
    while index < name.len() {
        if lower[index..].starts_with(&needle) {
            let after = index + needle.len();
            // At the end of the name it is the extension, not a mention of it.
            if after < name.len() && delimited_at(name, after) {
                // "Informe tecnico (.md)" names the type inside its own
                // parentheses: take the pair with it, rather than leave
                // "Informe tecnico ().md".
                if out.ends_with('(') && name[after..].starts_with(')') {
                    out.pop();
                    index = after + ')'.len_utf8();
                    continue;
                }
                index = after;
                continue;
            }
        }
        let ch = name[index..].chars().next().expect("a char boundary");
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// The name a filesystem will accept: forbidden characters become a dash,
/// control characters vanish, runs of dashes collapse and the ends (where
/// Windows also rejects spaces and dots) are trimmed.
fn clean_download_name(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_control() {
            continue;
        }
        cleaned.push(if FORBIDDEN_IN_NAME.contains(&ch) {
            '-'
        } else {
            ch
        });
    }
    let mut out = String::with_capacity(cleaned.len());
    for ch in cleaned.chars() {
        if ch == '-' && out.ends_with('-') {
            continue;
        }
        out.push(ch);
    }
    let trimmed = out.trim_matches(|ch: char| ch == '-' || ch.is_whitespace());
    trimmed.trim_end_matches('.').trim_end().to_string()
}

/// ASCII handle for the `filename=` parameter: accents fold to their base
/// letter ("Opción" is `Opcion`, not `Opcin`) and whatever has no ASCII form is
/// dropped. Empty when nothing survives, which the caller replaces.
fn ascii_file_name(name: &str) -> String {
    let mut folded = String::with_capacity(name.len());
    for ch in name.chars() {
        match fold_latin(ch) {
            Some(text) => folded.push_str(text),
            None if ch.is_ascii() && !ch.is_ascii_control() => folded.push(ch),
            None => {}
        }
    }
    let folded = folded
        .trim_matches(|ch: char| ch == '-' || ch.is_whitespace())
        .to_string();
    // A fallback needs a stem, not just an extension: `説明書.md` folds to `.md`,
    // which names a hidden file with no name at all. The caller replaces it.
    let stem = match folded.rfind('.') {
        Some(dot) => &folded[..dot],
        None => folded.as_str(),
    };
    if !stem.chars().any(|ch| ch.is_ascii_alphanumeric()) {
        return String::new();
    }
    folded
}

/// Latin letters with a diacritic, folded to what an ASCII keyboard types.
fn fold_latin(ch: char) -> Option<&'static str> {
    Some(match ch {
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => "a",
        'Á' | 'À' | 'Ä' | 'Â' | 'Ã' | 'Å' => "A",
        'é' | 'è' | 'ë' | 'ê' => "e",
        'É' | 'È' | 'Ë' | 'Ê' => "E",
        'í' | 'ì' | 'ï' | 'î' => "i",
        'Í' | 'Ì' | 'Ï' | 'Î' => "I",
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => "o",
        'Ó' | 'Ò' | 'Ö' | 'Ô' | 'Õ' => "O",
        'ú' | 'ù' | 'ü' | 'û' => "u",
        'Ú' | 'Ù' | 'Ü' | 'Û' => "U",
        'ñ' => "n",
        'Ñ' => "N",
        'ç' => "c",
        'Ç' => "C",
        'ý' | 'ÿ' => "y",
        'Ý' | 'Ÿ' => "Y",
        'ß' => "ss",
        'æ' => "ae",
        'Æ' => "AE",
        'œ' => "oe",
        'Œ' => "OE",
        'ø' => "o",
        'Ø' => "O",
        'ð' | 'đ' => "d",
        'Ð' | 'Đ' => "D",
        'þ' => "th",
        'Þ' => "TH",
        _ => return None,
    })
}

/// Percent-encode `value` for an RFC 5987 `ext-value`, where only `attr-char`
/// may travel unescaped. The apostrophe matters most: it separates the
/// charset and the language from the name.
fn rfc5987(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if is_attr_char(*byte) {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn is_attr_char(byte: u8) -> bool {
    matches!(byte,
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9'
        | b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~')
}

#[cfg(test)]
mod tests {
    use super::*;

    // Live bug (2026-07-12): an artifact whose agent-chosen label had no file
    // extension ("PowerToys Components Overview") downloaded on Windows as an
    // extension-less "file of unknown type". The download name must always
    // carry the stored file's real extension.
    #[test]
    fn download_name_appends_stored_extension_when_label_has_none() {
        assert_eq!(
            artifact_download_name(
                Some("PowerToys Components Overview"),
                "e5f1a2b3-PowerToys Components Overview.md",
            ),
            "PowerToys Components Overview.md",
        );
    }

    #[test]
    fn download_name_does_not_double_an_extension_the_label_already_has() {
        assert_eq!(
            artifact_download_name(Some("prueba_artefacto.md"), "uuid-prueba_artefacto.md"),
            "prueba_artefacto.md",
        );
    }

    #[test]
    fn download_name_extension_match_is_case_insensitive() {
        assert_eq!(
            artifact_download_name(Some("Notes.MD"), "uuid-Notes.MD"),
            "Notes.MD",
        );
    }

    #[test]
    fn download_name_falls_back_to_stored_name_when_label_is_blank() {
        assert_eq!(
            artifact_download_name(None, "uuid-report.pdf"),
            "uuid-report.pdf",
        );
        assert_eq!(
            artifact_download_name(Some("   "), "uuid-report.pdf"),
            "uuid-report.pdf",
        );
    }

    #[test]
    fn download_name_strips_quotes_that_would_break_the_header() {
        // A quote would close the `filename="…"` parameter of the
        // Content-Disposition. It is replaced, like every other character a
        // filesystem or a header cannot carry.
        assert_eq!(
            artifact_download_name(Some("weird\"name"), "uuid-weird name.txt"),
            "weird-name.txt",
        );
        assert!(!content_disposition("inline", "weird\"name.txt").contains("weird\""));
    }

    #[test]
    fn download_name_handles_a_stored_file_with_no_extension() {
        assert_eq!(
            artifact_download_name(Some("My Notes"), "uuid-My Notes"),
            "My Notes",
        );
    }

    // Live bug (06-12, the web chat in Chromium on Linux). The agent
    // published a notebook labelled
    // "M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)";
    // the stored name was that label sanitised, so its trailing dot-segment was
    // the whole tail after `.ipynb` (`ipynb__Opci_n_B__validado_en_simulaci_n_`)
    // and the download extension was read as all of that. The browser saved
    // `…simulación).ipynb__Opci_n_B__validado_en_simulaci_n_`.
    #[test]
    fn download_name_keeps_one_extension_when_the_label_holds_it_mid_name() {
        assert_eq!(
            artifact_download_name(
                Some("M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)"),
                "3f1c2a90-M11_EC_ejercicio_LLM_alumno.ipynb__Opci_n_B__validado_en_simulaci_n_",
            ),
            "M11_EC_ejercicio_LLM_alumno (Opción B, validado en simulación).ipynb",
        );
    }

    // The same artifact once the stored name keeps its extension at the end
    // (what the server writes after this fix). The label still carries one in
    // the middle, and the result must be the same name.
    #[test]
    fn download_name_keeps_one_extension_when_the_stored_name_is_clean() {
        assert_eq!(
            artifact_download_name(
                Some("M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)"),
                "3f1c2a90-M11_EC_ejercicio_LLM_alumno_Opción_B__validado_en_simulación.ipynb",
            ),
            "M11_EC_ejercicio_LLM_alumno (Opción B, validado en simulación).ipynb",
        );
    }

    #[test]
    fn download_name_keeps_the_casing_the_label_chose() {
        assert_eq!(
            artifact_download_name(Some("Notas.IPYNB"), "uuid-Notas.ipynb"),
            "Notas.IPYNB",
        );
        // Mid-name, the extension goes whatever its casing and the real one is
        // appended once.
        assert_eq!(
            artifact_download_name(Some("Notas.Ipynb (copia)"), "uuid-Notas.ipynb"),
            "Notas (copia).ipynb",
        );
    }

    #[test]
    fn download_name_drops_the_parentheses_that_wrapped_a_mid_name_extension() {
        // The documented 2026-10-21 case: a label whose punctuation lands after
        // its extension. The pair goes with the mention it wrapped.
        assert_eq!(
            artifact_download_name(Some("Informe tecnico (.md)"), "uuid-Informe_tecnico.md"),
            "Informe tecnico.md",
        );
    }

    #[test]
    fn download_name_keeps_a_compound_extension_whole() {
        // `copia` carries no extension of its own and the artifact is a
        // tarball: `.gz` alone would say it is a gzip stream, not a tarball.
        assert_eq!(
            artifact_download_name(Some("copia"), "uuid-backup.tar.gz"),
            "copia.tar.gz",
        );
        assert_eq!(
            artifact_download_name(Some("copia.tar.gz"), "uuid-backup.tar.gz"),
            "copia.tar.gz",
        );
    }

    #[test]
    fn download_name_never_carries_a_path_separator() {
        // A slash in a suggested name is how a download leaves its folder.
        let name = artifact_download_name(Some("../../etc/passwd"), "uuid-passwd.txt");
        assert!(!name.contains('/'), "still a path: {name}");
        assert_eq!(name, "..-..-etc-passwd.txt");
        assert!(!artifact_download_name(Some("a\\b"), "uuid-b.txt").contains('\\'));
    }

    #[test]
    fn download_name_keeps_a_name_that_is_only_non_ascii() {
        // No ASCII handle here, but the file name itself is legal on every
        // desktop; only the `filename=` fallback needs one.
        assert_eq!(
            artifact_download_name(Some("説明書"), "uuid-説明書.md"),
            "説明書.md",
        );
    }

    #[test]
    fn download_name_falls_back_when_the_label_has_nothing_usable() {
        assert_eq!(
            artifact_download_name(Some("///"), "uuid-report.pdf"),
            "download.pdf",
        );
    }

    // The other half of the live bug: the header. Chrome, Firefox and Safari
    // read `filename*=UTF-8''…` (RFC 6266/5987); the plain `filename=` is the
    // ASCII-only fallback for whatever does not. Raw UTF-8 inside `filename=`
    // is what left the browser choosing a name of its own.
    #[test]
    fn content_disposition_carries_the_utf8_name_beside_an_ascii_fallback() {
        let name = artifact_download_name(
            Some("M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)"),
            "3f1c2a90-M11_EC_ejercicio_LLM_alumno.ipynb__Opci_n_B__validado_en_simulaci_n_",
        );
        assert_eq!(
            content_disposition("inline", &name),
            concat!(
                "inline; filename=\"M11_EC_ejercicio_LLM_alumno (Opcion B, validado en simulacion).ipynb\"; ",
                "filename*=UTF-8''M11_EC_ejercicio_LLM_alumno%20%28Opci%C3%B3n%20B%2C%20",
                "validado%20en%20simulaci%C3%B3n%29.ipynb",
            ),
        );
    }

    #[test]
    fn content_disposition_stays_plain_ascii_when_there_is_nothing_to_encode() {
        assert_eq!(
            content_disposition("inline", "informe-2026.docx"),
            "inline; filename=\"informe-2026.docx\"",
        );
    }

    #[test]
    fn content_disposition_still_names_a_file_when_no_ascii_is_left() {
        assert_eq!(
            content_disposition("inline", "説明書.md"),
            concat!(
                "inline; filename=\"download.md\"; ",
                "filename*=UTF-8''%E8%AA%AC%E6%98%8E%E6%9B%B8.md",
            ),
        );
        assert_eq!(
            content_disposition("attachment", "説明書"),
            "attachment; filename=\"download\"; filename*=UTF-8''%E8%AA%AC%E6%98%8E%E6%9B%B8",
        );
    }

    #[test]
    fn content_disposition_is_never_header_injectable() {
        // A quote closes the quoted-string and a line break starts a new header.
        let header = content_disposition("attachment", "a\"\r\nX-Evil: 1\r\n.pdf");
        assert_eq!(header, "attachment; filename=\"a-X-Evil- 1.pdf\"");
    }

    #[test]
    fn stored_name_ends_in_the_source_extension() {
        assert_eq!(
            artifact_stored_name("/tmp/backup.tar.gz", None),
            "backup.tar.gz",
        );
        assert_eq!(
            artifact_stored_name("/tmp/backup.tar.gz", Some("copia")),
            "copia.tar.gz",
        );
        assert_eq!(
            artifact_stored_name("/tmp/report.pdf", Some("informe v1.2")),
            "informe_v1.2.pdf",
        );
        assert_eq!(
            artifact_stored_name("/tmp/report.pdf", Some("informe.pdf")),
            "informe.pdf",
        );
    }

    // The stored name of the notebook of the 06-12 report. It used to be
    // `…alumno.ipynb__Opci_n_B__validado_en_simulaci_n_`: no extension at the
    // end, every non-ASCII character replaced by `_`, so nothing could tell
    // what the file was.
    #[test]
    fn stored_name_drops_the_extension_from_the_middle_and_names_it_at_the_end() {
        assert_eq!(
            artifact_stored_name(
                "/tmp/M11_EC_ejercicio_LLM_alumno.ipynb",
                Some("M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)"),
            ),
            "M11_EC_ejercicio_LLM_alumno_Opción_B_validado_en_simulación.ipynb",
        );
    }
}
