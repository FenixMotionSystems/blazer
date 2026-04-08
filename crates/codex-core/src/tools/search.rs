use serde_json::Value;
use walkdir::WalkDir;
use std::process::Command;

/// Search for text in files using ripgrep.
///
/// Arguments:
///   pattern      — regex pattern (required)
///   path         — file or directory to search in (optional, defaults to ".")
///   file_pattern — glob filter passed to rg --glob (optional, e.g. "*.rs")
///   case_sensitive — bool, default false
pub async fn search(args: &Value) -> anyhow::Result<String> {
    let pattern = args.get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'pattern' argument"))?;

    // "path" restricts the search to a specific file or directory
    let path = args.get("path").and_then(|v| v.as_str());

    let file_pattern = args.get("file_pattern").and_then(|v| v.as_str());

    let case_sensitive = args.get("case_sensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // Try ripgrep first
    match Command::new("rg").arg("--version").output() {
        Ok(_) => search_with_rg(pattern, path, file_pattern, case_sensitive).await,
        Err(_) => search_fallback(args).await, // rg not in PATH
    }
}

async fn search_with_rg(
    pattern: &str,
    path: Option<&str>,
    file_pattern: Option<&str>,
    case_sensitive: bool,
) -> anyhow::Result<String> {
    let mut cmd = Command::new("rg");

    if !case_sensitive {
        cmd.arg("-i");
    }

    cmd.arg("--line-number");

    if let Some(fp) = file_pattern {
        cmd.arg("-g").arg(fp);
    }

    cmd.arg(pattern);

    // Path comes last (rg positional arg)
    cmd.arg(path.unwrap_or("."));

    let output = cmd.output()?;

    if output.status.success() {
        let out = String::from_utf8_lossy(&output.stdout).to_string();
        if out.is_empty() { Ok("No matches found".to_string()) } else { Ok(out) }
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.trim().is_empty() {
            Ok("No matches found".to_string())
        } else {
            Err(anyhow::anyhow!("Search failed: {}", stderr))
        }
    }
}

/// Find files by glob pattern using walkdir
pub async fn glob_files(args: &Value) -> anyhow::Result<String> {
    let pattern = args.get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'pattern' argument"))?;

    let base_path = args.get("path")
        .and_then(|v| v.as_str())
        .unwrap_or(".");

    let glob_pattern = glob::Pattern::new(pattern)
        .map_err(|e| anyhow::anyhow!("Invalid glob pattern '{}': {}", pattern, e))?;

    let mut files = Vec::new();
    for entry in WalkDir::new(base_path)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
    {
        let path = entry.path();
        if let Some(path_str) = path.to_str() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // Match against both full relative path and filename
            if glob_pattern.matches(path_str) || glob_pattern.matches(name) {
                files.push(path_str.to_string());
            }
        }
    }

    files.sort();
    if files.is_empty() {
        Ok(format!("No files matching '{}'", pattern))
    } else {
        Ok(files.join("\n"))
    }
}

/// Search using walkdir as fallback when ripgrep is not available
pub async fn search_fallback(args: &Value) -> anyhow::Result<String> {
    let pattern = args.get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'pattern' argument"))?;
    
    let file_pattern = args.get("file_pattern")
        .and_then(|v| v.as_str());
    
    let case_sensitive = args.get("case_sensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    
    let mut results = Vec::new();
    
    for entry in WalkDir::new(".")
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
    {
        let path = entry.path();
        
        // Check file pattern if specified
        if let Some(pat) = file_pattern {
            if let Some(filename) = path.file_name().and_then(|n| n.to_str()) {
                if !filename.contains(pat) {
                    continue;
                }
            }
        }
        
        // Search in file content
        if let Ok(content) = std::fs::read_to_string(path) {
            for (line_num, line) in content.lines().enumerate() {
                let search_line = if case_sensitive {
                    line.to_string()
                } else {
                    line.to_lowercase()
                };
                let search_pattern = if case_sensitive {
                    pattern.to_string()
                } else {
                    pattern.to_lowercase()
                };
                
                if search_line.contains(&search_pattern) {
                    results.push(format!(
                        "{}:{}:{}",
                        path.display(),
                        line_num + 1,
                        line
                    ));
                }
            }
        }
    }
    
    if results.is_empty() {
        Ok("No matches found".to_string())
    } else {
        Ok(results.join("\n"))
    }
}
