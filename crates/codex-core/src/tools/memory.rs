use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde_json::Value;

// =============================================================================
// Helpers — extract memory dir paths from host manifest
// =============================================================================

fn memory_dirs_from_manifest(
    manifest: Option<&str>,
) -> (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) {
    let Some(manifest) = manifest else {
        return (None, None, None);
    };
    let Ok(v) = serde_json::from_str::<Value>(manifest) else {
        return (None, None, None);
    };
    let get_path = |key: &str| {
        v.pointer(&format!("/memory/{}", key))
            .or_else(|| v.get(key))
            .and_then(|p| p.as_str())
            .map(PathBuf::from)
    };
    (
        get_path("workspace"),
        get_path("platform"),
        get_path("global"),
    )
}

fn resolve_scope_dir(scope: &str, manifest: Option<&str>) -> Result<PathBuf> {
    let (ws, plat, global) = memory_dirs_from_manifest(manifest);
    match scope {
        "workspace" => ws.ok_or_else(|| anyhow::anyhow!("workspace memory dir not available")),
        "platform" => plat.ok_or_else(|| anyhow::anyhow!("platform memory dir not available")),
        "global" => global.ok_or_else(|| anyhow::anyhow!("global memory dir not available")),
        other => bail!(
            "unknown scope '{}', use: workspace | platform | global",
            other
        ),
    }
}

// =============================================================================
// memory_index — build a JSON index of memory files with section line ranges
// =============================================================================

#[derive(serde::Serialize)]
struct SectionEntry {
    header: String,
    level: u8,
    line_start: usize,
    line_end: usize,
}

#[derive(serde::Serialize)]
struct FileEntry {
    path: String,
    size_bytes: u64,
    sections: Vec<SectionEntry>,
}

#[derive(serde::Serialize)]
struct ScopeIndex {
    dir: String,
    files: Vec<FileEntry>,
}

fn index_directory(dir: &Path) -> Vec<FileEntry> {
    let mut entries = Vec::new();

    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return entries;
    };

    let mut paths: Vec<PathBuf> = read_dir.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        if path.is_dir() {
            // Recurse one level — subdirs like memory/frontend/
            let sub_entries = index_directory(&path);
            entries.extend(sub_entries);
            continue;
        }

        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }

        let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let content = std::fs::read_to_string(&path).unwrap_or_default();
        let sections = parse_sections(&content);

        entries.push(FileEntry {
            path: path.display().to_string(),
            size_bytes,
            sections,
        });
    }

    entries
}

fn parse_sections(content: &str) -> Vec<SectionEntry> {
    let lines: Vec<&str> = content.lines().collect();
    let mut sections: Vec<SectionEntry> = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start_matches('#');
        let hashes = line.len() - trimmed.len();
        if hashes == 0 || hashes > 6 || !line.starts_with('#') {
            continue;
        }
        let level = hashes as u8;
        let header = trimmed.trim().to_string();
        if header.is_empty() {
            continue;
        }

        // Close the previous section
        if let Some(prev) = sections.last_mut() {
            if prev.line_end == 0 {
                prev.line_end = i; // exclusive end = this header's line
            }
        }

        sections.push(SectionEntry {
            header,
            level,
            line_start: i + 1, // 1-indexed
            line_end: 0,       // will be filled in
        });
    }

    // Close the last section
    if let Some(last) = sections.last_mut() {
        if last.line_end == 0 {
            last.line_end = lines.len();
        }
    }

    sections
}

pub async fn memory_index(args: &Value, manifest: Option<&str>) -> Result<String> {
    let scope = args.get("scope").and_then(|s| s.as_str()).unwrap_or("all");

    let (ws_dir, plat_dir, global_dir) = memory_dirs_from_manifest(manifest);

    let mut result = serde_json::Map::new();

    let build_scope = |dir: Option<PathBuf>| -> Option<ScopeIndex> {
        let dir = dir?;
        let files = index_directory(&dir);
        Some(ScopeIndex {
            dir: dir.display().to_string(),
            files,
        })
    };

    match scope {
        "all" => {
            if let Some(idx) = build_scope(ws_dir) {
                result.insert("workspace".into(), serde_json::to_value(idx)?);
            }
            if let Some(idx) = build_scope(plat_dir) {
                result.insert("platform".into(), serde_json::to_value(idx)?);
            }
            if let Some(idx) = build_scope(global_dir) {
                result.insert("global".into(), serde_json::to_value(idx)?);
            }
        }
        "workspace" => {
            if let Some(idx) = build_scope(ws_dir) {
                result.insert("workspace".into(), serde_json::to_value(idx)?);
            }
        }
        "platform" => {
            if let Some(idx) = build_scope(plat_dir) {
                result.insert("platform".into(), serde_json::to_value(idx)?);
            }
        }
        "global" => {
            if let Some(idx) = build_scope(global_dir) {
                result.insert("global".into(), serde_json::to_value(idx)?);
            }
        }
        other => bail!(
            "unknown scope '{}', use: workspace | platform | global | all",
            other
        ),
    }

    if result.is_empty() {
        return Ok(serde_json::to_string_pretty(&serde_json::json!({
            "scope": scope,
            "files": [],
            "note": "Memory directory is empty or not configured."
        }))?);
    }

    Ok(serde_json::to_string_pretty(&result)?)
}

// =============================================================================
// memory_read — read a memory file, optionally just one section
// =============================================================================

pub async fn memory_read(args: &Value) -> Result<String> {
    let path = args
        .get("path")
        .and_then(|p| p.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing 'path' argument"))?;

    let section = args
        .get("section")
        .and_then(|s| s.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let content = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read '{}': {}", path, e))?;

    if let Some(header_query) = section {
        let lines: Vec<&str> = content.lines().collect();
        let sections = parse_sections(&content);

        let hit = sections.iter().find(|s| {
            s.header
                .to_lowercase()
                .contains(&header_query.to_lowercase())
        });

        match hit {
            Some(s) => {
                let start = s.line_start.saturating_sub(1);
                let end = s.line_end.min(lines.len());
                Ok(lines[start..end].join("\n"))
            }
            None => bail!(
                "section '{}' not found in '{}'. Available sections: {}",
                header_query,
                path,
                sections
                    .iter()
                    .map(|s| format!("'{}' (L{}–{})", s.header, s.line_start, s.line_end))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    } else {
        Ok(content)
    }
}

// =============================================================================
// memory_save — write a markdown file to the correct scope directory
// =============================================================================

pub async fn memory_save(args: &Value, manifest: Option<&str>) -> Result<String> {
    let scope = args.get("scope").and_then(|s| s.as_str()).ok_or_else(|| {
        anyhow::anyhow!("missing 'scope' argument (workspace | platform | global)")
    })?;

    let rel_path = args
        .get("path")
        .and_then(|p| p.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing 'path' argument (e.g. 'frontend.md')"))?;

    let content = args
        .get("content")
        .and_then(|c| c.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing 'content' argument"))?;

    let base_dir = resolve_scope_dir(scope, manifest)?;
    let target = base_dir.join(rel_path);

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            anyhow::anyhow!("cannot create directory '{}': {}", parent.display(), e)
        })?;
    }

    std::fs::write(&target, content)
        .map_err(|e| anyhow::anyhow!("cannot write '{}': {}", target.display(), e))?;

    Ok(format!("Memory saved to [{scope}] {}", target.display()))
}
