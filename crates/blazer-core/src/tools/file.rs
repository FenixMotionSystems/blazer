use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use tokio::fs;
use tokio::sync::Mutex as AsyncMutex;

pub const DEFAULT_READ_FILE_LINE_LIMIT: usize = 250;

/// Most characters one line may carry into a result.
///
/// `offset`/`limit` are counted in LINES, so they are no help against a file
/// whose line is the whole file: a minified bundle, a JSON blob on one line, a
/// generated source. `limit: 1` used to mean "put 100 MB in the history".
const MAX_LINE_CHARS: usize = 2_000;

/// Process-wide registry of per-path locks for `edit_file` and `write_file`.
/// Every session's (and every swarm member's) `ToolExecutor` is its own
/// independent instance with no shared state — without this, two concurrent
/// calls to the SAME path (background + foreground session, or two swarm
/// members) each read the pristine file, compute their own edit against that
/// stale snapshot, and whichever writes last silently discards the other's
/// change. `write_file` takes the same path lock so its overwrite cannot land
/// in the middle of another session's read-modify-write.
static PATH_LOCKS: OnceLock<StdMutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>> = OnceLock::new();

fn path_lock_registry() -> &'static StdMutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>> {
    PATH_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// Acquires the lock for `path`'s canonical form, so different relative/
/// absolute spellings of the same file share one lock. Falls back to the
/// raw path if canonicalization fails (e.g. the file doesn't exist yet, which
/// is the normal case for `write_file`, so a path that does not exist is only
/// spelled one way).
async fn acquire_path_lock(path: &str) -> tokio::sync::OwnedMutexGuard<()> {
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    let lock = {
        let mut registry = path_lock_registry().lock().unwrap();
        registry
            .entry(key)
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    };
    lock.lock_owned().await
}

