//! Native YouTube scraping and inspection tools (`youtube_search`, `youtube_inspect`, `youtube_frames`).
//!
//! Uses local `yt-dlp` and `ffmpeg` binaries without requiring Google Cloud OAuth
//! or YouTube Data API keys:
//! - `youtube_search`: searches YouTube (`ytsearch` / `ytsearchdate`) and returns
//!   structured video metadata.
//! - `youtube_inspect`: extracts full metadata, chapters, URLs cited in the
//!   description, and timestamped transcripts (`[mm:ss]`) without downloading media.
//!   Optional extras (off by default): comments, the channel's uploads and
//!   playlists, the format list, and the list of subtitle tracks. Spills long
//!   transcripts to disk so the agent can `grep` or `read_file` them.
//! - `youtube_frames`: downloads 2-second video sections via `yt-dlp --download-sections`
//!   and extracts 1–6 still PNG frames at exact timestamps via `ffmpeg`,
//!   downscaled to Blazer's vision pixel budget.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use tokio::process::Command;

use crate::blazer_tmp_dir;

const DEFAULT_SEARCH_RESULTS: usize = 5;
const MAX_SEARCH_RESULTS: usize = 10;
const MAX_BATCH_QUERIES: usize = 4;
const DEFAULT_TRANSCRIPT_MAX_CHARS: usize = 12_000;
const MIN_TRANSCRIPT_MAX_CHARS: usize = 2_000;
const MAX_TRANSCRIPT_MAX_CHARS: usize = 60_000;
const MAX_FRAMES_PER_CALL: usize = 6;

/// Locate `yt-dlp` on the host.
pub fn resolve_yt_dlp_bin() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("BLAZER_YTDLP_BIN") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    find_in_path_or_common("yt-dlp")
}

/// Locate `ffmpeg` on the host.
pub fn resolve_ffmpeg_bin() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("BLAZER_FFMPEG_BIN") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    find_in_path_or_common("ffmpeg")
}

/// True when both `yt-dlp` and `ffmpeg` are installed locally on this machine.
pub fn has_local_yt_dlp_and_ffmpeg() -> bool {
    resolve_yt_dlp_bin().is_some() && resolve_ffmpeg_bin().is_some()
}

fn find_in_path_or_common(bin_name: &str) -> Option<PathBuf> {
    find_in_path(bin_name, &search_dirs(), &executable_extensions())
}

/// Directories a bare command name is resolved against: `PATH`, plus the usual
/// Unix bin directories. The fixed ones are Unix-only; on Windows `C:\usr\bin`
/// is meaningless.
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path_os| std::env::split_paths(&path_os).collect())
        .unwrap_or_default();
    #[cfg(unix)]
    dirs.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    dirs
}

/// Extensions Windows appends to a bare command name, from `PATHEXT`.
fn executable_extensions() -> String {
    if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
    } else {
        String::new()
    }
}

/// File names to probe in each directory for `bin_name`.
///
/// `pathext` is the `PATHEXT` value ("; "-separated, leading dots) on Windows and
/// empty elsewhere. On Windows a command lives on disk as `yt-dlp.exe`, so probing
/// only the bare name never finds it. `bin_name` itself is probed last so an
/// already-extended name (`yt-dlp.exe`) still resolves.
fn executable_names(bin_name: &str, pathext: &str) -> Vec<String> {
    let mut names = Vec::new();
    for raw in pathext.split(';') {
        let ext = raw.trim();
        if ext.is_empty() {
            continue;
        }
        let ext = if ext.starts_with('.') {
            ext.to_string()
        } else {
            format!(".{ext}")
        };
        if !bin_name.to_ascii_lowercase().ends_with(&ext.to_ascii_lowercase()) {
            names.push(format!("{bin_name}{ext}"));
        }
    }
    if !names.iter().any(|name| name == bin_name) {
        names.push(bin_name.to_string());
    }
    names
}

/// Resolve `bin_name` in `dirs`, trying every executable name for the platform.
///
/// `dirs` and `pathext` are parameters so the lookup can be exercised for any
/// platform from any platform.
fn find_in_path(bin_name: &str, dirs: &[PathBuf], pathext: &str) -> Option<PathBuf> {
    let names = executable_names(bin_name, pathext);
    for dir in dirs {
        for name in &names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}


/// Normalize a YouTube URL or 11-character video ID into `(video_id, canonical_watch_url)`.
///
/// Rejects arbitrary non-YouTube URLs or strings starting with `-` so user/model
/// input can never be interpreted as `yt-dlp` flags or hit arbitrary hosts.
pub fn normalize_youtube_target(raw: &str) -> Result<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("YouTube URL or video_id cannot be empty");
    }
    if trimmed.starts_with('-') {
        bail!("Invalid YouTube target: cannot start with '-'");
    }

    if is_valid_video_id(trimmed) {
        return Ok((
            trimmed.to_string(),
            format!("https://www.youtube.com/watch?v={trimmed}"),
        ));
    }

    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);

    let (host, path_and_query) = without_scheme
        .split_once('/')
        .unwrap_or((without_scheme, ""));
    let host_lower = host.to_ascii_lowercase();

    let video_id = match host_lower.as_str() {
        "youtu.be" | "www.youtu.be" => {
            let id_part = path_and_query
                .split(['?', '&', '#', '/'])
                .next()
                .unwrap_or("");
            id_part
        }
        "youtube.com"
        | "www.youtube.com"
        | "m.youtube.com"
        | "music.youtube.com"
        | "youtube-nocookie.com"
        | "www.youtube-nocookie.com" => {
            if let Some(rest) = path_and_query.strip_prefix("watch") {
                extract_query_param(rest, "v").unwrap_or("")
            } else if let Some(rest) = path_and_query
                .strip_prefix("shorts/")
                .or_else(|| path_and_query.strip_prefix("embed/"))
                .or_else(|| path_and_query.strip_prefix("live/"))
                .or_else(|| path_and_query.strip_prefix("v/"))
            {
                rest.split(['?', '&', '#', '/']).next().unwrap_or("")
            } else {
                extract_query_param(path_and_query, "v").unwrap_or("")
            }
        }
        _ => {
            bail!(
                "Unsupported YouTube URL or video_id '{trimmed}'. Pass a youtube.com/watch?v=... URL, youtu.be/... link, or an 11-character video ID."
            );
        }
    };

    if !is_valid_video_id(video_id) {
        bail!("Could not extract a valid 11-character YouTube video ID from '{trimmed}'");
    }

    Ok((
        video_id.to_string(),
        format!("https://www.youtube.com/watch?v={video_id}"),
    ))
}

fn is_valid_video_id(candidate: &str) -> bool {
    candidate.len() == 11
        && candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn extract_query_param<'a>(path_or_query: &'a str, key: &str) -> Option<&'a str> {
    let query = path_or_query
        .split_once('?')
        .map(|(_, q)| q)
        .unwrap_or(path_or_query.trim_start_matches('?'));
    let query = query.split('#').next().unwrap_or(query);
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key && !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

/// Parse a timestamp string (`"mm:ss"`, `"hh:mm:ss"`, `"125"`, `"04:12.5"`) into seconds.
pub fn parse_timestamp_seconds(raw: &str) -> Result<f64> {
    let s = raw
        .trim()
        .trim_matches(|c| c == '[' || c == ']' || c == '(' || c == ')');
    if s.is_empty() {
        bail!("Timestamp is empty");
    }
    // Support e.g. "4m12s" or "1h02m03s" as well as "04:12"
    if s.contains('m') || s.contains('s') || s.contains('h') {
        let mut rest = s;
        let mut total = 0.0;
        let mut matched_any = false;
        if let Some((h_str, after_h)) = rest.split_once('h') {
            let h: f64 = h_str
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("Invalid hours in timestamp '{raw}'"))?;
            total += h * 3600.0;
            rest = after_h;
            matched_any = true;
        }
        if let Some((m_str, after_m)) = rest.split_once('m') {
            let m: f64 = m_str
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("Invalid minutes in timestamp '{raw}'"))?;
            total += m * 60.0;
            rest = after_m;
            matched_any = true;
        }
        let sec_str = rest.trim().trim_end_matches('s').trim();
        if !sec_str.is_empty() {
            let sec: f64 = sec_str
                .parse()
                .map_err(|_| anyhow::anyhow!("Invalid seconds in timestamp '{raw}'"))?;
            total += sec;
            matched_any = true;
        }
        if matched_any && total >= 0.0 {
            return Ok(total);
        }
    }

    let parts: Vec<&str> = s.split(':').collect();
    let seconds = match parts.as_slice() {
        [sec] => sec.parse::<f64>().map_err(|_| {
            anyhow::anyhow!("Invalid timestamp '{raw}' (expected mm:ss or hh:mm:ss)")
        })?,
        [min, sec] => {
            let m: f64 = min
                .parse()
                .map_err(|_| anyhow::anyhow!("Invalid minutes in timestamp '{raw}'"))?;
            let sec_val: f64 = sec
                .replace(',', ".")
                .parse()
                .map_err(|_| anyhow::anyhow!("Invalid seconds in timestamp '{raw}'"))?;
            m * 60.0 + sec_val
        }
        [hr, min, sec] => {
            let h: f64 = hr
                .parse()
                .map_err(|_| anyhow::anyhow!("Invalid hours in timestamp '{raw}'"))?;
            let m: f64 = min
                .parse()
                .map_err(|_| anyhow::anyhow!("Invalid minutes in timestamp '{raw}'"))?;
            let sec_val: f64 = sec
                .replace(',', ".")
                .parse()
                .map_err(|_| anyhow::anyhow!("Invalid seconds in timestamp '{raw}'"))?;
            h * 3600.0 + m * 60.0 + sec_val
        }
        _ => bail!("Invalid timestamp '{raw}' (expected mm:ss or hh:mm:ss)"),
    };

    if !seconds.is_finite() || seconds < 0.0 {
        bail!("Timestamp '{raw}' must be a non-negative time");
    }
    Ok(seconds)
}

/// Format seconds into `mm:ss` (or `hh:mm:ss` when >= 1 hour).
pub fn format_timestamp(seconds: f64) -> String {
    let total_secs = seconds.max(0.0).floor() as u64;
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

fn format_timestamp_slug(seconds: f64) -> String {
    let total_secs = seconds.max(0.0).floor() as u64;
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours:02}h{minutes:02}m{secs:02}s")
    } else {
        format!("{minutes:02}m{secs:02}s")
    }
}

// =============================================================================
// 1. youtube_search
// =============================================================================

#[derive(Debug, Clone)]
pub struct YoutubeSearchEntry {
    pub id: String,
    pub title: String,
    pub url: String,
    pub channel: String,
    pub duration: String,
    pub view_count: Option<u64>,
    pub upload_date: Option<String>,
    pub description_snippet: Option<String>,
}

