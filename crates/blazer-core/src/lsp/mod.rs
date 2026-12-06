use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;

pub mod client;
pub mod hook;
pub mod registry;

// =============================================================================
// Language — maps file extensions to LSP server commands
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    TypeScript, // .ts, .tsx, .js, .jsx
    Python,
    C, // .c, .cpp, .h, .hpp
    Go,
    Lua,
}

impl Language {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "js" | "jsx" => Some(Self::TypeScript),
            "py" => Some(Self::Python),
            "c" | "cpp" | "h" | "hpp" | "cc" | "cxx" => Some(Self::C),
            "go" => Some(Self::Go),
            "lua" => Some(Self::Lua),
            _ => None,
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        path.extension()
            .and_then(|e| e.to_str())
            .and_then(Self::from_extension)
    }

    /// The program that serves this language, whether or not it is installed.
    ///
    /// The registry keys a live server by folder + this name, and a log line
    /// says it: a server is one program on one project, never one language in
    /// general.
    pub fn server_name(&self) -> &'static str {
        match self {
            Self::Rust => "rust-analyzer",
            Self::TypeScript => "typescript-language-server",
            Self::Python => "pyright-langserver",
            Self::C => "clangd",
            Self::Go => "gopls",
            Self::Lua => "lua-language-server",
        }
    }

    /// Returns (binary, args). Returns None if binary not found in PATH.
    pub fn server_command(&self) -> Option<(&'static str, &'static [&'static str])> {
        let bin = self.server_name();
        let args: &'static [&'static str] = match self {
            Self::Rust => &[],
            Self::TypeScript => &["--stdio"],
            Self::Python => &["--stdio"],
            Self::C => &[],
            Self::Go => &[],
            Self::Lua => &[],
        };
        // Only return if binary exists in PATH
        if which_binary(bin) {
            Some((bin, args))
        } else {
            None
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Python => "python",
            Self::C => "cpp",
            Self::Go => "go",
            Self::Lua => "lua",
        }
    }
}

fn which_binary(name: &str) -> bool {
    std::process::Command::new("which")
        .arg(name)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

// =============================================================================
// Diagnostic — one LSP error entry
// =============================================================================

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub file: String,
    pub line: u32, // 1-indexed for display
    pub col: u32,  // 1-indexed for display
    pub code: Option<String>,
    pub message: String,
    pub surrounding_lines: Vec<String>, // ±3 lines around the error
    pub related: Vec<String>,           // relatedInformation notes
}

/// Stable hash of a diagnostic set for stuck-turn detection.
pub fn diagnostics_fingerprint(diags: &[Diagnostic]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for d in diags {
        d.file.hash(&mut hasher);
        d.line.hash(&mut hasher);
        d.col.hash(&mut hasher);
        d.message.hash(&mut hasher);
    }
    hasher.finish()
}

/// Extract ±3 lines around `line` (1-indexed) from file content.
pub fn extract_surrounding_lines(content: &str, line: u32, context: u32) -> Vec<String> {
    let lines: Vec<&str> = content.lines().collect();
    let idx = (line as usize).saturating_sub(1); // convert to 0-indexed
    let start = idx.saturating_sub(context as usize);
    let end = (idx + context as usize + 1).min(lines.len());
    lines[start..end]
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let lineno = start + i + 1; // back to 1-indexed
            if lineno == line as usize {
                format!("{}: {}  // <-- error", lineno, l)
            } else {
                format!("{}: {}", lineno, l)
            }
        })
        .collect()
}

// =============================================================================
// JSON-RPC framing (LSP uses Content-Length over stdio)
// =============================================================================

pub fn frame_message(json: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{}", json.len(), json)
}

pub fn make_request(id: u64, method: &str, params: serde_json::Value) -> String {
    frame_message(
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string(),
    )
}

pub fn make_notification(method: &str, params: serde_json::Value) -> String {
    frame_message(
        &serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        })
        .to_string(),
    )
}

// =============================================================================
// Oracle prompt formatting
// =============================================================================