/// The temporary file a write goes through before it is renamed over the
/// target: a sibling (same filesystem, so the rename is atomic) whose name is
/// its own. It used to be `.{name}.blazer-tmp.{pid}`, one per process, so two
/// sessions writing the same file wrote the same temporary.
fn temporary_sibling(path: &Path) -> Option<PathBuf> {
    let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty())?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    Some(parent.join(format!(
        ".{file_name}.blazer-tmp.{}.{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    )))
}

/// Write a file atomically: write to a sibling temp file, then rename over the
/// target. A crash or full disk mid-write can never leave the user's file
/// truncated/corrupted — the rename either fully succeeds or the original
/// stays intact. Falls back to a direct write only if the path has no
/// parent (shouldn't happen for real files).
async fn write_atomic(path: &str, content: &str) -> anyhow::Result<()> {
    let p = Path::new(path);
    let Some(tmp) = temporary_sibling(p) else {
        fs::write(path, content).await?;
        return Ok(());
    };
    fs::write(&tmp, content).await?;
    fs::rename(&tmp, p).await?;
    Ok(())
}

/// Image types `ImageAttachment::from_path` gives the right MIME type.
fn is_viewable_image(path: &str) -> bool {
    matches!(
        Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif")
    )
}

/// Largest audio or video file read_file hands over: it travels base64-encoded
/// (+33%) and MiMo caps an encoded attachment at 50 MB. Same as `/attach`.
const MAX_MEDIA_BYTES: u64 = 36 * 1024 * 1024;

/// "Audio" or "Video" for the extensions `ImageAttachment::from_path` knows.
fn media_kind(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    let mime = blazer_common::llm::ImageAttachment::from_path(format!("x.{ext}")).mime_type;
    if mime.starts_with("audio/") {
        Some("Audio")
    } else if mime.starts_with("video/") {
        Some("Video")
    } else {
        None
    }
}

/// Read a file's contents, with optional line offset and limit.
///
/// - `offset`: 1-indexed line to start from (default: 1)
/// - `limit`:  maximum number of lines to return (default: 250)
///
/// Always prepends a header like:
///   `[Lines 1-100 of 847 total — use offset/limit to read other ranges]`
/// so the model knows the file size and whether more content exists.
pub async fn read_file(args: &Value) -> anyhow::Result<String> {
    let path = args.get("path").and_then(|v| v.as_str()).ok_or_else(|| {
        anyhow::anyhow!("Missing 'path' argument. Usage: read_file(path, [offset], [limit])")
    })?;

    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|v| v.max(1) as usize)
        .unwrap_or(1);

    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .or(Some(DEFAULT_READ_FILE_LINE_LIMIT));

    // An image comes back as the `path:` line that `extract_tool_result_images`
    // lifts into an image block, the way generate_image hands over its output.
    if is_viewable_image(path) {
        // Refuse a broken image up front (empty screenshot, truncated PNG...):
        // the model gets a tool error it can act on — retake it — instead of
        // an attachment the provider rejects. The request builder discards
        // such images too; this just tells the model why.
        let bytes = fs::read(path).await?;
        if let Err(reason) = blazer_common::llm::sniff_image_mime(&bytes) {
            anyhow::bail!(
                "'{path}' is not a usable image: {reason}. Nothing was attached; regenerate it (e.g. retake the screenshot) and read it again."
            );
        }
        let size_kb = (bytes.len() as u64).div_ceil(1024);
        let absolute = std::path::absolute(path)?;
        return Ok(format!(
            "[Image file, {size_kb} KB: attached below so you can see it]\npath: {}",
            absolute.display()
        ));
    }

    // Audio and video ride a `media:` line, not `path:`, so only an explicit
    // read sends one whole to the model — not every tool that names a video.
    // Whether the model can hear or watch it is decided when the request is
    // built: one that cannot gets a note saying so instead.
    if let Some(kind) = media_kind(path) {
        let size = fs::metadata(path).await?.len();
        if size > MAX_MEDIA_BYTES {
            anyhow::bail!(
                "'{path}' is {} MB: {kind} goes to the model whole, and the limit is {} MB.",
                size / 1_048_576,
                MAX_MEDIA_BYTES / 1_048_576
            );
        }
        let absolute = std::path::absolute(path)?;
        return Ok(format!(
            "[{kind} file, {} KB: attached below for the model to take in]\nmedia: {}",
            size.div_ceil(1024),
            absolute.display()
        ));
    }

    let bytes = fs::read(path).await?;
    let content = String::from_utf8(bytes).map_err(|_| {
        anyhow::anyhow!(
            "'{path}' is a binary file, not text: read_file shows text files, images (png, jpg, webp, gif), audio and video only."
        )
    })?;
    let total_lines: Vec<&str> = content.lines().collect();
    let total = total_lines.len();

    // Clamp offset to valid range (1-indexed → 0-indexed internally)
    let start = (offset - 1).min(total);

    // Requesting an offset past the last line used to fall through to the
    // generic header with start > end (e.g. "[Lines 4-3 of 3 total ...]"),
    // an empty body, and no clear signal to stop — models kept bumping the
    // offset forever instead of recognizing they'd already read everything.
    if total > 0 && start >= total {
        return Ok(format!(
            "[End of file: '{path}' has {total} lines total; offset {offset} is past the last line. There is nothing more to read.]"
        ));
    }

    let end = match limit {
        Some(lim) => (start + lim).min(total),
        None => total,
    };

    let selected = &total_lines[start..end];

    // Whether the requested window ran past the end of the file (fewer lines
    // returned than asked for) — call it out explicitly so the model doesn't try
    // to read further expecting more content.
    let hit_eof = matches!(limit, Some(lim) if start + lim > total);

    // Header tells the model where it is and how big the file is
    let header = if start == 0 && end == total {
        format!("[{} lines total]\n", total)
    } else if hit_eof {
        format!(
            "[Lines {}-{} of {} total — reached end of file: it ends at line {}, so fewer lines were returned than requested; there is nothing after line {}.]\n",
            start + 1,
            end,
            total,
            total,
            total
        )
    } else {
        format!(
            "[Lines {}-{} of {} total — use offset/limit to read other ranges]\n",
            start + 1,
            end,
            total
        )
    };

    Ok(format!(
        "{}{}",
        header,
        selected
            .iter()
            .map(|line| cut_line(line))
            .collect::<Vec<_>>()
            .join("\n")
    ))
}

/// One line, cut to [`MAX_LINE_CHARS`] when it is a line only in name. The note
/// carries the real length so the model can decide to filter it with `bash`
/// (`cut -c`, `grep -o`) instead of reading it again.
fn cut_line(line: &str) -> std::borrow::Cow<'_, str> {
    let mut chars = line.char_indices();
    let Some((cut_at, _)) = chars.nth(MAX_LINE_CHARS) else {
        return std::borrow::Cow::Borrowed(line);
    };
    std::borrow::Cow::Owned(format!(
        "{}…[{total} characters on this line; only the first {MAX_LINE_CHARS} are shown — filter it with Bash (cut -c, grep -o) to see the rest]",
        &line[..cut_at],
        total = line.chars().count(),
    ))
}

