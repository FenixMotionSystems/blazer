use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use tokio::fs;
use tokio::sync::Mutex as AsyncMutex;

use super::notebook;

pub const DEFAULT_READ_FILE_LINE_LIMIT: usize = 250;

/// Most characters one line may carry into a result.
///
/// `offset`/`limit` are counted in LINES, so they are no help against a file
/// whose line is the whole file: a minified bundle, a JSON blob on one line, a
/// generated source. `limit: 1` used to mean "put 100 MB in the history".
const MAX_LINE_CHARS: usize = 2_000;

/// Files bigger than this are read by streaming instead of whole. A log or a
/// dump of a few gigabytes used to be `fs::read`-ed into memory — and one
/// `lines()` pass over it — to answer with 250 of its lines, which either
/// took the process's memory with it or never came back.
const LARGE_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Most bytes one window of a large file may carry, whatever `limit` asks for.
/// A window of 250 lines of [`MAX_LINE_CHARS`] is already ~500 KB.
const MAX_LARGE_WINDOW_BYTES: usize = 512 * 1024;

/// Bytes of one line kept while scanning a large file: enough for
/// [`MAX_LINE_CHARS`] characters of any UTF-8, and no more. The rest of the
/// line is counted but not kept, so a file whose line is the whole file cannot
/// fill the memory either.
const MAX_SCANNED_LINE_BYTES: usize = MAX_LINE_CHARS * 4;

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
pub(super) async fn acquire_path_lock(path: &str) -> tokio::sync::OwnedMutexGuard<()> {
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
pub(super) async fn write_atomic(path: &str, content: &str) -> anyhow::Result<()> {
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

    // A notebook is read cell by cell: its JSON is noise to the model and its
    // outputs (a base64 image among them) are not what it came for. A file with
    // the extension that does not parse as a notebook falls through to the
    // ordinary reading below, so a broken one can still be looked at.
    if notebook::is_notebook_path(path) {
        if let Some(rendered) = notebook::render_if_notebook(
            path,
            offset,
            limit.unwrap_or(DEFAULT_READ_FILE_LINE_LIMIT),
        )
        .await?
        {
            return Ok(rendered);
        }
    }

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

    // A file too big to hold: stream it, say how big it is, and never count
    // every line of it. See `read_large_file`.
    let size = fs::metadata(path).await?.len();
    if size > LARGE_FILE_BYTES {
        return read_large_file(path, offset, limit.unwrap_or(DEFAULT_READ_FILE_LINE_LIMIT), size)
            .await;
    }

    let bytes = fs::read(path).await?;
    let content = String::from_utf8(bytes).map_err(|_| binary_file(path))?;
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
pub(super) fn cut_line(line: &str) -> std::borrow::Cow<'_, str> {
    let mut chars = line.char_indices();
    let Some((cut_at, _)) = chars.nth(MAX_LINE_CHARS) else {
        return std::borrow::Cow::Borrowed(line);
    };
    std::borrow::Cow::Owned(cut_note(&line[..cut_at], line.chars().count()))
}

/// The note a cut line carries: what was shown, how long the line really is
/// and what to do about it. Shared by the whole-file path and the streaming
/// one so a line reads the same whichever door it came through.
fn cut_note(visible: &str, total_chars: usize) -> String {
    format!(
        "{visible}…[{total_chars} characters on this line; only the first {MAX_LINE_CHARS} are shown — filter it with Bash (cut -c, grep -o) to see the rest]"
    )
}

fn binary_file(path: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "'{path}' is a binary file, not text: read_file shows text files, images (png, jpg, webp, gif), audio and video only."
    )
}