pub async fn youtube_search(args: &Value) -> Result<String> {
    let yt_dlp = resolve_yt_dlp_bin().ok_or_else(|| {
        anyhow::anyhow!("yt-dlp binary not found on PATH. Install yt-dlp to use youtube_search.")
    })?;

    let mut queries: Vec<String> = Vec::new();
    if let Some(q) = args.get("query").and_then(|v| v.as_str()).map(str::trim) {
        if !q.is_empty() {
            queries.push(q.to_string());
        }
    }
    if let Some(arr) = args.get("queries").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(q) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !queries
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(q))
                {
                    queries.push(q.to_string());
                }
            }
        }
    }
    if queries.is_empty() {
        bail!("youtube_search requires a non-empty 'query' or 'queries' parameter");
    }
    if queries.len() > MAX_BATCH_QUERIES {
        queries.truncate(MAX_BATCH_QUERIES);
    }

    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_SEARCH_RESULTS)
        .clamp(1, MAX_SEARCH_RESULTS);

    let sort_by_date = args
        .get("sort")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("date"));

    let prefix = if sort_by_date {
        "ytsearchdate"
    } else {
        "ytsearch"
    };

    let search_futures = queries.iter().map(|query| {
        let yt_dlp = yt_dlp.clone();
        let query = query.clone();
        let search_spec = format!("{prefix}{max_results}:{query}");
        async move {
            let output = tokio::time::timeout(
                Duration::from_secs(35),
                Command::new(&yt_dlp)
                    .args([
                        "--dump-json",
                        "--flat-playlist",
                        "--skip-download",
                        "--no-warnings",
                        "--",
                        &search_spec,
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .output(),
            )
            .await
            .context("yt-dlp search timed out after 35s")?
            .context("Failed to execute yt-dlp for youtube_search")?;

            if !output.status.success() && output.stdout.is_empty() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                bail!("yt-dlp search failed for '{query}': {}", stderr.trim());
            }

            let stdout = String::from_utf8_lossy(&output.stdout);
            Ok::<(String, Vec<YoutubeSearchEntry>), anyhow::Error>((
                query,
                parse_search_jsonl(&stdout),
            ))
        }
    });

    let batch_results = futures::future::join_all(search_futures).await;
    let mut seen_ids = HashSet::new();
    let mut all_entries: Vec<(String, Vec<YoutubeSearchEntry>)> = Vec::new();
    let mut first_err: Option<anyhow::Error> = None;

    for res in batch_results {
        match res {
            Ok((query, parsed)) => {
                let mut unique_for_query = Vec::new();
                for entry in parsed {
                    if seen_ids.insert(entry.id.clone()) {
                        unique_for_query.push(entry);
                    }
                }
                all_entries.push((query, unique_for_query));
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }

    if all_entries.is_empty() {
        if let Some(err) = first_err {
            return Err(err);
        }
    }

    Ok(format_search_results(&all_entries))
}

pub fn parse_search_jsonl(stdout: &str) -> Vec<YoutubeSearchEntry> {
    let mut results = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(id) = val
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|id| is_valid_video_id(id))
        else {
            continue;
        };
        let title = val
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("(Untitled)")
            .trim()
            .to_string();
        let url = format!("https://www.youtube.com/watch?v={id}");
        let channel = val
            .get("channel")
            .or_else(|| val.get("uploader"))
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown channel")
            .trim()
            .to_string();
        let duration = if let Some(ds) = val.get("duration_string").and_then(|v| v.as_str()) {
            ds.trim().to_string()
        } else if let Some(secs) = val.get("duration").and_then(|v| v.as_f64()) {
            format_timestamp(secs)
        } else {
            "live/unknown".to_string()
        };
        let view_count = val.get("view_count").and_then(|v| v.as_u64());
        let upload_date = val
            .get("upload_date")
            .and_then(|v| v.as_str())
            .map(format_yyyymmdd);
        let description_snippet = val
            .get("description")
            .and_then(|v| v.as_str())
            .map(|d| collapse_whitespace(d, 220))
            .filter(|d| !d.is_empty());

        results.push(YoutubeSearchEntry {
            id: id.to_string(),
            title,
            url,
            channel,
            duration,
            view_count,
            upload_date,
            description_snippet,
        });
    }
    results
}

fn format_search_results(groups: &[(String, Vec<YoutubeSearchEntry>)]) -> String {
    let total: usize = groups.iter().map(|(_, entries)| entries.len()).sum();
    if total == 0 {
        return "No YouTube videos found for the given search query.".to_string();
    }

    let mut out = String::new();
    let mut idx = 1usize;
    for (query, entries) in groups {
        if groups.len() > 1 {
            out.push_str(&format!("### Query: `{query}`\n\n"));
        }
        if entries.is_empty() {
            out.push_str("_(no additional unique videos)_\n\n");
            continue;
        }
        for entry in entries {
            let views = entry
                .view_count
                .map(|v| format!(" · {} views", format_compact_number(v)))
                .unwrap_or_default();
            let date = entry
                .upload_date
                .as_deref()
                .map(|d| format!(" · {d}"))
                .unwrap_or_default();
            out.push_str(&format!(
                "{idx}. **[{}]({})** (`{}`)\n   - Channel: {} · Duration: `{}`{views}{date}\n",
                entry.title, entry.url, entry.id, entry.channel, entry.duration
            ));
            if let Some(snippet) = &entry.description_snippet {
                out.push_str(&format!("   - Snippet: {snippet}\n"));
            }
            out.push('\n');
            idx += 1;
        }
    }
    out.push_str(
        "_Tip: Call `youtube_inspect(url=\"...\")` to extract chapters, description links, and the timestamped `[mm:ss]` transcript._",
    );
    out
}

// =============================================================================
// 2. youtube_inspect
// =============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptCue {
    pub start_secs: f64,
    pub end_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoChapter {
    pub start_secs: f64,
    pub end_secs: f64,
    pub title: String,
}

pub async fn youtube_inspect(args: &Value, spill_dir: Option<&Path>) -> Result<String> {
    let yt_dlp = resolve_yt_dlp_bin().ok_or_else(|| {
        anyhow::anyhow!("yt-dlp binary not found on PATH. Install yt-dlp to use youtube_inspect.")
    })?;

    let raw_url = args
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("youtube_inspect requires a 'url' parameter"))?;
    let (video_id, canonical_url) = normalize_youtube_target(raw_url)?;

    let lang_arg = args
        .get("lang")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("es,en");

    let include_transcript = args
        .get("include_transcript")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let start_filter = match args
        .get("start_time")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ts) => Some(parse_timestamp_seconds(ts)?),
        None => None,
    };

    let end_filter = match args
        .get("end_time")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ts) => Some(parse_timestamp_seconds(ts)?),
        None => None,
    };

    if let (Some(s), Some(e)) = (start_filter, end_filter) {
        if s > e {
            bail!("start_time ({s}s) cannot be greater than end_time ({e}s)");
        }
    }

    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_TRANSCRIPT_MAX_CHARS)
        .clamp(MIN_TRANSCRIPT_MAX_CHARS, MAX_TRANSCRIPT_MAX_CHARS);

    let options = InspectOptions::from_args(args)?;

    let work_dir = blazer_tmp_dir().join(format!(
        "yt-inspect-{}-{}",
        video_id,
        uuid::Uuid::new_v4().simple()
    ));
    tokio::fs::create_dir_all(&work_dir).await?;
    let result = run_youtube_inspect_in_dir(
        &yt_dlp,
        &video_id,
        &canonical_url,
        lang_arg,
        include_transcript,
        start_filter,
        end_filter,
        max_chars,
        &options,
        &work_dir,
        spill_dir,
    )
    .await;
    let _ = tokio::fs::remove_dir_all(&work_dir).await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn run_youtube_inspect_in_dir(
    yt_dlp: &Path,
    video_id: &str,
    canonical_url: &str,
    lang_arg: &str,
    include_transcript: bool,
    start_filter: Option<f64>,
    end_filter: Option<f64>,
    max_chars: usize,
    options: &InspectOptions,
    work_dir: &Path,
    spill_dir: Option<&Path>,
) -> Result<String> {
    let output_template = work_dir.join("video").to_string_lossy().to_string();
    let preferred_langs: Vec<String> = lang_arg
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    // Step 1: Fetch video.info.json first without requesting subtitles.
    // Requesting multiple subtitle tracks at once (especially when one is an
    // on-the-fly machine translation `tlang=` in `automatic_captions`) triggers
    // HTTP 429 from YouTube and aborts yt-dlp before writing `video.info.json`.
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        Command::new(yt_dlp)
            .args([
                "--write-info-json",
                "--skip-download",
                "--no-warnings",
                "--no-playlist",
                "-o",
                &output_template,
                "--",
                canonical_url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .context("yt-dlp inspect timed out after 45s")?
    .context("Failed to execute yt-dlp for youtube_inspect")?;

    let info_path = work_dir.join("video.info.json");
    if !info_path.is_file() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "yt-dlp failed to fetch metadata for {canonical_url}: {}",
            stderr.trim()
        );
    }

    let info_raw = tokio::fs::read_to_string(&info_path)
        .await
        .context("Failed to read video.info.json")?;
    let info: Value = serde_json::from_str(&info_raw).context("Invalid JSON in video.info.json")?;

    // Step 2: Select a single subtitle track from `info.json` (preferring manual
    // subtitles or original untranslated ASR captions over `tlang=` machine
    // translations) and download only that track. If subtitle download fails,
    // metadata, chapters, and description links still succeed.
    let mut subtitle_file = None;
    if include_transcript {
        if let Some((sub_lang, is_auto)) =
            select_track_with_source(&info, &preferred_langs, options.transcript_source)
        {
            let sub_flag = if is_auto {
                "--write-auto-subs"
            } else {
                "--write-subs"
            };
            let _ = tokio::time::timeout(
                Duration::from_secs(30),
                Command::new(yt_dlp)
                    .args([
                        sub_flag,
                        "--sub-langs",
                        &sub_lang,
                        "--sub-format",
                        "json3/vtt/best",
                        "--skip-download",
                        "--no-warnings",
                        "--no-playlist",
                        "-o",
                        &output_template,
                        "--",
                        canonical_url,
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status(),
            )
            .await;
            subtitle_file = pick_best_subtitle_file(work_dir, &[sub_lang]).await;
        }
    }

    let mut cues: Vec<TranscriptCue> = Vec::new();
    let mut transcript_lang_label: Option<String> = None;
    if let Some((sub_path, lang_label)) = subtitle_file {
        if let Ok(raw_sub) = tokio::fs::read_to_string(&sub_path).await {
            let ext = sub_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            cues = if ext == "json3" {
                parse_json3_transcript(&raw_sub)
            } else {
                parse_vtt_transcript(&raw_sub)
            };
            transcript_lang_label = Some(lang_label);
        }
    }

    let merged_cues = coalesce_transcript_cues(&cues, 6.0, 180);
    let filtered_cues: Vec<&TranscriptCue> = merged_cues
        .iter()
        .filter(|cue| {
            let after_start = start_filter.is_none_or(|s| cue.end_secs >= s);
            let before_end = end_filter.is_none_or(|e| cue.start_secs <= e);
            after_start && before_end
        })
        .collect();

    // Optional extras. Each is off by default, so a call without the new
    // parameters produces byte-identical output to before. Failures of the
    // extra fetches never break the metadata inspection.
    let mut extras = String::new();

    if options.include_formats {
        let (rows, total) = parse_formats(&info, options.max_formats);
        extras.push_str(&render_formats_section(&rows, total));
    }

    if options.list_languages {
        extras.push_str(&render_languages_section(&list_subtitle_tracks(&info)));
    }

    if options.include_comments {
        match fetch_comments_info(yt_dlp, canonical_url, work_dir, options.max_comments).await {
            Ok(comments_info) => {
                let (rows, total) = parse_comments(&comments_info, options.max_comments);
                extras.push_str(&render_comments_section(&rows, total, options.max_comments));
            }
            Err(e) => {
                extras.push_str(&format!("\n## Comments\n\n_Comments unavailable: {e}_\n"));
            }
        }
    }

    if options.include_channel_videos || options.include_playlists {
        match channel_id_from_info(&info) {
            Some(channel_id) => {
                if options.include_channel_videos {
                    match fetch_channel_tab(yt_dlp, &channel_id, "videos", options.max_channel_videos)
                        .await
                    {
                        Ok(entries) => extras.push_str(&render_channel_videos_section(
                            &entries,
                            options.max_channel_videos,
                            entries.len() > options.max_channel_videos,
                        )),
                        Err(e) => extras.push_str(&format!(
                            "\n## Channel uploads\n\n_Channel uploads unavailable: {e}_\n"
                        )),
                    }
                }
                if options.include_playlists {
                    match fetch_channel_tab(yt_dlp, &channel_id, "playlists", options.max_playlists)
                        .await
                    {
                        Ok(entries) => extras.push_str(&render_playlists_section(
                            &entries,
                            options.max_playlists,
                            entries.len() > options.max_playlists,
                        )),
                        Err(e) => extras.push_str(&format!(
                            "\n## Channel playlists\n\n_Channel playlists unavailable: {e}_\n"
                        )),
                    }
                }
            }
            None => {
                if options.include_channel_videos {
                    extras.push_str(
                        "\n## Channel uploads\n\n_No channel id in the video metadata; cannot list uploads._\n",
                    );
                }
                if options.include_playlists {
                    extras.push_str(
                        "\n## Channel playlists\n\n_No channel id in the video metadata; cannot list playlists._\n",
                    );
                }
            }
        }
    }

    let title = info
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("(Untitled)")
        .trim();
    let channel = info
        .get("channel")
        .or_else(|| info.get("uploader"))
        .and_then(|v| v.as_str())
        .unwrap_or("Unknown channel")
        .trim();
    let duration_secs = info.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let duration_str = info
        .get("duration_string")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| format_timestamp(duration_secs));
    let upload_date = info
        .get("upload_date")
        .and_then(|v| v.as_str())
        .map(format_yyyymmdd)
        .unwrap_or_else(|| "Unknown".to_string());
    let view_count = info.get("view_count").and_then(|v| v.as_u64());
    let like_count = info.get("like_count").and_then(|v| v.as_u64());
    let description = info
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();

    let chapters = parse_chapters(&info);
    let description_links = extract_urls_from_text(description);

    // Build header section (Metadata + Chapters + Description links + Description excerpt)
    let mut header = String::new();
    header.push_str(&format!("# {title}\n\n"));
    header.push_str(&format!("- **URL**: {canonical_url}\n"));
    header.push_str(&format!("- **Video ID**: `{video_id}`\n"));
    header.push_str(&format!("- **Channel**: {channel}\n"));
    header.push_str(&format!(
        "- **Published**: {upload_date} · **Duration**: `{duration_str}`"
    ));
    if let Some(views) = view_count {
        header.push_str(&format!(" · **Views**: {}", format_compact_number(views)));
    }
    if let Some(likes) = like_count {
        header.push_str(&format!(" · **Likes**: {}", format_compact_number(likes)));
    }
    header.push('\n');

    if !chapters.is_empty() {
        header.push_str("\n## Chapters\n");
        for ch in &chapters {
            header.push_str(&format!(
                "- `[{} - {}]` {}\n",
                format_timestamp(ch.start_secs),
                format_timestamp(ch.end_secs),
                ch.title
            ));
        }
    }

    if !description_links.is_empty() {
        header.push_str("\n## Links in Description\n");
        for link in description_links.iter().take(25) {
            header.push_str(&format!("- {link}\n"));
        }
        if description_links.len() > 25 {
            header.push_str(&format!(
                "- _(...and {} more links)_\n",
                description_links.len() - 25
            ));
        }
    }

    if !description.is_empty() {
        let desc_preview = truncate_chars(description, 1200);
        header.push_str("\n## Description\n");
        header.push_str(&desc_preview);
        if description.chars().count() > 1200 {
            header.push_str("\n_(description truncated)_");
        }
        header.push('\n');
    }

    header.push_str(&extras);

    if !include_transcript {
        return Ok(header);
    }

    header.push_str("\n## Transcript");
    if let Some(lang) = &transcript_lang_label {
        header.push_str(&format!(" (`{lang}`)"));
    }
    if start_filter.is_some() || end_filter.is_some() {
        let s_str = start_filter
            .map(format_timestamp)
            .unwrap_or_else(|| "00:00".to_string());
        let e_str = end_filter
            .map(format_timestamp)
            .unwrap_or_else(|| duration_str.clone());
        header.push_str(&format!(" [window `{s_str}` – `{e_str}`]"));
    }
    header.push('\n');

    if filtered_cues.is_empty() {
        header.push_str(
            "_No subtitles/transcript available for this video (or for the requested time window)._\n",
        );
        return Ok(header);
    }

    let mut full_transcript = String::new();
    for cue in &filtered_cues {
        full_transcript.push_str(&format!(
            "[{}] {}\n",
            format_timestamp(cue.start_secs),
            cue.text
        ));
    }

    let total_chars = full_transcript.chars().count();
    let total_lines = filtered_cues.len();

    if total_chars <= max_chars {
        header.push_str(&full_transcript);
        return Ok(header);
    }

    // Transcript exceeds inline budget: spill the full inspection + transcript to a file!
    let target_dir = spill_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| blazer_tmp_dir().join("youtube"));
    let _ = tokio::fs::create_dir_all(&target_dir).await;
    let spill_path = target_dir.join(format!("youtube-{video_id}-transcript.md"));
    let full_doc = format!("{header}{full_transcript}");
    let spilled_ok = tokio::fs::write(&spill_path, &full_doc).await.is_ok();

    let preview = truncate_chars(&full_transcript, max_chars);
    header.push_str(&preview);
    header.push_str("\n...\n\n");
    if spilled_ok {
        header.push_str(&format!(
            "**[Transcript truncated inline at {max_chars} / {total_chars} chars ({total_lines} timestamped lines).]**\n\
             - Full transcript saved to: `{}`\n\
             - To search specific terms in this video: `grep(pattern=\"...\", path=\"{}\")`\n\
             - To read a specific time range: `youtube_inspect(url=\"{video_id}\", start_time=\"mm:ss\", end_time=\"mm:ss\")` or `read_file(path=\"{}\", offset=..., limit=...)`\n",
            spill_path.display(),
            spill_path.display(),
            spill_path.display()
        ));
    } else {
        header.push_str(&format!(
            "**[Transcript truncated at {max_chars} / {total_chars} chars. Pass `start_time` and `end_time` to `youtube_inspect` to read later sections.]**\n"
        ));
    }

    Ok(header)
}