/// Write content to a file
pub async fn write_file(args: &Value) -> anyhow::Result<String> {
    let path = args.get("path").and_then(|v| v.as_str()).ok_or_else(|| {
        anyhow::anyhow!("Missing 'path' argument. Usage: write_file(path, content)")
    })?;

    let content = args
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'content' argument"))?;

    let create_dirs = args
        .get("create_dirs")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    // The same lock `edit_file` takes, for the whole write: another session's
    // read-modify-write on this path must not fall between our read of nothing
    // and our rename.
    let _lock_guard = acquire_path_lock(path).await;

    if create_dirs {
        if let Some(parent) = Path::new(path).parent() {
            fs::create_dir_all(parent).await?;
        }
    }

    write_atomic(path, content).await?;
    Ok(format!("File written: {}", path))
}

/// Edit a file with precise changes
/// Build the edit_file result: a one-line summary plus a unified diff of the
/// change. The TUI parses this verbatim to render a real diff (no mock), and the
/// model sees exactly what changed. Reuses the same diff engine as the
/// workspace-change hook.
fn edit_summary_with_diff(path: &str, old: &str, new: &str) -> String {
    let result = crate::diff::compute_diff(old, new);
    let stats = crate::diff::diff_stats(&result);
    let unified = crate::diff::format_unified_diff(&result, path, path);
    format!(
        "Edited {} (+{} -{})\n{}",
        path, stats.insertions, stats.deletions, unified
    )
}

pub async fn edit_file(args: &Value) -> anyhow::Result<String> {
    let path = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Missing 'path' argument. Usage: edit_file(path, old_string, new_string, [replace_all])"
            )
        })?;

    // Held for the whole read-modify-write cycle below, so a concurrent
    // edit_file on the same path (another session, another swarm member)
    // waits instead of computing its own edit against a stale snapshot.
    let _lock_guard = acquire_path_lock(path).await;

    let content = fs::read_to_string(path).await?;
    // The multi-edit shape models reach for: a list of string replacements,
    // applied in order to one file, written only when every one applies.
    if let Some(edits) = args
        .get("edits")
        .and_then(|v| v.as_array())
        .filter(|edits| !edits.is_empty() && edits.iter().all(|e| e.get("old_string").is_some()))
    {
        let mut updated = content.clone();
        for (index, edit) in edits.iter().enumerate() {
            let old_string = edit
                .get("old_string")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let new_string = edit
                .get("new_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Edit {}: missing 'new_string'", index + 1))?;
            let replace_all = edit
                .get("replace_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            updated =
                replace_string(&updated, old_string, new_string, replace_all).map_err(|e| {
                    anyhow::anyhow!(
                        "Edit {} of {}: {e}. Nothing was written.",
                        index + 1,
                        edits.len()
                    )
                })?;
        }
        write_atomic(path, &updated).await?;
        return Ok(edit_summary_with_diff(path, &content, &updated));
    }
    if let Some(edits) = args.get("edits").and_then(|v| v.as_array()) {
        let lines: Vec<&str> = content.lines().collect();
        let mut new_lines = lines.clone();

        // Apply edits in reverse order to preserve line numbers
        for edit in edits.iter().rev() {
            let start_line = edit
                .get("start_line")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| anyhow::anyhow!("Missing 'start_line'"))?
                .max(1) as usize;

            let end_line = edit
                .get("end_line")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| anyhow::anyhow!("Missing 'end_line'"))?
                .max(start_line as u64) as usize;

            let new_content = edit
                .get("new_content")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Missing 'new_content'"))?;

            let start_idx = start_line.saturating_sub(1).min(new_lines.len());
            let end_idx = end_line.min(new_lines.len());

            new_lines.drain(start_idx..end_idx);

            let new_content_lines: Vec<&str> = new_content.lines().collect();
            for (i, line) in new_content_lines.iter().enumerate() {
                new_lines.insert(start_idx + i, line);
            }
        }

        let mut new_content = new_lines.join("\n");
        // `lines()` drops the final newline; a file that had one keeps it.
        if content.ends_with('\n') {
            new_content.push('\n');
        }
        write_atomic(path, &new_content).await?;
        return Ok(edit_summary_with_diff(path, &content, &new_content));
    }

    let old_string = args
        .get("old_string")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'edits' or 'old_string' argument"))?;
    let new_string = args
        .get("new_string")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'new_string' argument"))?;
    let replace_all = args
        .get("replace_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let updated = replace_string(&content, old_string, new_string, replace_all)?;
    write_atomic(path, &updated).await?;
    Ok(edit_summary_with_diff(path, &content, &updated))
}