/// Format LSP diagnostics into a section for the oracle prompt.
pub fn format_lsp_diagnostics_for_oracle(diags: &[Diagnostic]) -> String {
    let mut out = String::from("## LSP Diagnostics (compiler-grade, no build required)\n\n");
    for d in diags {
        let code = d.code.as_deref().unwrap_or("?");
        out.push_str(&format!(
            "{}:{}:{} [{}] {}\n",
            d.file, d.line, d.col, code, d.message
        ));
        if !d.surrounding_lines.is_empty() {
            out.push_str("\nContext:\n");
            for l in &d.surrounding_lines {
                out.push_str(&format!("  {}\n", l));
            }
        }
        for note in &d.related {
            out.push_str(&format!("\n{}\n", note));
        }
        out.push('\n');
    }
    out
}

/// Build a pre-filled oracle_call invocation string for the stuck escalation prompt.
pub fn build_oracle_call_suggestion(
    diags: &[Diagnostic],
    attempt_history: &[String],
    stuck_turns: u32,
) -> String {
    let first = match diags.first() {
        Some(d) => d,
        None => return String::new(),
    };
    let code = first.code.as_deref().unwrap_or("error");
    let stuck_on = format!(
        "{} [{}] in {}:{} after {} attempts",
        code, first.message, first.file, first.line, stuck_turns
    );
    let context_summary = attempt_history
        .iter()
        .enumerate()
        .map(|(i, h)| format!("Attempt {}: {}", i + 1, h))
        .collect::<Vec<_>>()
        .join(" | ");
    let relevant_files: Vec<String> = diags
        .iter()
        .map(|d| format!("\"{}\"", d.file))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let diag_json = serde_json::json!(diags
        .iter()
        .map(|d| serde_json::json!({
            "file": d.file,
            "line": d.line,
            "col": d.col,
            "code": d.code,
            "message": d.message,
            "surrounding_lines": d.surrounding_lines,
            "related": d.related,
        }))
        .collect::<Vec<_>>());

    // Escape embedded quotes so the pseudo-code output isn't corrupted by error messages
    // that contain `"` (e.g. `expected type "i32"`).
    let escape = |s: &str| s.replace('"', "\\\"");

    format!(
        r#"oracle_call(
  stuck_on = "{stuck_on}",
  question  = "{msg} — describe the exact fix.",
  context_summary = "{context_summary}",
  relevant_files = [{files}],
  lsp_diagnostics = {diags}
)"#,
        stuck_on = escape(&stuck_on),
        msg = escape(&first.message),
        context_summary = escape(&context_summary),
        files = relevant_files.join(", "),
        diags = diag_json,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_from_rs_extension() {
        assert_eq!(Language::from_extension("rs"), Some(Language::Rust));
    }

    #[test]
    fn language_from_tsx_extension() {
        assert_eq!(Language::from_extension("tsx"), Some(Language::TypeScript));
    }

    #[test]
    fn language_unknown_extension_is_none() {
        assert_eq!(Language::from_extension("toml"), None);
    }

    #[test]
    fn diagnostic_fingerprint_is_stable() {
        let d = Diagnostic {
            file: "/src/main.rs".into(),
            line: 10,
            col: 5,
            code: Some("E0308".into()),
            message: "type mismatch".into(),
            surrounding_lines: vec![],
            related: vec![],
        };
        let fp1 = diagnostics_fingerprint(&[d.clone()]);
        let fp2 = diagnostics_fingerprint(&[d]);
        assert_eq!(fp1, fp2);
    }

    #[test]
    fn oracle_lsp_section_contains_error_code() {
        let d = Diagnostic {
            file: "/src/main.rs".into(),
            line: 42,
            col: 18,
            code: Some("E0308".into()),
            message: "mismatched types".into(),
            surrounding_lines: vec!["42: let x = foo();  // <-- error".into()],
            related: vec!["note: expected &str".into()],
        };
        let section = format_lsp_diagnostics_for_oracle(&[d]);
        assert!(section.contains("E0308"));
        assert!(section.contains("42:"));
        assert!(section.contains("note: expected &str"));
    }

    #[test]
    fn framing_roundtrip() {
        let msg = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
        let framed = frame_message(msg);
        assert!(framed.starts_with("Content-Length:"));
        assert!(framed.contains(msg));
    }

    #[test]
    fn extract_surrounding_lines_marks_error_line() {
        let content = "line1\nline2\nline3\nline4\nline5";
        let lines = extract_surrounding_lines(content, 3, 1);
        assert!(lines.iter().any(|l| l.contains("// <-- error")));
        assert_eq!(lines.len(), 3); // lines 2, 3, 4
    }
}