async fn pick_best_subtitle_file(
    work_dir: &Path,
    preferred_langs: &[String],
) -> Option<(PathBuf, String)> {
    let mut rd = tokio::fs::read_dir(work_dir).await.ok()?;
    let mut candidates: Vec<(PathBuf, String, bool)> = Vec::new();
    while let Ok(Some(entry)) = rd.next_entry().await {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name == "video.info.json" || !name.starts_with("video.") {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext != "json3" && ext != "vtt" {
            continue;
        }
        // Filename pattern: video.<lang>.<ext>
        let middle = name
            .strip_prefix("video.")
            .and_then(|s| s.strip_suffix(&format!(".{ext}")))
            .unwrap_or("unknown")
            .to_string();
        let is_json3 = ext == "json3";
        candidates.push((path, middle, is_json3));
    }

    if candidates.is_empty() {
        return None;
    }

    candidates.sort_by_key(|(_, lang, is_json3)| {
        let lang_lower = lang.to_ascii_lowercase();
        let pref_rank = preferred_langs
            .iter()
            .position(|pref| lang_lower == *pref || lang_lower.starts_with(&format!("{pref}-")))
            .unwrap_or(999);
        // Prefer exact language match (e.g. "es" before "es-orig" or auto), and json3 before vtt
        let exact_rank = usize::from(!preferred_langs.iter().any(|p| *p == lang_lower));
        let format_rank = usize::from(!*is_json3);
        (pref_rank, exact_rank, format_rank)
    });

    candidates
        .into_iter()
        .next()
        .map(|(path, lang, _)| (path, lang))
}

/// Choose a single subtitle track `(lang_key, is_auto_caption)` from `video.info.json`.
///
/// Avoids YouTube's machine-translated `automatic_captions` tracks (whose URLs
/// contain `tlang=`), because YouTube aggressively rate-limits them with HTTP 429.
pub fn select_best_subtitle_track(
    info: &Value,
    preferred_langs: &[String],
) -> Option<(String, bool)> {
    let video_lang = info
        .get("language")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let manual_map = info.get("subtitles").and_then(|v| v.as_object());
    let auto_map = info.get("automatic_captions").and_then(|v| v.as_object());
    let untranslated_keys: Vec<&String> = auto_map
        .map(|auto_obj| {
            auto_obj
                .iter()
                .filter(|(k, formats)| is_untranslated_auto_track(k, formats, video_lang))
                .map(|(k, _)| k)
                .collect()
        })
        .unwrap_or_default();

    // The video's own language first (decided 2026-11-02): a translation of
    // captions that may already be weak garbles names ("Base Performance" →
    // «rendimiento básico»). The model translates better from the original.
    // `en-US` is declared, the track is `en-orig`: compare base languages.
    let base_lang = video_lang
        .and_then(|vl| vl.split(['-', '_']).next())
        .filter(|b| !b.is_empty());
    if let Some(vl) = base_lang {
        // 1. Manual subtitles in the video's language.
        if let Some(sub_obj) = manual_map {
            if let Some(key) = find_matching_key(sub_obj.keys(), vl, false) {
                return Some((key, false));
            }
        }
        // 2. Its original automatic captions (`<lang>-orig` or untranslated `<lang>`).
        if let Some(orig) = untranslated_keys.iter().find(|k| {
            let k = k.to_ascii_lowercase();
            k.ends_with("-orig") && k.starts_with(&vl.to_ascii_lowercase())
        }) {
            return Some(((*orig).clone(), true));
        }
        if let Some(key) = find_matching_key(untranslated_keys.iter().copied(), vl, true) {
            return Some((key, true));
        }
    }

    // 3. Language unknown or without a track of its own: the requested
    //    languages, manual subtitles before automatic ones.
    if let Some(sub_obj) = manual_map {
        for pref in preferred_langs {
            if let Some(key) = find_matching_key(sub_obj.keys(), pref, false) {
                return Some((key, false));
            }
        }
    }
    for pref in preferred_langs {
        if let Some(key) = find_matching_key(untranslated_keys.iter().copied(), pref, true) {
            return Some((key, true));
        }
    }

    // 4. Anything left that is not a translation.
    if let Some(sub_obj) = manual_map {
        if let Some(key) = sub_obj.keys().find(|k| k.as_str() != "live_chat") {
            return Some((key.clone(), false));
        }
    }
    if let Some(orig) = untranslated_keys
        .iter()
        .find(|k| k.to_ascii_lowercase().ends_with("-orig"))
    {
        return Some(((*orig).clone(), true));
    }
    if let Some(first) = untranslated_keys.first() {
        return Some(((*first).clone(), true));
    }

    None
}

fn find_matching_key<'a, I>(keys: I, pref: &str, prefer_orig_last: bool) -> Option<String>
where
    I: IntoIterator<Item = &'a String>,
{
    let pref_lower = pref.trim().to_ascii_lowercase();
    if pref_lower.is_empty() {
        return None;
    }
    let mut matches: Vec<&'a String> = keys
        .into_iter()
        .filter(|k| {
            let k_lower = k.to_ascii_lowercase();
            k_lower != "live_chat"
                && (k_lower == pref_lower
                    || k_lower.starts_with(&format!("{pref_lower}-"))
                    || pref_lower.starts_with(&format!("{k_lower}-")))
        })
        .collect();

    if matches.is_empty() {
        return None;
    }

    matches.sort_by_key(|k| {
        let k_lower = k.to_ascii_lowercase();
        let is_exact = k_lower == pref_lower;
        let is_orig = k_lower == format!("{pref_lower}-orig") || k_lower.ends_with("-orig");
        if prefer_orig_last {
            // For auto captions, exact `en` or `en-orig` are both great; prefer exact then `-orig`
            (!is_exact, !is_orig, k.len())
        } else {
            (!is_exact, is_orig, k.len())
        }
    });

    matches.first().map(|k| (*k).clone())
}

fn is_untranslated_auto_track(key: &str, formats: &Value, video_lang: Option<&str>) -> bool {
    let key_lower = key.to_ascii_lowercase();
    if key_lower == "live_chat" {
        return false;
    }
    if key_lower.ends_with("-orig") {
        return true;
    }
    if let Some(arr) = formats.as_array() {
        let urls: Vec<&str> = arr
            .iter()
            .filter_map(|item| item.get("url").and_then(|u| u.as_str()))
            .collect();
        if !urls.is_empty() {
            return urls.iter().any(|u| !u.contains("tlang="));
        }
    }
    if let Some(vl) = video_lang {
        let vl_lower = vl.to_ascii_lowercase();
        return key_lower == vl_lower
            || key_lower.starts_with(&format!("{vl_lower}-"))
            || vl_lower.starts_with(&format!("{key_lower}-"));
    }
    false
}

// -----------------------------------------------------------------------------
// Optional youtube_inspect extras (encarg 266). Every option is off by default,
// so a call without them returns byte-identical output to before.
// -----------------------------------------------------------------------------

pub const DEFAULT_MAX_COMMENTS: usize = 20;
pub const MAX_MAX_COMMENTS: usize = 100;
pub const DEFAULT_MAX_CHANNEL_VIDEOS: usize = 10;
pub const MAX_MAX_CHANNEL_VIDEOS: usize = 30;
pub const DEFAULT_MAX_PLAYLISTS: usize = 10;
pub const MAX_MAX_PLAYLISTS: usize = 30;
pub const DEFAULT_MAX_FORMATS: usize = 60;
pub const MAX_MAX_FORMATS: usize = 200;
const MAX_LISTED_TRACKS: usize = 100;
const MAX_COMMENT_CHARS: usize = 300;

/// Which kind of subtitle track `transcript_source` prefers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TranscriptSource {
    /// Today's behaviour: manual in the video's language, then original auto
    /// captions, then the requested languages.
    #[default]
    Best,
    /// Only human-uploaded subtitles.
    Manual,
    /// Only untranslated automatic captions.
    Auto,
}