/// Byte spans of `content` whose lines equal `find`'s lines once each is
/// trimmed. Spans cover whole lines, without the final newline.
fn line_trimmed_spans(content: &str, find: &str) -> Vec<(usize, usize)> {
    let mut wanted: Vec<&str> = find.split('\n').map(str::trim).collect();
    if wanted.last() == Some(&"") {
        wanted.pop();
    }
    if wanted.is_empty() || wanted.iter().all(|line| line.is_empty()) {
        return Vec::new();
    }
    let mut starts = Vec::new();
    let mut offset = 0;
    for line in content.split('\n') {
        starts.push((offset, line));
        offset += line.len() + 1;
    }
    let mut spans = Vec::new();
    let mut i = 0;
    while i + wanted.len() <= starts.len() {
        let window = &starts[i..i + wanted.len()];
        if window
            .iter()
            .zip(&wanted)
            .all(|((_, line), w)| line.trim() == *w)
        {
            let (start, _) = window[0];
            let (last_start, last_line) = window[window.len() - 1];
            spans.push((start, last_start + last_line.len()));
            i += wanted.len();
        } else {
            i += 1;
        }
    }
    spans
}

/// One exact replacement: `old_string` must match once, or `replace_all`.
fn replace_string(
    content: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> anyhow::Result<String> {
    if old_string == new_string {
        anyhow::bail!("'new_string' must be different from 'old_string'");
    }
    if old_string.is_empty() {
        anyhow::bail!("'old_string' is empty");
    }

    let occurrences = content.matches(old_string).count();
    if occurrences == 0 {
        // Same text, other indentation or trailing spaces (opencode's
        // LineTrimmedReplacer): replace the file's own span, once.
        // The first line keeps the indentation it has in the file; the
        // model's own leading spaces on it are dropped instead.
        let spans: Vec<(usize, usize)> = line_trimmed_spans(content, old_string)
            .into_iter()
            .map(|(start, end)| {
                let indent = content[start..end].len() - content[start..end].trim_start().len();
                (start + indent, end)
            })
            .collect();
        let new_string = new_string.trim_start_matches([' ', '\t']);
        return match spans.as_slice() {
            [] => anyhow::bail!("Exact target string not found in file"),
            [(start, end)] => Ok(format!("{}{}{}", &content[..*start], new_string, &content[*end..])),
            _ if replace_all => {
                let mut out = String::with_capacity(content.len());
                let mut last = 0;
                for (start, end) in &spans {
                    out.push_str(&content[last..*start]);
                    out.push_str(new_string);
                    last = *end;
                }
                out.push_str(&content[last..]);
                Ok(out)
            }
            _ => anyhow::bail!(
                "Target string not found exactly, and matches {} places once spaces at the ends of lines are ignored. Extend old_string with surrounding lines so it is unique, or set replace_all=true.",
                spans.len()
            ),
        };
    }
    if occurrences > 1 && !replace_all {
        anyhow::bail!(
            "Target string appears {} times. To edit ONE occurrence, extend old_string with enough surrounding lines (context above and/or below) to make it match uniquely. To change every occurrence, set replace_all=true.",
            occurrences
        );
    }

    Ok(if replace_all {
        content.replace(old_string, new_string)
    } else {
        content.replacen(old_string, new_string, 1)
    })
}

/// List directory contents with metadata.
/// Returns a formatted table: name, type, size, last modified.
pub async fn list_dir(args: &Value) -> anyhow::Result<String> {
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");

    let mut entries = fs::read_dir(path).await?;
    let mut rows: Vec<(bool, String, u64, String)> = Vec::new(); // (is_dir, name, size, modified)

    while let Some(entry) = entries.next_entry().await? {
        let meta = entry.metadata().await?;
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| {
                let secs = d.as_secs();
                let days = secs / 86400;
                // Simple date approximation: days since epoch → YYYY-MM-DD
                let y = 1970 + days / 365;
                let rem = days % 365;
                let m = rem / 30 + 1;
                let d = rem % 30 + 1;
                format!("{y:04}-{m:02}-{d:02}")
            })
            .unwrap_or_else(|| "?".to_string());
        rows.push((is_dir, name, size, modified));
    }

    // Dirs first, then files; each group sorted alphabetically
    rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));

    if rows.is_empty() {
        return Ok(format!("{} (empty)", path));
    }

    let mut out = format!("{}:\n", path);
    for (is_dir, name, size, modified) in &rows {
        if *is_dir {
            out.push_str(&format!(
                "  {:<40} [dir]   {}\n",
                format!("{}/", name),
                modified
            ));
        } else {
            let size_str = format_size(*size);
            out.push_str(&format!("  {:<40} {:>8}   {}\n", name, size_str, modified));
        }
    }
    Ok(out)
}