/// A size as a person reads it. `human_bytes` stops at megabytes, which turns a
/// four-gigabyte dump into "4096.0 MB" — the number the model needs to see
/// plainly is the one with the unit that says "do not read me whole".
fn readable_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let value = bytes as f64;
    if bytes >= GB as u64 {
        format!("{:.1} GB", value / GB)
    } else if bytes >= MB as u64 {
        format!("{:.0} MB", value / MB)
    } else if bytes >= KB as u64 {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

/// One window of a large file, read by streaming.
struct LargeWindow {
    /// The lines kept, already cut to [`MAX_LINE_CHARS`].
    lines: Vec<String>,
    /// 1-indexed number of the first line kept.
    first_line: usize,
    /// The window stopped because it already carried
    /// [`MAX_LARGE_WINDOW_BYTES`], not because the lines ran out.
    stopped_for_bytes: bool,
    /// Every line the file has, when the scan reached its end. `None` while the
    /// window filled up first: counting the rest would mean reading gigabytes
    /// the model did not ask for.
    total_lines: Option<usize>,
}

/// `read_file` for a file too big to hold in memory: stream it, keep one
/// window, and say the size and how to ask for another range.
///
/// Nothing here reads more than a buffer and one line at a time, so a 4 GB
/// dump costs the same memory as a 4 KB one. The only full pass is counting
/// the lines before `offset` (cheap, no memory) and, when the window reaches
/// the end of the file, the total.
async fn read_large_file(
    path: &str,
    offset: usize,
    wanted: usize,
    size: u64,
) -> anyhow::Result<String> {
    let wanted = wanted.max(1);
    let window = scan_large_file(path, offset, wanted).await?;

    // An offset past the last line is the same answer as for a small file, and
    // the scan already knows the total because it reached the end.
    if window.lines.is_empty() {
        if let Some(total) = window.total_lines {
            return Ok(format!(
                "[End of file: '{path}' has {total} lines total; offset {offset} is past the last line. There is nothing more to read.]"
            ));
        }
        // Nothing at all was kept although the file is not empty: the first
        // line alone is bigger than the whole window.
        return Ok(format!(
            "[Lines {offset}-{offset} of a file of {} — that line alone is {} characters long, more than this window carries. Nothing was returned.]",
            readable_size(size),
            MAX_LINE_CHARS,
        ));
    }

    let first = window.first_line;
    let last = first + window.lines.len() - 1;
    let mut header = match window.total_lines {
        Some(total) => format!(
            "[Lines {first}-{last} of {total} total, in a file of {} — reached end of file: it ends at line {total}, so fewer lines were returned than requested; there is nothing after line {total}.]\n",
            readable_size(size)
        ),
        None => format!(
            "[Lines {first}-{last} of a file of {} — too big to count every line, so it has at least {last} lines. Use offset/limit to read another range (offset is a line number).]\n",
            readable_size(size)
        ),
    };
    if window.stopped_for_bytes {
        header.push_str(&format!(
            "[Stopped after {} of the {wanted} lines asked for: this window already carries {}. Ask for fewer lines, or start later with a bigger offset.]\n",
            window.lines.len(),
            readable_size(MAX_LARGE_WINDOW_BYTES as u64),
        ));
    }

    Ok(format!("{header}{}", window.lines.join("\n")))
}

/// Read one window of lines out of a large file, byte by byte, keeping at most
/// one buffer and one line of it.
async fn scan_large_file(path: &str, offset: usize, wanted: usize) -> anyhow::Result<LargeWindow> {
    use tokio::io::AsyncBufReadExt;

    let file = fs::File::open(path).await?;
    let mut reader = tokio::io::BufReader::with_capacity(64 * 1024, file);

    let mut lines: Vec<String> = Vec::new();
    let mut first_line = 0usize;
    // Lines completed so far.
    let mut finished = 0usize;
    let mut body_bytes = 0usize;
    // The bytes of the line being read, capped at `MAX_SCANNED_LINE_BYTES`.
    let mut current: Vec<u8> = Vec::new();
    let mut current_chars = 0usize;
    let mut current_bytes_seen = 0usize;
    // Whether anything was seen since the last newline, so the last line of a
    // file with no trailing newline is counted and an empty tail is not.
    let mut pending = false;

    loop {
        let chunk = match reader.fill_buf().await {
            Ok(chunk) => chunk,
            Err(error) => return Err(error.into()),
        };
        if chunk.is_empty() {
            break;
        }
        let length = chunk.len();
        let mut at = 0usize;
        while at < length {
            let rest = &chunk[at..];
            let newline = rest.iter().position(|byte| *byte == b'\n');
            let take = newline.unwrap_or(rest.len());
            if take > 0 {
                take_into_line(
                    &rest[..take],
                    &mut current,
                    &mut current_chars,
                    &mut current_bytes_seen,
                );
                pending = true;
            }
            if newline.is_none() {
                break;
            }
            finished += 1;
            if finished >= offset {
                let text = finish_line(path, &current, current_chars, current_bytes_seen)?;
                if first_line == 0 {
                    first_line = finished;
                }
                body_bytes += text.len();
                lines.push(text);
                // Enough lines, or a window that already weighs as much as it
                // may: either way the rest of the file is not read.
                if lines.len() >= wanted {
                    return Ok(LargeWindow {
                        lines,
                        first_line,
                        stopped_for_bytes: false,
                        total_lines: None,
                    });
                }
                if body_bytes >= MAX_LARGE_WINDOW_BYTES {
                    return Ok(LargeWindow {
                        lines,
                        first_line,
                        stopped_for_bytes: true,
                        total_lines: None,
                    });
                }
            }
            current.clear();
            current_chars = 0;
            current_bytes_seen = 0;
            pending = false;
            at += take + 1;
        }
        reader.consume(length);
    }

    // A last line with no trailing newline is a line all the same.
    if pending {
        finished += 1;
        if finished >= offset {
            let text = finish_line(path, &current, current_chars, current_bytes_seen)?;
            if first_line == 0 {
                first_line = finished;
            }
            lines.push(text);
        }
    }

    Ok(LargeWindow {
        lines,
        first_line,
        stopped_for_bytes: false,
        total_lines: Some(finished),
    })
}

/// Add one slice of the byte stream to the line being read: count every
/// character, keep the head only.
fn take_into_line(bytes: &[u8], current: &mut Vec<u8>, chars: &mut usize, seen: &mut usize) {
    // A UTF-8 character starts at a byte that is not a continuation byte.
    *chars += bytes.iter().filter(|byte| (**byte & 0xC0) != 0x80).count();
    *seen += bytes.len();
    let room = MAX_SCANNED_LINE_BYTES.saturating_sub(current.len());
    let take = room.min(bytes.len());
    current.extend_from_slice(&bytes[..take]);
}

/// Turn the bytes of one finished line into the text the model gets, cut to
/// [`MAX_LINE_CHARS`] with the same note `cut_line` writes.
fn finish_line(
    path: &str,
    bytes: &[u8],
    chars: usize,
    bytes_seen: usize,
) -> anyhow::Result<String> {
    let visible = match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(error) => {
            let valid = error.valid_up_to();
            // A broken character in the middle is a binary file, exactly as the
            // whole-file path says. An incomplete tail is only expected when
            // this reader cut the line, and then the tail is simply dropped.
            if error.error_len().is_some() || bytes_seen == bytes.len() {
                return Err(binary_file(path));
            }
            std::str::from_utf8(&bytes[..valid])
                .map_err(|_| binary_file(path))?
                .to_string()
        }
    };
    Ok(if chars > MAX_LINE_CHARS || visible.chars().count() > MAX_LINE_CHARS {
        let cut: String = visible.chars().take(MAX_LINE_CHARS).collect();
        cut_note(&cut, chars)
    } else {
        visible
    })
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

    // A notebook is JSON, and a string replacement in it is how the JSON gets
    // broken: one lost quote in a source list and the whole notebook stops
    // opening. `notebook_edit` edits the cell, not the bytes.
    if notebook::is_notebook_path(path) {
        anyhow::bail!(
            "'{path}' is a Jupyter notebook: edit_file would break its JSON. Use notebook_edit with the cell's id — read_file shows a notebook cell by cell, each with the id it answers to."
        );
    }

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

    /// A file that is big on paper and tiny on disk: text at the head, then a
    /// hole. Its size is what makes `read_file` take the streaming path; the
    /// disk never sees the gigabytes.
    fn sparse_file(dir: &std::path::Path, name: &str, head: &str, size: u64) -> std::path::PathBuf {
        use std::io::Write;
        let path = dir.join(name);
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(head.as_bytes()).unwrap();
        file.set_len(size).unwrap();
        path
    }

    /// `read_file` on a dump of a few gigabytes used to `fs::read` it whole and
    /// then walk every line of it, so the answer to "show me the first lines"
    /// was minutes of work and gigabytes of memory. Now it streams a window,
    /// says how big the file is, and says how to ask for another range.
    #[tokio::test]
    async fn a_multi_gigabyte_file_is_streamed_and_says_its_size_and_how_to_ask_for_more() {
        let dir = tempfile::tempdir().unwrap();
        let path = sparse_file(
            dir.path(),
            "volcado.log",
            "primera linea\nsegunda linea\ntercera linea\n",
            2 * 1024 * 1024 * 1024,
        );

        let out = read_file(&json!({
            "path": path.to_string_lossy(),
            "offset": 1,
            "limit": 2,
        }))
        .await
        .unwrap();

        assert!(
            out.starts_with("[Lines 1-2 of a file of 2.0 GB"),
            "the header names the size and the window: {out}"
        );
        assert!(
            out.contains("at least 2 lines") && out.contains("offset/limit"),
            "it says what it knows and how to read on: {out}"
        );
        assert!(
            out.contains("primera linea\nsegunda linea"),
            "the two lines asked for are there: {out}"
        );
        assert!(
            !out.contains("tercera linea"),
            "and nothing outside the window: {out}"
        );
    }

    /// The same window as the whole-file path would give: line numbers and
    /// empty lines have to mean the same thing on both sides of the threshold.
    #[tokio::test]
    async fn a_streamed_window_numbers_its_lines_like_the_whole_file_path() {
        let dir = tempfile::tempdir().unwrap();
        // Just over LARGE_FILE_BYTES, so the streaming path reads it.
        let mut head = String::from("a\n\nb\n");
        while head.len() < (LARGE_FILE_BYTES as usize) + 1024 {
            head.push_str("relleno\n");
        }
        let path = dir.path().join("lineas.log");
        std::fs::write(&path, &head).unwrap();

        let out = read_file(&json!({
            "path": path.to_string_lossy(),
            "offset": 1,
            "limit": 3,
        }))
        .await
        .unwrap();

        let body = out.split(']').next_back().unwrap_or("").trim_start_matches('\n');
        assert_eq!(body, "a\n\nb", "the empty line is a line: {out}");
    }

    /// Whatever `limit` asks for, one window of a huge file cannot carry the
    /// whole file: the byte budget stops it and says so.
    #[tokio::test]
    async fn a_window_of_a_huge_file_stops_at_its_byte_budget() {
        let dir = tempfile::tempdir().unwrap();
        let line = format!("{}\n", "x".repeat(9 * 1024));
        let mut head = String::new();
        while head.len() < (LARGE_FILE_BYTES as usize) + (1024 * 1024) {
            head.push_str(&line);
        }
        let path = dir.path().join("ancho.log");
        std::fs::write(&path, &head).unwrap();

        let out = read_file(&json!({
            "path": path.to_string_lossy(),
            "offset": 1,
            "limit": 500,
        }))
        .await
        .unwrap();

        assert!(
            out.contains("Stopped after"),
            "the window says it was cut short: {out}"
        );
        assert!(
            out.len() < MAX_LARGE_WINDOW_BYTES + 32 * 1024,
            "the window stays inside its budget: {} bytes",
            out.len()
        );
    }

    /// A line longer than the line cap is cut, not carried: a file whose single
    /// line is the whole file must not travel whole.
    #[tokio::test]
    async fn a_huge_line_is_cut_with_the_same_note_as_the_whole_file_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unalinea.log");
        std::fs::write(&path, "z".repeat(LARGE_FILE_BYTES as usize + 4096)).unwrap();
        let size = std::fs::metadata(&path).unwrap().len();

        let out = read_file(&json!({
            "path": path.to_string_lossy(),
            "offset": 1,
            "limit": 1,
        }))
        .await
        .unwrap();

        assert!(out.contains("characters on this line"), "{out}");
        assert!(
            out.contains(&format!("{}", size)),
            "the note says how long the line really is: {out}"
        );
        assert!(
            out.len() < MAX_LINE_CHARS + 512,
            "only the head of the line travels: {} bytes",
            out.len()
        );
    }

    /// An offset past the last line of a huge file gets the same "end of file"
    /// answer a small file gets, with the total it counted on the way.
    #[tokio::test]
    async fn an_offset_past_the_end_of_a_huge_file_still_says_the_total() {
        let dir = tempfile::tempdir().unwrap();
        // Few lines, big file: the offset below is really past the end.
        let mut body = String::from("uno\ndos\ntres\n");
        let filler = format!("{}\n", "r".repeat(100 * 1024));
        while body.len() < (LARGE_FILE_BYTES as usize) + 1024 {
            body.push_str(&filler);
        }
        let path = dir.path().join("corto-en-lineas.log");
        std::fs::write(&path, &body).unwrap();

        let out = read_file(&json!({
            "path": path.to_string_lossy(),
            "offset": 999_999,
            "limit": 10,
        }))
        .await
        .unwrap();

        assert!(out.contains("End of file"), "{out}");
        assert!(
            out.contains(&format!("has {} lines total", body.lines().count())),
            "{out}"
        );
    }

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

    // 2026-10-27, on a laptop: asked to look at a reference photo, MiMo called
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