impl TranscriptSource {
    pub fn parse(raw: Option<&str>) -> Result<Self> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("best") => Ok(Self::Best),
            Some("manual") => Ok(Self::Manual),
            Some("auto") => Ok(Self::Auto),
            Some(other) => {
                bail!("Invalid transcript_source '{other}' (expected best, manual or auto)")
            }
        }
    }
}

/// The optional extras of `youtube_inspect`, parsed from the tool arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct InspectOptions {
    pub transcript_source: TranscriptSource,
    pub list_languages: bool,
    pub include_comments: bool,
    pub max_comments: usize,
    pub include_channel_videos: bool,
    pub max_channel_videos: usize,
    pub include_playlists: bool,
    pub max_playlists: usize,
    pub include_formats: bool,
    pub max_formats: usize,
}

impl Default for InspectOptions {
    fn default() -> Self {
        Self {
            transcript_source: TranscriptSource::Best,
            list_languages: false,
            include_comments: false,
            max_comments: DEFAULT_MAX_COMMENTS,
            include_channel_videos: false,
            max_channel_videos: DEFAULT_MAX_CHANNEL_VIDEOS,
            include_playlists: false,
            max_playlists: DEFAULT_MAX_PLAYLISTS,
            include_formats: false,
            max_formats: DEFAULT_MAX_FORMATS,
        }
    }
}

impl InspectOptions {
    pub fn from_args(args: &Value) -> Result<Self> {
        let mut opts = Self::default();
        opts.transcript_source =
            TranscriptSource::parse(args.get("transcript_source").and_then(|v| v.as_str()))?;
        opts.list_languages = args
            .get("list_languages")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        opts.include_comments = args
            .get("include_comments")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        opts.max_comments = args
            .get("max_comments")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_MAX_COMMENTS)
            .clamp(1, MAX_MAX_COMMENTS);
        opts.include_channel_videos = args
            .get("include_channel_videos")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        opts.max_channel_videos = args
            .get("max_channel_videos")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_MAX_CHANNEL_VIDEOS)
            .clamp(1, MAX_MAX_CHANNEL_VIDEOS);
        opts.include_playlists = args
            .get("include_playlists")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        opts.max_playlists = args
            .get("max_playlists")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_MAX_PLAYLISTS)
            .clamp(1, MAX_MAX_PLAYLISTS);
        opts.include_formats = args
            .get("include_formats")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        opts.max_formats = args
            .get("max_formats")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_MAX_FORMATS)
            .clamp(1, MAX_MAX_FORMATS);
        Ok(opts)
    }
}

/// One subtitle track as listed in `info.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleTrackInfo {
    pub key: String,
    pub automatic: bool,
    /// Machine-translated automatic caption (`tlang=`): never fetched by default.
    pub translated: bool,
}

/// List every subtitle track in `info.json`, manual ones first.
pub fn list_subtitle_tracks(info: &Value) -> Vec<SubtitleTrackInfo> {
    let video_lang = info
        .get("language")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut tracks = Vec::new();
    if let Some(sub_obj) = info.get("subtitles").and_then(|v| v.as_object()) {
        for key in sub_obj.keys() {
            if key == "live_chat" {
                continue;
            }
            tracks.push(SubtitleTrackInfo {
                key: key.clone(),
                automatic: false,
                translated: false,
            });
        }
    }
    if let Some(auto_obj) = info.get("automatic_captions").and_then(|v| v.as_object()) {
        for (key, formats) in auto_obj {
            if key == "live_chat" {
                continue;
            }
            tracks.push(SubtitleTrackInfo {
                key: key.clone(),
                automatic: true,
                translated: !is_untranslated_auto_track(key, formats, video_lang),
            });
        }
    }
    tracks.sort_by(|a, b| (a.automatic, &a.key).cmp(&(b.automatic, &b.key)));
    tracks
}

/// `select_best_subtitle_track` restricted to one kind of track.
pub fn select_track_with_source(
    info: &Value,
    preferred_langs: &[String],
    source: TranscriptSource,
) -> Option<(String, bool)> {
    match source {
        TranscriptSource::Best => select_best_subtitle_track(info, preferred_langs),
        TranscriptSource::Manual => select_manual_track(info, preferred_langs),
        TranscriptSource::Auto => select_auto_track(info, preferred_langs),
    }
}

fn video_base_lang(info: &Value) -> Option<&str> {
    info.get("language")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|vl| vl.split(['-', '_']).next())
        .filter(|b| !b.is_empty())
}

fn select_manual_track(info: &Value, preferred_langs: &[String]) -> Option<(String, bool)> {
    let sub_obj = info.get("subtitles")?.as_object()?;
    if let Some(vl) = video_base_lang(info) {
        if let Some(key) = find_matching_key(sub_obj.keys(), vl, false) {
            return Some((key, false));
        }
    }
    for pref in preferred_langs {
        if let Some(key) = find_matching_key(sub_obj.keys(), pref, false) {
            return Some((key, false));
        }
    }
    sub_obj
        .keys()
        .find(|k| k.as_str() != "live_chat")
        .map(|k| (k.clone(), false))
}

fn select_auto_track(info: &Value, preferred_langs: &[String]) -> Option<(String, bool)> {
    let auto_map = info.get("automatic_captions")?.as_object()?;
    let video_lang = info
        .get("language")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let untranslated: Vec<&String> = auto_map
        .iter()
        .filter(|(k, formats)| is_untranslated_auto_track(k, formats, video_lang))
        .map(|(k, _)| k)
        .collect();
    if let Some(vl) = video_base_lang(info) {
        if let Some(orig) = untranslated.iter().find(|k| {
            let k = k.to_ascii_lowercase();
            k.ends_with("-orig") && k.starts_with(&vl.to_ascii_lowercase())
        }) {
            return Some(((*orig).clone(), true));
        }
        if let Some(key) = find_matching_key(untranslated.iter().copied(), vl, true) {
            return Some((key, true));
        }
    }
    for pref in preferred_langs {
        if let Some(key) = find_matching_key(untranslated.iter().copied(), pref, true) {
            return Some((key, true));
        }
    }
    if let Some(orig) = untranslated
        .iter()
        .find(|k| k.to_ascii_lowercase().ends_with("-orig"))
    {
        return Some(((*orig).clone(), true));
    }
    untranslated.first().map(|k| ((*k).clone(), true))
}

/// One comment as gathered by `yt-dlp --write-comments`.
#[derive(Debug, Clone, PartialEq)]
pub struct CommentRow {
    pub author: String,
    pub time_text: String,
    pub likes: Option<u64>,
    pub text: String,
    pub from_uploader: bool,
}

/// Parse the `comments` array of an info.json, capped at `max` rows.
/// Returns the rows shown and the total gathered (so the caller can say how
/// much is missing).
pub fn parse_comments(info: &Value, max: usize) -> (Vec<CommentRow>, usize) {
    let Some(arr) = info.get("comments").and_then(|v| v.as_array()) else {
        return (Vec::new(), 0);
    };
    let total = arr.len();
    let rows = arr
        .iter()
        .take(max)
        .map(|c| CommentRow {
            author: c
                .get("author")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown")
                .trim()
                .to_string(),
            time_text: c
                .get("time_text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
            likes: c.get("like_count").and_then(|v| v.as_u64()),
            text: c
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
            from_uploader: c
                .get("author_is_uploader")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        })
        .collect();
    (rows, total)
}

/// One entry of the `formats` array of an info.json.
#[derive(Debug, Clone, PartialEq)]
pub struct FormatRow {
    pub format_id: String,
    pub ext: String,
    pub resolution: Option<String>,
    pub fps: Option<f64>,
    pub tbr: Option<f64>,
    pub size_bytes: Option<u64>,
    pub note: String,
    pub video_only: bool,
    pub audio_only: bool,
}

/// Parse the `formats` array of an info.json, capped at `max_rows` rows.
pub fn parse_formats(info: &Value, max_rows: usize) -> (Vec<FormatRow>, usize) {
    let Some(arr) = info.get("formats").and_then(|v| v.as_array()) else {
        return (Vec::new(), 0);
    };
    let total = arr.len();
    let rows = arr
        .iter()
        .take(max_rows)
        .map(|f| {
            let vcodec = f.get("vcodec").and_then(|v| v.as_str()).unwrap_or("none");
            let acodec = f.get("acodec").and_then(|v| v.as_str()).unwrap_or("none");
            let has_video = vcodec != "none";
            let has_audio = acodec != "none";
            FormatRow {
                format_id: f
                    .get("format_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?")
                    .to_string(),
                ext: f
                    .get("ext")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?")
                    .to_string(),
                resolution: f
                    .get("resolution")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                fps: f.get("fps").and_then(|v| v.as_f64()),
                tbr: f.get("tbr").and_then(|v| v.as_f64()),
                size_bytes: f
                    .get("filesize")
                    .and_then(|v| v.as_u64())
                    .or_else(|| f.get("filesize_approx").and_then(|v| v.as_u64())),
                note: f
                    .get("format_note")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                video_only: has_video && !has_audio,
                audio_only: has_audio && !has_video,
            }
        })
        .collect();
    (rows, total)
}

/// What a flat-playlist entry points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlatKind {
    Video,
    Playlist,
}

/// One entry of a `--flat-playlist --dump-json` listing (channel tab).
#[derive(Debug, Clone, PartialEq)]
pub struct FlatEntry {
    pub id: String,
    pub title: String,
    pub url: Option<String>,
    pub duration_secs: Option<f64>,
    pub view_count: Option<u64>,
}