/// Move or rename a file or directory.
pub async fn move_file(args: &Value) -> anyhow::Result<String> {
    let from = args
        .get("from")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'from' argument"))?;
    let to = args
        .get("to")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'to' argument"))?;

    // Create parent dirs of destination if needed
    if let Some(parent) = Path::new(to).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).await?;
        }
    }

    fs::rename(from, to).await?;
    Ok(format!("Moved: {} → {}", from, to))
}

/// Copy a file to a new path.
pub async fn copy_file(args: &Value) -> anyhow::Result<String> {
    let from = args
        .get("from")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'from' argument"))?;
    let to = args
        .get("to")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'to' argument"))?;

    if let Some(parent) = Path::new(to).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).await?;
        }
    }

    let bytes = fs::copy(from, to).await?;
    Ok(format!("Copied: {} → {} ({} bytes)", from, to, bytes))
}

fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Bug: two sessions (background + foreground, or two swarm members) with
    // no shared state each read the pristine file, compute their own edit
    // independently, and whichever writes last silently discards the
    // other's change. Proven directly against the lock mechanism (not
    // through real file I/O timing, which can't reliably force the race)
    // by holding the lock for a path, spawning a task that also tries to
    // acquire it, and asserting the second acquisition can't have happened
    // before the first was released.
    // Bug: requesting an offset past the last line produced a nonsensical
    // header ("[Lines 2589-2588 of 2588 total ...]", start > end) and an
    // empty body, with no explicit "end of file" signal. A model reading
    // that garbled output has no clear reason to stop, so it kept bumping
    // the offset forever instead of recognizing it had already read
    // everything — observed live as an infinite read loop.
    #[tokio::test]
    async fn read_file_past_end_returns_explicit_eof_message() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.txt");
        std::fs::write(&path, "line1\nline2\nline3\n").unwrap();
        let path_str = path.to_string_lossy().to_string();

        let out = read_file(&json!({
            "path": path_str,
            "offset": 10,
            "limit": 100,
        }))
        .await
        .unwrap();

        assert!(
            out.to_lowercase().contains("end of file"),
            "expected an explicit end-of-file message, got:\n{out}"
        );
        assert!(
            !out.contains("Lines 11-3"),
            "must not emit a nonsensical start>end range header, got:\n{out}"
        );
    }

    // 2026-10-27, studio-deck: asked to look at a reference photo, MiMo called
    // read_file on the .jpg and got "stream did not contain valid UTF-8", so
    // it concluded it could not see files on disk. An image is handed back as
    // the `path:` line that lifts it to the model, like generate_image does.
    #[tokio::test]
    async fn reading_an_image_hands_it_to_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ref.JPG");
        std::fs::write(&path, [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]).unwrap();

        let out = read_file(&json!({ "path": path.to_string_lossy() }))
            .await
            .unwrap();

        let (_, images) = crate::agent::extract_tool_result_images(&out);
        assert_eq!(images.len(), 1, "got:\n{out}");
        assert_eq!(images[0].path, path.to_string_lossy());
        assert_eq!(images[0].mime_type, "image/jpeg");
    }

    #[tokio::test]
    async fn reading_audio_or_video_hands_it_to_the_model() {
        let dir = tempfile::tempdir().unwrap();
        for (name, mime) in [("nota.mp3", "audio/mpeg"), ("prueba.mp4", "video/mp4")] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"ftyp").unwrap();
            let out = read_file(&json!({ "path": path.to_string_lossy() }))
                .await
                .unwrap();
            let (_, media) = crate::agent::extract_tool_result_images(&out);
            assert_eq!(media.len(), 1, "{name}:\n{out}");
            assert_eq!(media[0].mime_type, mime);
        }
    }

    #[tokio::test]
    async fn a_video_too_big_to_send_is_refused_with_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("largo.mp4");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(40 * 1024 * 1024).unwrap();
        let err = read_file(&json!({ "path": path.to_string_lossy() }))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("40 MB") && err.contains("36"), "{err}");
    }

    #[tokio::test]
    async fn a_binary_file_says_so_instead_of_a_utf8_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("firmware.bin");
        std::fs::write(&path, [0x00, 0xFF, 0xFE, 0x80]).unwrap();

        let err = read_file(&json!({ "path": path.to_string_lossy() }))
            .await
            .unwrap_err()
            .to_string();

        assert!(err.contains("binary"), "got: {err}");
        assert!(!err.contains("UTF-8"), "got: {err}");
    }

    // 2026-10-26, MiMo: `edits` as a list of {old_string, new_string} — the
    // multi-edit shape models expect — fell into the line-range branch and
    // failed. Each one applies in order, and nothing is written unless all do.
    #[tokio::test]
    async fn edits_of_string_replacements_apply_in_order_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.slint");
        std::fs::write(&path, "import A;\nwidth: 32px;\n").unwrap();
        let path_str = path.to_string_lossy().to_string();

        edit_file(&json!({
            "path": path_str,
            "edits": [
                {"old_string": "import A;", "new_string": "import A;\nimport B;"},
                {"old_string": "32px", "new_string": "38px"}
            ]
        }))
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "import A;\nimport B;\nwidth: 38px;\n"
        );

        let err = edit_file(&json!({
            "path": path_str,
            "edits": [
                {"old_string": "38px", "new_string": "40px"},
                {"old_string": "no existe", "new_string": "x"}
            ]
        }))
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("2"), "names the failing edit: {err}");
        assert!(
            std::fs::read_to_string(&path).unwrap().contains("38px"),
            "nothing written when one edit fails"
        );
    }

    // Like opencode's replacers (from Cline / Gemini CLI): a model that copies
    // the target with other indentation or trailing spaces still edits the one
    // place it meant, and an ambiguous loose match is refused, not guessed.
    #[test]
    fn a_target_copied_with_other_indentation_still_matches_once() {
        let content = "fn a() {\n        let x = 1;   \n        let y = 2;\n}\n";
        let out = replace_string(
            content,
            "let x = 1;\n  let y = 2;",
            "let x = 3;\n        let y = 4;",
            false,
        )
        .unwrap();
        assert_eq!(out, "fn a() {\n        let x = 3;\n        let y = 4;\n}\n");

        let twice = "  a\n  b\n    a\n    b\n";
        let err = replace_string(twice, "a\nb", "c", false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("2"), "{err}");

        assert!(replace_string("x\n", "y", "z", false).is_err());
    }

    #[tokio::test]
    async fn read_file_offset_exactly_past_last_line_is_also_eof() {
        // offset == total + 1 (the very next line after the last one) is the
        // most common way a model naturally walks off the end — must be
        // treated the same as any other past-the-end offset.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.txt");
        std::fs::write(&path, "line1\nline2\nline3\n").unwrap();
        let path_str = path.to_string_lossy().to_string();

        let out = read_file(&json!({
            "path": path_str,
            "offset": 4,
        }))
        .await
        .unwrap();

        assert!(
            out.to_lowercase().contains("end of file"),
            "expected an explicit end-of-file message, got:\n{out}"
        );
    }

    // 2026-11-13: `limit` counts LINES, and a minified file, a JSON blob or a
    // generated source is one line. `limit: 1` on it put the whole file in the
    // history (the ceiling then cut it, but the other lines were already gone).
    #[tokio::test]
    async fn read_file_cuts_a_line_that_is_a_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("min.js");
        let giant = "y".repeat(1024 * 1024);
        std::fs::write(&path, format!("corto\n{giant}\nfina\n")).unwrap();

        let out = read_file(&json!({ "path": path.to_string_lossy() }))
            .await
            .unwrap();

        assert!(
            out.len() < 32 * 1024,
            "a 1 MiB line came back as {} bytes",
            out.len()
        );
        assert!(out.contains("only the first 2000 are shown"), "{out}");
        assert!(
            out.contains("corto") && out.contains("fina"),
            "the other lines survive whole"
        );
    }

    #[tokio::test]
    async fn read_file_partial_window_hitting_eof_warns_end_of_file() {
        // offset IS within the file, but limit extends past the end: the window is
        // truncated by EOF. The header must say so explicitly (not just the range),
        // so the model doesn't try to read further expecting more content.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, "l1\nl2\nl3\nl4\nl5\n").unwrap();
        let path_str = path.to_string_lossy().to_string();

        let out = read_file(&json!({
            "path": path_str,
            "offset": 3,
            "limit": 100,
        }))
        .await
        .unwrap();

        assert!(
            out.to_lowercase().contains("end of file"),
            "partial window hitting EOF should warn, got:\n{out}"
        );
        assert!(
            out.contains("Lines 3-5 of 5"),
            "range should be 3-5 of 5, got:\n{out}"
        );
    }

    #[tokio::test]
    async fn edit_file_lock_serializes_concurrent_access_to_same_path() {
        let path = "/tmp/blazer-test-edit-lock-path-marker.txt";
        let order: Arc<StdMutex<Vec<&'static str>>> = Arc::new(StdMutex::new(Vec::new()));

        let guard1 = acquire_path_lock(path).await;
        let order2 = Arc::clone(&order);
        let handle = tokio::spawn(async move {
            let _guard2 = acquire_path_lock(path).await;
            order2.lock().unwrap().push("second-acquired");
        });

        // Give the spawned task time to reach acquire_path_lock and block on it.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        order.lock().unwrap().push("first-still-holding");
        drop(guard1);
        handle.await.unwrap();

        assert_eq!(
            *order.lock().unwrap(),
            vec!["first-still-holding", "second-acquired"],
            "second acquire_path_lock call must block until the first guard is dropped"
        );
    }

    /// `write_file` takes the same per-path lock as `edit_file`: a file
    /// overwritten while another session holds the path would otherwise land
    /// under an edit that was computed against the file it replaced.
    #[tokio::test]
    async fn write_file_waits_for_the_lock_of_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nota.txt");
        let path_str = path.to_string_lossy().to_string();

        let guard = acquire_path_lock(&path_str).await;
        let target = path_str.clone();
        let writing = tokio::spawn(async move {
            write_file(&json!({ "path": target, "content": "nuevo\n" })).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !path.exists(),
            "write_file wrote while another session held the file's lock"
        );
        drop(guard);
        writing.await.unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "nuevo\n");
    }

    /// The temporary name a write uses is its own. One per process
    /// (`{name}.blazer-tmp.{pid}`) was shared by every session, so two writes
    /// of one file wrote the same temporary and the rename moved whatever was
    /// left of it.
    #[test]
    fn two_writes_of_one_file_never_share_a_temporary_name() {
        let path = Path::new("/tmp/ajustes.json");
        let first = temporary_sibling(path).unwrap();
        let second = temporary_sibling(path).unwrap();
        assert_ne!(first, second);
        assert_eq!(first.parent(), path.parent());
        assert!(
            first
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".ajustes.json.blazer-tmp."),
            "{first:?}"
        );
    }

    #[tokio::test]
    async fn edit_file_exact_replacement_is_atomic_and_correct() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("code.rs");
        std::fs::write(&path, "fn main() {\n    old();\n}\n").unwrap();
        let path_str = path.to_string_lossy().to_string();

        let res = edit_file(&json!({
            "path": path_str,
            "old_string": "old()",
            "new_string": "new()",
        }))
        .await;
        assert!(res.is_ok(), "{res:?}");

        // Content updated correctly.
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(after, "fn main() {\n    new();\n}\n");

        // Atomic write left no temp file behind in the directory.
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("blazer-tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp file left behind: {leftovers:?}");
    }

    // When old_string is ambiguous the tool must refuse (never guess which
    // occurrence) AND tell the model how to fix it: include surrounding
    // context to make the match unique, or set replace_all. Otherwise the
    // model burns a round-trip discovering it should have added context.
    #[tokio::test]
    async fn edit_file_ambiguous_string_errors_with_actionable_guidance() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("code.rs");
        std::fs::write(&path, "let x = 1;\nlet x = 1;\n").unwrap();
        let path_str = path.to_string_lossy().to_string();

        let err = edit_file(&json!({
            "path": path_str,
            "old_string": "let x = 1;",
            "new_string": "let x = 2;",
        }))
        .await
        .unwrap_err()
        .to_string();

        assert!(err.contains("3 times") || err.contains("2 times"), "{err}");
        assert!(
            err.to_lowercase().contains("context"),
            "error must tell the model to add surrounding context: {err}"
        );
        assert!(err.contains("replace_all"), "{err}");
        // The file must be untouched — no occurrence silently replaced.
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "let x = 1;\nlet x = 1;\n"
        );
    }

    #[tokio::test]
    async fn edit_file_output_contains_real_diff() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("code.rs");
        std::fs::write(&path, "fn main() {\n    old();\n}\n").unwrap();
        let path_str = path.to_string_lossy().to_string();

        let out = edit_file(&json!({
            "path": path_str,
            "old_string": "old()",
            "new_string": "new()",
        }))
        .await
        .unwrap();

        // The result must carry the actual change as a unified diff, not just a
        // "File edited" confirmation — the TUI renders this verbatim.
        assert!(
            out.contains("-    old();"),
            "missing removed line in:\n{out}"
        );
        assert!(out.contains("+    new();"), "missing added line in:\n{out}");
        assert!(out.contains("@@"), "missing hunk header in:\n{out}");
    }

    #[tokio::test]
    async fn edit_file_by_line_ranges_output_contains_real_diff() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("code.rs");
        std::fs::write(&path, "a\nb\nc\n").unwrap();
        let path_str = path.to_string_lossy().to_string();

        let out = edit_file(&json!({
            "path": path_str,
            "edits": [{ "start_line": 2, "end_line": 2, "new_content": "B" }],
        }))
        .await
        .unwrap();

        assert!(out.contains("-b"), "missing removed line in:\n{out}");
        assert!(out.contains("+B"), "missing added line in:\n{out}");
    }

    #[tokio::test]
    async fn write_file_creates_content_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.txt");
        let path_str = path.to_string_lossy().to_string();

        write_file(&json!({ "path": path_str, "content": "hello" }))
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
    }
}