/// Parse the JSONL output of `yt-dlp --dump-json --flat-playlist`.
pub fn parse_flat_jsonl(stdout: &str) -> Vec<FlatEntry> {
    let mut entries = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(id) = val
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        entries.push(FlatEntry {
            id: id.to_string(),
            title: val
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("(Untitled)")
                .trim()
                .to_string(),
            url: val
                .get("url")
                .or_else(|| val.get("webpage_url"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            duration_secs: val.get("duration").and_then(|v| v.as_f64()),
            view_count: val.get("view_count").and_then(|v| v.as_u64()),
        });
    }
    entries
}

fn is_valid_playlist_id(candidate: &str) -> bool {
    // The first character must be alphanumeric so the id can never look like
    // a command-line option when embedded in a URL.
    candidate
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric())
        && candidate.len() <= 128
        && candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The URL to render for a flat entry. URLs coming from yt-dlp output are only
/// trusted on YouTube hosts; anything else falls back to a URL built from the
/// validated id, so nothing here can leave youtube.com or inject an option.
pub fn flat_entry_url(entry: &FlatEntry, kind: FlatKind) -> Option<String> {
    if let Some(url) = &entry.url {
        if url.starts_with("https://www.youtube.com/") || url.starts_with("https://youtu.be/") {
            return Some(url.clone());
        }
    }
    match kind {
        FlatKind::Video if is_valid_video_id(&entry.id) => {
            Some(format!("https://www.youtube.com/watch?v={}", entry.id))
        }
        FlatKind::Playlist if is_valid_playlist_id(&entry.id) => {
            Some(format!(
                "https://www.youtube.com/playlist?list={}",
                entry.id
            ))
        }
        _ => None,
    }
}

fn is_valid_channel_id(candidate: &str) -> bool {
    // The first character must be alphanumeric so the id can never look like
    // a command-line option when embedded in a URL.
    candidate
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric())
        && (2..=64).contains(&candidate.len())
        && candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The channel id of the video, from `channel_id` or a YouTube `channel_url`.
/// Validated so it can be embedded in a URL safely.
pub fn channel_id_from_info(info: &Value) -> Option<String> {
    if let Some(id) = info
        .get("channel_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
    {
        if is_valid_channel_id(id) {
            return Some(id.to_string());
        }
    }
    let url = info
        .get("channel_url")
        .and_then(|v| v.as_str())
        .map(str::trim)?;
    let rest = url
        .strip_prefix("https://www.youtube.com/channel/")
        .or_else(|| url.strip_prefix("https://youtube.com/channel/"))
        .or_else(|| url.strip_prefix("http://www.youtube.com/channel/"))?;
    let id = rest.split(['/', '?', '#']).next().unwrap_or("");
    if is_valid_channel_id(id) {
        Some(id.to_string())
    } else {
        None
    }
}

/// Build a channel tab URL (`videos` / `playlists`) from a validated id. The
/// tab is a fixed set, never model input.
pub fn channel_tab_url(channel_id: &str, tab: &str) -> Option<String> {
    if !is_valid_channel_id(channel_id) || !matches!(tab, "videos" | "playlists") {
        return None;
    }
    Some(format!(
        "https://www.youtube.com/channel/{channel_id}/{tab}"
    ))
}

fn format_bytes(n: u64) -> String {
    const KB: f64 = 1024.0;
    if n as f64 >= KB * KB * KB {
        format!("{:.1}GB", n as f64 / (KB * KB * KB))
    } else if n as f64 >= KB * KB {
        format!("{:.1}MB", n as f64 / (KB * KB))
    } else if n as f64 >= KB {
        format!("{:.1}KB", n as f64 / KB)
    } else {
        format!("{n}B")
    }
}

pub fn render_comments_section(rows: &[CommentRow], total: usize, max: usize) -> String {
    let mut out = String::from("\n## Comments\n\n");
    if rows.is_empty() {
        out.push_str("_No comments gathered for this video._\n");
        return out;
    }
    for row in rows {
        let uploader = if row.from_uploader { " (uploader)" } else { "" };
        let time = if row.time_text.is_empty() {
            String::new()
        } else {
            format!(" · {}", row.time_text)
        };
        let likes = row
            .likes
            .map(|n| format!(" · {} likes", format_compact_number(n)))
            .unwrap_or_default();
        let text = truncate_chars(&row.text, MAX_COMMENT_CHARS);
        out.push_str(&format!(
            "- **{}{}**{}{}: {}\n",
            row.author, uploader, time, likes, text
        ));
    }
    if total > rows.len() {
        out.push_str(&format!(
            "\n_Showing {} of {} comments. Raise `max_comments` (max {MAX_MAX_COMMENTS}) to see the rest._\n",
            rows.len(),
            total
        ));
    } else if rows.len() >= max {
        out.push_str(&format!(
            "\n_(cap `max_comments`={max} reached; raise it, max {MAX_MAX_COMMENTS}, if YouTube has more)_\n"
        ));
    }
    out
}

pub fn render_formats_section(rows: &[FormatRow], total: usize) -> String {
    let mut out = String::from("\n## Formats\n\n");
    if rows.is_empty() {
        out.push_str("_No format information available._\n");
        return out;
    }
    out.push_str("| ID | Ext | Quality | FPS | TBR | Size | Note |\n");
    out.push_str("|---|---|---|---|---|---|---|\n");
    for row in rows {
        let quality = row.resolution.clone().unwrap_or_else(|| {
            if row.audio_only {
                "audio only".to_string()
            } else if row.video_only {
                "video only".to_string()
            } else {
                "unknown".to_string()
            }
        });
        let fps = row
            .fps
            .map(|f| format!("{f:.0}"))
            .unwrap_or_else(|| "-".to_string());
        let tbr = row
            .tbr
            .map(|t| format!("{t:.0}k"))
            .unwrap_or_else(|| "-".to_string());
        let size = row
            .size_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            row.format_id, row.ext, quality, fps, tbr, size, row.note
        ));
    }
    if total > rows.len() {
        out.push_str(&format!(
            "\n_Showing {} of {} formats. Raise `max_formats` (max {MAX_MAX_FORMATS}) to see the rest._\n",
            rows.len(),
            total
        ));
    }
    out
}

pub fn render_languages_section(tracks: &[SubtitleTrackInfo]) -> String {
    let mut out = String::from("\n## Subtitle tracks\n\n");
    if tracks.is_empty() {
        out.push_str("_No subtitle tracks listed for this video._\n");
        return out;
    }
    let shown: Vec<&SubtitleTrackInfo> = tracks.iter().take(MAX_LISTED_TRACKS).collect();
    for t in &shown {
        let kind = match (t.automatic, t.translated) {
            (false, _) => "manual",
            (true, false) => "automatic",
            (true, true) => "automatic, machine-translated",
        };
        out.push_str(&format!("- `{}` — {}\n", t.key, kind));
    }
    if tracks.len() > shown.len() {
        out.push_str(&format!("- _…and {} more tracks_\n", tracks.len() - shown.len()));
    }
    let example = shown.first().map(|t| t.key.as_str()).unwrap_or("en");
    out.push_str(&format!(
        "\nPass any key as `lang` (e.g. `lang=\"{example}\"`) to fetch that track; `transcript_source` chooses manual vs automatic.\n"
    ));
    out
}

pub fn render_channel_videos_section(entries: &[FlatEntry], max: usize, more: bool) -> String {
    render_flat_section(
        "Channel uploads",
        entries,
        max,
        more,
        FlatKind::Video,
        "max_channel_videos",
        MAX_MAX_CHANNEL_VIDEOS,
    )
}

pub fn render_playlists_section(entries: &[FlatEntry], max: usize, more: bool) -> String {
    render_flat_section(
        "Channel playlists",
        entries,
        max,
        more,
        FlatKind::Playlist,
        "max_playlists",
        MAX_MAX_PLAYLISTS,
    )
}

fn render_flat_section(
    title: &str,
    entries: &[FlatEntry],
    max: usize,
    more: bool,
    kind: FlatKind,
    cap_param: &str,
    cap_max: usize,
) -> String {
    let mut out = format!("\n## {title}\n\n");
    let shown: Vec<&FlatEntry> = entries.iter().take(max).collect();
    if shown.is_empty() {
        out.push_str("_Nothing listed._\n");
        return out;
    }
    for e in &shown {
        match flat_entry_url(e, kind) {
            Some(url) => {
                let duration = e
                    .duration_secs
                    .map(format_timestamp)
                    .map(|d| format!(" · `{d}`"))
                    .unwrap_or_default();
                let views = e
                    .view_count
                    .map(|v| format!(" · {} views", format_compact_number(v)))
                    .unwrap_or_default();
                out.push_str(&format!("- [{}]({}){}{}\n", e.title, url, duration, views));
            }
            None => out.push_str(&format!("- {} (no valid URL)\n", e.title)),
        }
    }
    if more || entries.len() > shown.len() {
        out.push_str(&format!(
            "\n_Showing the first {}; more exist — raise `{cap_param}` (max {cap_max}) to see them._\n",
            shown.len()
        ));
    }
    out
}

/// Fetch the video's comments into a separate info.json. The cap travels as a
/// clamped integer inside a flag built here; the model never supplies raw
/// yt-dlp options. Failure is tolerated by the caller.
async fn fetch_comments_info(
    yt_dlp: &Path,
    canonical_url: &str,
    work_dir: &Path,
    max_comments: usize,
) -> Result<Value> {
    let output_template = work_dir.join("comments").to_string_lossy().to_string();
    let extractor_args =
        format!("youtube:max_comments=all,{max_comments},{max_comments},{max_comments}");
    let output = tokio::time::timeout(
        Duration::from_secs(60),
        Command::new(yt_dlp)
            .args([
                "--write-info-json",
                "--write-comments",
                "--skip-download",
                "--no-warnings",
                "--no-playlist",
                "--extractor-args",
                &extractor_args,
                "-o",
                &output_template,
                "--",
                canonical_url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .context("yt-dlp comments timed out after 60s")?
    .context("Failed to execute yt-dlp for comments")?;

    let info_path = work_dir.join("comments.info.json");
    if !info_path.is_file() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("yt-dlp gathered no comments: {}", stderr.trim());
    }
    let raw = tokio::fs::read_to_string(&info_path)
        .await
        .context("Failed to read comments info.json")?;
    serde_json::from_str(&raw).context("Invalid JSON in comments info.json")
}

/// Fetch one flat tab of the video's channel, one JSON per line, at most
/// `limit + 1` entries so the caller can tell whether more exist. The URL is
/// built here from the validated channel id and goes behind `--`.
async fn fetch_channel_tab(
    yt_dlp: &Path,
    channel_id: &str,
    tab: &str,
    limit: usize,
) -> Result<Vec<FlatEntry>> {
    let url = channel_tab_url(channel_id, tab)
        .ok_or_else(|| anyhow::anyhow!("Invalid channel id or tab"))?;
    let playlist_end = (limit + 1).to_string();
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        Command::new(yt_dlp)
            .args([
                "--dump-json",
                "--flat-playlist",
                "--playlist-end",
                &playlist_end,
                "--skip-download",
                "--no-warnings",
                "--",
                &url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .context("yt-dlp channel tab timed out after 45s")?
    .context("Failed to execute yt-dlp for channel tab")?;

    if !output.status.success() && output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("yt-dlp channel tab failed: {}", stderr.trim());
    }
    Ok(parse_flat_jsonl(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// Extract chapters from `info.json`.
pub fn parse_chapters(info: &Value) -> Vec<VideoChapter> {
    let Some(arr) = info.get("chapters").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut chapters = Vec::new();
    for item in arr {
        let Some(start_secs) = item.get("start_time").and_then(|v| v.as_f64()) else {
            continue;
        };
        let end_secs = item
            .get("end_time")
            .and_then(|v| v.as_f64())
            .unwrap_or(start_secs);
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if !title.is_empty() {
            chapters.push(VideoChapter {
                start_secs,
                end_secs,
                title,
            });
        }
    }
    chapters
}

/// Extract deduplicated `http(s)://` URLs from a video description.
pub fn extract_urls_from_text(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    for token in text.split_whitespace() {
        let trimmed = token.trim_start_matches(['(', '[', '<', '"', '\'']);
        if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
            continue;
        }
        let cleaned = trimmed.trim_end_matches([')', ']', '>', '.', ',', ';', '"', '\'']);
        if cleaned.len() > 10 && seen.insert(cleaned.to_string()) {
            urls.push(cleaned.to_string());
        }
    }
    urls
}

/// Parse YouTube's `.json3` subtitle format into timestamped cues.
pub fn parse_json3_transcript(raw_json: &str) -> Vec<TranscriptCue> {
    let Ok(val) = serde_json::from_str::<Value>(raw_json) else {
        return Vec::new();
    };
    let Some(events) = val.get("events").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut cues: Vec<TranscriptCue> = Vec::new();
    for event in events {
        let Some(segs) = event.get("segs").and_then(|v| v.as_array()) else {
            continue;
        };
        let start_ms = event
            .get("tStartMs")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let duration_ms = event
            .get("dDurationMs")
            .and_then(|v| v.as_f64())
            .unwrap_or(2000.0);
        let mut text = String::new();
        for seg in segs {
            if let Some(utf8) = seg.get("utf8").and_then(|v| v.as_str()) {
                text.push_str(utf8);
            }
        }
        let cleaned = clean_subtitle_line(&text);
        if cleaned.is_empty() {
            continue;
        }
        let start_secs = (start_ms / 1000.0).max(0.0);
        let end_secs = ((start_ms + duration_ms) / 1000.0).max(start_secs);
        if cues.last().is_some_and(|prev| prev.text == cleaned) {
            continue;
        }
        cues.push(TranscriptCue {
            start_secs,
            end_secs,
            text: cleaned,
        });
    }
    cues
}

/// Parse a WebVTT (`.vtt`) subtitle file into deduplicated timestamped cues.
///
/// Handles YouTube's rolling 2-line auto-generated VTT captions by stripping
/// `<c>` word-timing tags and skipping lines that merely repeat the previous cue.
pub fn parse_vtt_transcript(vtt: &str) -> Vec<TranscriptCue> {
    let mut cues: Vec<TranscriptCue> = Vec::new();
    let mut current_start: Option<f64> = None;
    let mut current_end: f64 = 0.0;
    let mut current_lines: Vec<String> = Vec::new();
    let mut last_emitted_line = String::new();

    let flush_cue = |start: Option<f64>,
                     end: f64,
                     lines: &mut Vec<String>,
                     cues: &mut Vec<TranscriptCue>,
                     last_line: &mut String| {
        let Some(start_secs) = start else {
            lines.clear();
            return;
        };
        let mut new_parts = Vec::new();
        for line in lines.drain(..) {
            let cleaned = clean_subtitle_line(&line);
            if cleaned.is_empty() || cleaned == *last_line {
                continue;
            }
            *last_line = cleaned.clone();
            new_parts.push(cleaned);
        }
        if !new_parts.is_empty() {
            cues.push(TranscriptCue {
                start_secs,
                end_secs: end.max(start_secs),
                text: new_parts.join(" "),
            });
        }
    };

    for raw_line in vtt.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush_cue(
                current_start.take(),
                current_end,
                &mut current_lines,
                &mut cues,
                &mut last_emitted_line,
            );
            continue;
        }
        if line.starts_with("WEBVTT")
            || line.starts_with("Kind:")
            || line.starts_with("Language:")
            || line.starts_with("NOTE")
            || line.starts_with("STYLE")
        {
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once("-->") {
            flush_cue(
                current_start.take(),
                current_end,
                &mut current_lines,
                &mut cues,
                &mut last_emitted_line,
            );
            let start_token = lhs.split_whitespace().next().unwrap_or("");
            let end_token = rhs.split_whitespace().next().unwrap_or("");
            if let Ok(s) = parse_timestamp_seconds(start_token) {
                current_start = Some(s);
                current_end = parse_timestamp_seconds(end_token).unwrap_or(s + 2.0);
            }
            continue;
        }
        // Skip numeric cue identifiers before a timestamp line
        if current_start.is_none() && line.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if current_start.is_some() {
            current_lines.push(line.to_string());
        }
    }

    flush_cue(
        current_start.take(),
        current_end,
        &mut current_lines,
        &mut cues,
        &mut last_emitted_line,
    );
    cues
}

/// Coalesce short adjacent subtitle cues into readable sentences/windows
/// (up to `max_window_secs` or `max_chars_per_cue`).
pub fn coalesce_transcript_cues(
    cues: &[TranscriptCue],
    max_window_secs: f64,
    max_chars_per_cue: usize,
) -> Vec<TranscriptCue> {
    let mut merged: Vec<TranscriptCue> = Vec::new();
    for cue in cues {
        let text = cue.text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            let window = cue.start_secs - last.start_secs;
            let combined_len = last.text.len() + 1 + text.len();
            let ends_sentence = last.text.ends_with(['.', '?', '!']);
            if window <= max_window_secs && combined_len <= max_chars_per_cue && !ends_sentence {
                last.text.push(' ');
                last.text.push_str(text);
                last.end_secs = cue.end_secs.max(last.end_secs);
                continue;
            }
        }
        merged.push(cue.clone());
    }
    merged
}

fn clean_subtitle_line(raw: &str) -> String {
    // Strip inline VTT tags like <00:00:01.234><c>word</c> or <i>...</i>
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

// =============================================================================
// 3. youtube_frames
// =============================================================================

#[derive(Debug, Deserialize)]
struct YoutubeFramesArgs {
    url: String,
    timestamps: Vec<String>,
    #[serde(default)]
    reason: Option<String>,
}

/// Extract 1 to 6 PNG frames from a YouTube video at exact timestamps by
/// downloading a 2-second clip via `yt-dlp --download-sections` and extracting
/// a still PNG frame with `ffmpeg`.
///
/// Every output frame includes a `path: <abs_path>` line so `extract_tool_result_images`
/// automatically attaches the PNGs for native-vision models (Tier A), plus a
/// `workspace_path:` line when running inside a workspace so non-vision models
/// (Tier B) can inspect them via `image_analysis`.
pub async fn youtube_frames(
    args: &Value,
    output_dir: Option<&Path>,
    workspace_root: Option<&Path>,
) -> Result<String> {
    let yt_dlp = resolve_yt_dlp_bin().ok_or_else(|| {
        anyhow::anyhow!("yt-dlp binary not found on PATH. Install yt-dlp to use youtube_frames.")
    })?;
    let ffmpeg = resolve_ffmpeg_bin().ok_or_else(|| {
        anyhow::anyhow!("ffmpeg binary not found on PATH. Install ffmpeg to use youtube_frames.")
    })?;

    let parsed: YoutubeFramesArgs = serde_json::from_value(args.clone())
        .map_err(|e| anyhow::anyhow!("Invalid youtube_frames arguments: {e}"))?;

    let (video_id, canonical_url) = normalize_youtube_target(&parsed.url)?;
    if parsed.timestamps.is_empty() {
        bail!("youtube_frames requires at least 1 timestamp in 'timestamps'");
    }
    if parsed.timestamps.len() > MAX_FRAMES_PER_CALL {
        bail!(
            "youtube_frames supports at most {MAX_FRAMES_PER_CALL} timestamps per call (got {})",
            parsed.timestamps.len()
        );
    }

    let mut parsed_timestamps: Vec<(String, f64)> = Vec::with_capacity(parsed.timestamps.len());
    for raw_ts in &parsed.timestamps {
        let secs = parse_timestamp_seconds(raw_ts)?;
        parsed_timestamps.push((format_timestamp(secs), secs));
    }

    let dir = output_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| blazer_tmp_dir().join("youtube_frames"));
    tokio::fs::create_dir_all(&dir)
        .await
        .with_context(|| format!("Failed to create output directory {}", dir.display()))?;

    let work_dir = blazer_tmp_dir().join(format!(
        "yt-frames-{}-{}",
        video_id,
        uuid::Uuid::new_v4().simple()
    ));
    tokio::fs::create_dir_all(&work_dir).await?;

    let res = extract_frames_via_clips(
        &yt_dlp,
        &ffmpeg,
        &video_id,
        &canonical_url,
        &parsed_timestamps,
        parsed.reason.as_deref(),
        &work_dir,
        &dir,
        workspace_root,
    )
    .await;

    let _ = tokio::fs::remove_dir_all(&work_dir).await;
    res
}

#[allow(clippy::too_many_arguments)]
async fn extract_frames_via_clips(
    yt_dlp: &Path,
    ffmpeg: &Path,
    video_id: &str,
    canonical_url: &str,
    parsed_timestamps: &[(String, f64)],
    reason: Option<&str>,
    work_dir: &Path,
    dir: &Path,
    workspace_root: Option<&Path>,
) -> Result<String> {
    let mut out = format!(
        "Extracted {} frame(s) from {canonical_url}",
        parsed_timestamps.len()
    );
    if let Some(reason) = reason.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!(" ({reason})"));
    }
    out.push_str(":\n\n");

    for (idx, (label, secs)) in parsed_timestamps.iter().enumerate() {
        let slug = format_timestamp_slug(*secs);
        let file_name = format!("yt-{video_id}-{slug}.png");
        let file_path = dir.join(&file_name);

        let end_secs = secs + 2.0;
        let section_arg = format!("*{secs:.2}-{end_secs:.2}");
        let clip_prefix = format!("clip_{idx}");
        let clip_template = work_dir
            .join(format!("{clip_prefix}.%(ext)s"))
            .to_string_lossy()
            .to_string();

        let dl_out = tokio::time::timeout(
            Duration::from_secs(45),
            Command::new(yt_dlp)
                .args([
                    "-f",
                    "bestvideo[height<=720][ext=mp4]/bestvideo[height<=720]/best[height<=720]/best",
                    "--download-sections",
                    &section_arg,
                    "--no-warnings",
                    "--no-playlist",
                    "-o",
                    &clip_template,
                    "--",
                    canonical_url,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output(),
        )
        .await
        .with_context(|| format!("yt-dlp timed out downloading clip at {label}"))?
        .with_context(|| format!("Failed to execute yt-dlp for frame at {label}"))?;

        let clip_path = find_downloaded_clip(work_dir, &clip_prefix)
            .await
            .ok_or_else(|| {
                let stderr = String::from_utf8_lossy(&dl_out.stderr);
                anyhow::anyhow!(
                    "yt-dlp did not produce a video clip at {label} ({secs:.1}s): {}",
                    stderr.trim()
                )
            })?;

        let ff_out = tokio::time::timeout(
            Duration::from_secs(30),
            Command::new(ffmpeg)
                .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
                .arg(&clip_path)
                .args([
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale='min(1280,iw)':-2",
                    "-f",
                    "image2pipe",
                    "-vcodec",
                    "png",
                    "-",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output(),
        )
        .await
        .with_context(|| format!("ffmpeg timed out extracting frame at {label}"))?
        .with_context(|| format!("Failed to execute ffmpeg at {label}"))?;

        let _ = tokio::fs::remove_file(&clip_path).await;

        if !ff_out.status.success() || ff_out.stdout.is_empty() {
            let stderr = String::from_utf8_lossy(&ff_out.stderr);
            bail!(
                "ffmpeg failed to capture frame at {label} ({secs:.1}s): {}",
                stderr.trim()
            );
        }

        let png_bytes = ff_out.stdout;
        let dims = png_dimensions(&png_bytes);

        tokio::fs::write(&file_path, &png_bytes)
            .await
            .with_context(|| format!("Failed to write frame PNG to {}", file_path.display()))?;

        out.push_str(&format!("### Frame at `{label}` ({secs:.0}s)\n"));
        out.push_str(&format!("path: {}\n", file_path.display()));
        if let Some(root) = workspace_root {
            if let Ok(rel) = file_path.strip_prefix(root) {
                out.push_str(&format!("workspace_path: {}\n", rel.display()));
            }
        }
        out.push_str("mime_type: image/png\n");
        out.push_str(&format!("size_bytes: {}\n", png_bytes.len()));
        if let Some((w, h)) = dims {
            out.push_str(&format!("dimensions: {w}x{h}\n"));
        }
        out.push('\n');
    }

    out.push_str(
        "Frames captured. Native-vision models receive them automatically; if using `image_analysis`, pass `workspace_path` (or `path`) as the `path` argument.",
    );
    Ok(out)
}

async fn find_downloaded_clip(work_dir: &Path, prefix: &str) -> Option<PathBuf> {
    let mut rd = tokio::fs::read_dir(work_dir).await.ok()?;
    let dot_prefix = format!("{prefix}.");
    while let Ok(Some(entry)) = rd.next_entry().await {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with(&dot_prefix) && !name.ends_with(".part") && !name.ends_with(".ytdl") {
            return Some(path);
        }
    }
    None
}

// =============================================================================
// Formatting helpers
// =============================================================================

/// Read `(width, height)` from a PNG file's IHDR chunk (bytes 16..24).
fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[0..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((w, h))
}

fn format_yyyymmdd(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &trimmed[0..4], &trimmed[4..6], &trimmed[6..8])
    } else {
        trimmed.to_string()
    }
}

fn format_compact_number(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn collapse_whitespace(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        let mut s: String = collapsed.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_windows_executable_names_from_pathext() {
        // Unix (no PATHEXT): only the bare name, exactly as before.
        assert_eq!(executable_names("yt-dlp", ""), vec!["yt-dlp"]);
        // Windows: every PATHEXT extension, then the bare name.
        assert_eq!(
            executable_names("yt-dlp", ".COM;.EXE;.BAT;.CMD"),
            vec![
                "yt-dlp.COM",
                "yt-dlp.EXE",
                "yt-dlp.BAT",
                "yt-dlp.CMD",
                "yt-dlp"
            ]
        );
        // A name that already carries the extension is not extended twice.
        assert_eq!(
            executable_names("ffmpeg.exe", ".COM;.EXE;.BAT;.CMD"),
            vec![
                "ffmpeg.exe.COM",
                "ffmpeg.exe.BAT",
                "ffmpeg.exe.CMD",
                "ffmpeg.exe"
            ]
        );
    }

    #[test]
    fn finds_windows_executables_through_pathext() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("yt-dlp.exe"), b"stub").unwrap();
        let dirs = [dir.path().to_path_buf()];

        // Unix semantics (no PATHEXT): the .exe on disk is invisible, as before.
        assert_eq!(find_in_path("yt-dlp", &dirs, ""), None);
        // Windows semantics: yt-dlp.exe is found without spelling the extension.
        // PATHEXT spells the extension in upper case; the disk name is matched
        // case-insensitively by Windows, so the probe uses the on-disk spelling.
        assert_eq!(
            find_in_path("yt-dlp", &dirs, ".com;.exe;.bat;.cmd"),
            Some(dir.path().join("yt-dlp.exe"))
        );
        // An explicit extension still resolves to the same file.
        assert_eq!(
            find_in_path("yt-dlp.exe", &dirs, ".com;.exe;.bat;.cmd"),
            Some(dir.path().join("yt-dlp.exe"))
        );
    }

    #[test]
    fn windows_lookup_falls_back_to_the_bare_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("yt-dlp"), b"stub").unwrap();
        assert_eq!(
            find_in_path("yt-dlp", &[dir.path().to_path_buf()], ".COM;.EXE"),
            Some(dir.path().join("yt-dlp"))
        );
    }

    #[test]
    fn normalizes_youtube_urls_and_rejects_non_youtube() {
        assert_eq!(
            normalize_youtube_target("dQw4w9WgXcQ").unwrap(),
            (
                "dQw4w9WgXcQ".to_string(),
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string()
            )
        );
        assert_eq!(
            normalize_youtube_target("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s").unwrap(),
            (
                "dQw4w9WgXcQ".to_string(),
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string()
            )
        );
        assert_eq!(
            normalize_youtube_target("https://youtu.be/dQw4w9WgXcQ?si=abc123").unwrap(),
            (
                "dQw4w9WgXcQ".to_string(),
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string()
            )
        );
        assert_eq!(
            normalize_youtube_target("https://www.youtube.com/shorts/dQw4w9WgXcQ").unwrap(),
            (
                "dQw4w9WgXcQ".to_string(),
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string()
            )
        );

        // Security checks: reject option injection and arbitrary hosts
        assert!(normalize_youtube_target("--exec=id").is_err());
        assert!(normalize_youtube_target("-f012345678").is_err());
        assert!(normalize_youtube_target("https://evil.example.com/watch?v=dQw4w9WgXcQ").is_err());
    }

    #[test]
    fn parses_and_formats_timestamps() {
        assert_eq!(parse_timestamp_seconds("04:12").unwrap(), 252.0);
        assert_eq!(parse_timestamp_seconds("[01:02:03]").unwrap(), 3723.0);
        assert_eq!(parse_timestamp_seconds("4m12s").unwrap(), 252.0);
        assert_eq!(parse_timestamp_seconds("95").unwrap(), 95.0);
        assert_eq!(format_timestamp(252.0), "04:12");
        assert_eq!(format_timestamp(3723.0), "01:02:03");
        assert_eq!(format_timestamp_slug(252.0), "04m12s");
    }

    #[test]
    fn parses_vtt_and_deduplicates_rolling_captions() {
        let sample_vtt = r#"WEBVTT
Kind: captions
Language: en

00:00:01.000 --> 00:00:03.000
Hello <00:00:01.500><c>world</c>

00:00:03.000 --> 00:00:05.500
Hello world
This is a &amp; test.

00:00:05.500 --> 00:00:08.000
This is a &amp; test.
And here is the benchmark chart.
"#;
        let cues = parse_vtt_transcript(sample_vtt);
        assert_eq!(cues.len(), 3);
        assert_eq!(cues[0].text, "Hello world");
        assert_eq!(cues[1].text, "This is a & test.");
        assert_eq!(cues[2].text, "And here is the benchmark chart.");

        let coalesced = coalesce_transcript_cues(&cues, 6.0, 180);
        // First two coalesce because "Hello world" does not end with '.' and window <= 6s
        assert_eq!(coalesced.len(), 2);
        assert_eq!(coalesced[0].text, "Hello world This is a & test.");
        assert_eq!(coalesced[1].text, "And here is the benchmark chart.");
    }

    #[test]
    fn parses_json3_transcript() {
        let sample_json3 = r#"{
            "events": [
                {
                    "tStartMs": 12000,
                    "dDurationMs": 3500,
                    "segs": [{"utf8": "First "}, {"utf8": "segment."}]
                },
                {
                    "tStartMs": 15500,
                    "dDurationMs": 2000,
                    "segs": [{"utf8": "\n"}]
                },
                {
                    "tStartMs": 65000,
                    "dDurationMs": 4000,
                    "segs": [{"utf8": "Power draw is 4.2W at idle."}]
                }
            ]
        }"#;
        let cues = parse_json3_transcript(sample_json3);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start_secs, 12.0);
        assert_eq!(cues[0].text, "First segment.");
        assert_eq!(cues[1].start_secs, 65.0);
        assert_eq!(cues[1].text, "Power draw is 4.2W at idle.");
    }

    #[test]
    fn extracts_urls_and_chapters() {
        let desc = "Check out the repo at https://github.com/user/blazer and datasheet (https://example.com/spec.pdf).";
        let urls = extract_urls_from_text(desc);
        assert_eq!(
            urls,
            vec![
                "https://github.com/user/blazer".to_string(),
                "https://example.com/spec.pdf".to_string()
            ]
        );

        let info = serde_json::json!({
            "chapters": [
                {"start_time": 0.0, "end_time": 125.0, "title": "Intro"},
                {"start_time": 125.0, "end_time": 340.0, "title": "Thermals & Power"}
            ]
        });
        let chapters = parse_chapters(&info);
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[1].title, "Thermals & Power");
        assert_eq!(format_timestamp(chapters[1].start_secs), "02:05");
    }

    #[test]
    fn parses_search_jsonl_entries() {
        let raw = r#"{"id": "dQw4w9WgXcQ", "title": "Framework 13 Review", "channel": "LinuxTech", "duration": 615.0, "view_count": 42500, "upload_date": "20261015", "description": "Full review of the AMD board."}"#;
        let entries = parse_search_jsonl(raw);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "dQw4w9WgXcQ");
        assert_eq!(entries[0].duration, "10:15");
        assert_eq!(entries[0].upload_date.as_deref(), Some("2026-10-15"));
    }

    #[test]
    fn selects_single_subtitle_track_avoiding_auto_translations() {
        // English video with no manual subtitles: `automatic_captions` has `en-orig`, `en`
        // (untranslated), and `es` (machine-translated with `tlang=es`).
        // With preferred_langs = ["es", "en"], it MUST reject the `tlang=es` track and pick `en`.
        let info = serde_json::json!({
            "language": "en",
            "subtitles": {},
            "automatic_captions": {
                "en-orig": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en"}],
                "en": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en"}],
                "es": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en&tlang=es"}]
            }
        });
        let prefs = vec!["es".to_string(), "en".to_string()];
        let picked = select_best_subtitle_track(&info, &prefs);
        // `en-orig` is the track YouTube itself labels as the original ASR.
        assert_eq!(picked, Some(("en-orig".to_string(), true)));

        // The video's own language wins even over a manual Spanish track: an
        // uploaded translation of weak auto captions turned "Base Performance"
        // into «rendimiento básico» (2026-11-02). The model translates
        // better from the original than from someone else's translation.
        let info_with_manual_es = serde_json::json!({
            "language": "en",
            "subtitles": {
                "es-419": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=es-419"}]
            },
            "automatic_captions": {
                "en-orig": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en"}]
            }
        });
        assert_eq!(
            select_best_subtitle_track(&info_with_manual_es, &prefs),
            Some(("en-orig".to_string(), true))
        );

        // Manual subtitles in the video's language beat its auto captions.
        let info_with_manual_en = serde_json::json!({
            "language": "en",
            "subtitles": {
                "en": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en"}],
                "es": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=es"}]
            },
            "automatic_captions": {
                "en-orig": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en"}]
            }
        });
        assert_eq!(
            select_best_subtitle_track(&info_with_manual_en, &prefs),
            Some(("en".to_string(), false))
        );

        // Real case (jNMKcaTHwsU, 2026-11-02): declared `en-US`, no manual
        // subtitles, and YouTube's AI-dubbed audio tracks each with their own
        // ASR (`es-ES-orig`, `fr-FR-orig`…). The Spanish one is a dub's
        // transcript; the original is `en-orig`, whose tag lacks the region.
        let dubbed = serde_json::json!({
            "language": "en-US",
            "subtitles": {},
            "automatic_captions": {
                "es-ES-orig": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=es-ES"}],
                "es-ES": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=es-ES"}],
                "fr-FR-orig": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=fr-FR"}],
                "en-orig": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en"}],
                "es": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en&tlang=es"}]
            }
        });
        assert_eq!(
            select_best_subtitle_track(&dubbed, &prefs),
            Some(("en-orig".to_string(), true))
        );

        // No known language: the requested ones decide, as before.
        let unknown_lang = serde_json::json!({
            "subtitles": {
                "es": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=es"}]
            },
            "automatic_captions": {}
        });
        assert_eq!(
            select_best_subtitle_track(&unknown_lang, &prefs),
            Some(("es".to_string(), false))
        );
    }

    #[test]
    fn parses_comments_with_cap_and_total() {
        let info: Value =
            serde_json::from_str(include_str!("fixtures/info_comments.json")).unwrap();
        let (rows, total) = parse_comments(&info, 3);
        assert_eq!(total, 5);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].author, "Alice");
        assert_eq!(rows[0].likes, Some(12));
        assert_eq!(rows[0].time_text, "2 days ago");
        assert!(!rows[0].from_uploader);

        let (all, total_all) = parse_comments(&info, 100);
        assert_eq!(total_all, 5);
        assert_eq!(all.len(), 5);
        assert!(all[4].from_uploader);

        // The section says how much is missing and how to ask for the rest.
        let section = render_comments_section(&rows, total, 3);
        assert!(section.contains("3 of 5"), "section was: {section}");
        assert!(section.contains("max_comments"), "section was: {section}");
        let full = render_comments_section(&all, total_all, 100);
        assert!(!full.contains("of 5"), "section was: {full}");
    }

    #[test]
    fn parses_formats_with_cap() {
        let info: Value =
            serde_json::from_str(include_str!("fixtures/info_formats.json")).unwrap();
        let (rows, total) = parse_formats(&info, 4);
        assert_eq!(total, 6);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].format_id, "18");
        assert_eq!(rows[0].ext, "mp4");
        assert_eq!(rows[0].resolution.as_deref(), Some("640x360"));
        assert!(!rows[0].video_only && !rows[0].audio_only);
        assert!(rows[2].video_only); // 137: acodec "none"
        assert_eq!(rows[2].size_bytes, Some(65000000));

        let (all, _) = parse_formats(&info, 100);
        assert!(all[4].audio_only); // 140: vcodec "none"
        assert!(all[5].audio_only);

        let section = render_formats_section(&rows, total);
        assert!(section.contains("4 of 6"), "section was: {section}");
        assert!(section.contains("max_formats"), "section was: {section}");
        assert!(section.contains("| 18 |"), "section was: {section}");
    }

    #[test]
    fn lists_subtitle_tracks_and_marks_translations() {
        let info: Value =
            serde_json::from_str(include_str!("fixtures/info_languages.json")).unwrap();
        let tracks = list_subtitle_tracks(&info);
        let get = |k: &str| tracks.iter().find(|t| t.key == k).expect(k);
        assert!(!get("en").automatic && !get("en").translated);
        assert!(!get("es-419").automatic);
        assert!(get("en-orig").automatic && !get("en-orig").translated);
        assert!(get("es").automatic && get("es").translated);
        assert!(get("pt").automatic && get("pt").translated);

        let section = render_languages_section(&tracks);
        assert!(section.contains("`pt`"), "section was: {section}");
        assert!(section.contains("lang="), "section was: {section}");
    }

    #[test]
    fn selects_track_by_transcript_source() {
        let info: Value =
            serde_json::from_str(include_str!("fixtures/info_languages.json")).unwrap();
        let prefs = vec!["es".to_string(), "en".to_string()];
        // `best` keeps today's behaviour: a manual track in the video's own
        // language wins.
        assert_eq!(
            select_track_with_source(&info, &prefs, TranscriptSource::Best),
            Some(("en".to_string(), false))
        );
        assert_eq!(
            select_track_with_source(&info, &prefs, TranscriptSource::Manual),
            Some(("en".to_string(), false))
        );
        // `auto` only looks at untranslated automatic captions.
        assert_eq!(
            select_track_with_source(&info, &prefs, TranscriptSource::Auto),
            Some(("en-orig".to_string(), true))
        );

        // A machine translation (tlang=) is never fetched as `auto`, and
        // `manual` never returns an automatic caption.
        let only_translated = serde_json::json!({
            "subtitles": {},
            "automatic_captions": {
                "es": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=abc&lang=en&tlang=es"}]
            }
        });
        assert_eq!(
            select_track_with_source(&only_translated, &prefs, TranscriptSource::Auto),
            None
        );
        assert_eq!(
            select_track_with_source(&only_translated, &prefs, TranscriptSource::Manual),
            None
        );

        assert_eq!(
            TranscriptSource::parse(Some("manual")).unwrap(),
            TranscriptSource::Manual
        );
        assert_eq!(
            TranscriptSource::parse(None).unwrap(),
            TranscriptSource::Best
        );
        assert!(TranscriptSource::parse(Some("--exec")).is_err());
    }

    #[test]
    fn parses_flat_channel_jsonl() {
        let videos = parse_flat_jsonl(include_str!("fixtures/channel_videos.jsonl"));
        // The non-JSON line is skipped.
        assert_eq!(videos.len(), 3);
        assert_eq!(videos[0].id, "abcdefghijk");
        assert_eq!(videos[0].title, "Latest upload");
        assert_eq!(videos[0].duration_secs, Some(612.0));
        assert_eq!(videos[0].view_count, Some(1000));
        assert_eq!(videos[1].url, None);

        let playlists = parse_flat_jsonl(include_str!("fixtures/channel_playlists.jsonl"));
        assert_eq!(playlists.len(), 2);
        assert_eq!(playlists[1].id, "PLrAMPq456");

        // Renderers build a safe fallback URL from a validated id.
        assert_eq!(
            flat_entry_url(&videos[1], FlatKind::Video).as_deref(),
            Some("https://www.youtube.com/watch?v=lmnopqrstuv")
        );
        assert_eq!(
            flat_entry_url(&playlists[1], FlatKind::Playlist).as_deref(),
            Some("https://www.youtube.com/playlist?list=PLrAMPq456")
        );
        // An id that could inject options or leave YouTube is refused.
        let evil = FlatEntry {
            id: "--exec=id".to_string(),
            title: "x".to_string(),
            url: None,
            duration_secs: None,
            view_count: None,
        };
        assert_eq!(flat_entry_url(&evil, FlatKind::Video), None);
        // A URL coming from yt-dlp output is only trusted on YouTube hosts.
        let foreign = FlatEntry {
            id: "lmnopqrstuv".to_string(),
            title: "x".to_string(),
            url: Some("https://evil.example.com/watch?v=lmnopqrstuv".to_string()),
            duration_secs: None,
            view_count: None,
        };
        assert_eq!(
            flat_entry_url(&foreign, FlatKind::Video).as_deref(),
            Some("https://www.youtube.com/watch?v=lmnopqrstuv")
        );
    }

    #[test]
    fn flat_sections_note_when_capped() {
        let videos = parse_flat_jsonl(include_str!("fixtures/channel_videos.jsonl"));
        let section = render_channel_videos_section(&videos, 2, true);
        assert!(section.contains("Latest upload"), "section was: {section}");
        assert!(!section.contains("Oldest upload"), "section was: {section}");
        assert!(
            section.contains("max_channel_videos"),
            "section was: {section}"
        );

        let playlists = parse_flat_jsonl(include_str!("fixtures/channel_playlists.jsonl"));
        let section = render_playlists_section(&playlists, 10, false);
        assert!(section.contains("Series: ESP32"), "section was: {section}");
        assert!(section.contains("playlist?list=PLrAMPq123"));
        assert!(
            !section.contains("max_playlists"),
            "section was: {section}"
        );
    }

    #[test]
    fn extracts_and_validates_channel_id() {
        let info: Value =
            serde_json::from_str(include_str!("fixtures/info_comments.json")).unwrap();
        assert_eq!(
            channel_id_from_info(&info).as_deref(),
            Some("UCabcdefghijklmnopqrstuv")
        );
        let from_url = serde_json::json!({
            "channel_url": "https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv"
        });
        assert_eq!(
            channel_id_from_info(&from_url).as_deref(),
            Some("UCabcdefghijklmnopqrstuv")
        );
        assert_eq!(
            channel_id_from_info(&serde_json::json!({"channel_id": "--exec=id"})),
            None
        );
        assert_eq!(
            channel_id_from_info(&serde_json::json!({
                "channel_url": "https://evil.example.com/channel/UCabc"
            })),
            None
        );

        assert_eq!(
            channel_tab_url("UCabc", "videos").as_deref(),
            Some("https://www.youtube.com/channel/UCabc/videos")
        );
        assert_eq!(
            channel_tab_url("UCabc", "playlists").as_deref(),
            Some("https://www.youtube.com/channel/UCabc/playlists")
        );
        assert_eq!(channel_tab_url("--exec", "videos"), None);
        assert_eq!(channel_tab_url("UCabc", "--exec"), None);
    }

    #[test]
    fn parses_inspect_options_from_args_with_clamps() {
        let opts = InspectOptions::from_args(&serde_json::json!({})).unwrap();
        assert_eq!(opts, InspectOptions::default());
        assert_eq!(opts.transcript_source, TranscriptSource::Best);
        assert!(!opts.list_languages);
        assert!(!opts.include_comments);
        assert!(!opts.include_channel_videos);
        assert!(!opts.include_playlists);
        assert!(!opts.include_formats);

        let opts = InspectOptions::from_args(&serde_json::json!({
            "transcript_source": "auto",
            "list_languages": true,
            "include_comments": true,
            "max_comments": 5000,
            "include_channel_videos": true,
            "max_channel_videos": 0,
            "include_playlists": true,
            "max_playlists": 7,
            "include_formats": true,
            "max_formats": 3
        }))
        .unwrap();
        assert_eq!(opts.transcript_source, TranscriptSource::Auto);
        assert!(opts.list_languages);
        assert!(opts.include_comments);
        assert!(opts.include_channel_videos);
        assert!(opts.include_playlists);
        assert!(opts.include_formats);
        assert_eq!(opts.max_comments, MAX_MAX_COMMENTS);
        assert_eq!(opts.max_channel_videos, 1);
        assert_eq!(opts.max_playlists, 7);
        assert_eq!(opts.max_formats, 3);

        assert!(InspectOptions::from_args(&serde_json::json!({
            "transcript_source": "--exec"
        }))
        .is_err());
    }

    #[tokio::test]
    #[ignore = "hits live YouTube via yt-dlp and ffmpeg"]
    async fn live_esp32_p4_inspect_and_frames_end_to_end() {
        // 1. youtube_search for "ESP32-P4 review"
        let search_args = serde_json::json!({
            "query": "ESP32-P4 review",
            "max_results": 3
        });
        let search_out = youtube_search(&search_args)
            .await
            .expect("youtube_search should succeed");
        println!("SEARCH OUT:\n{search_out}");
        assert!(search_out.contains("https://www.youtube.com/watch?v="));

        // 2. youtube_inspect on English ESP32-P4 video (`6iZ5jyyye6k`) with default `es,en`
        let inspect_args = serde_json::json!({
            "url": "6iZ5jyyye6k",
            "max_chars": 4000
        });
        let inspect_out = youtube_inspect(&inspect_args, None)
            .await
            .expect("youtube_inspect should succeed on English video");
        println!("INSPECT OUT:\n{inspect_out}");
        assert!(inspect_out.contains("6iZ5jyyye6k"));
        assert!(inspect_out.contains("## Chapters"));
        assert!(inspect_out.contains("## Transcript (`en"));

        // 3. youtube_frames on the same video at 01:00
        let frames_args = serde_json::json!({
            "url": "6iZ5jyyye6k",
            "timestamps": ["01:00"],
            "reason": "ESP32-P4 board overview"
        });
        let frames_out = youtube_frames(&frames_args, None, None)
            .await
            .expect("youtube_frames should succeed via --download-sections");
        println!("FRAMES OUT:\n{frames_out}");
        assert!(frames_out.contains("mime_type: image/png"));
        assert!(frames_out.contains("dimensions:"));
    }
}

/// What this connector teaches the model when it is on.
pub const GUIDE: &str = include_str!("guide.md");
