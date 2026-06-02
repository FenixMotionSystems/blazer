use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::lsp::{make_notification, make_request, Diagnostic};

pub struct LspClient {
    stdin: Mutex<ChildStdin>,
    diagnostics: Arc<Mutex<HashMap<PathBuf, Vec<Diagnostic>>>>,
    /// Tracks files for which LSP has sent a publishDiagnostics response (even if empty).
    /// Allows wait_for_diagnostics to exit early instead of spinning to timeout.
    diagnostics_received: Arc<Mutex<HashSet<PathBuf>>>,
    _child: Mutex<Child>,
    workspace_root: PathBuf,
    next_id: Mutex<u64>,
    /// Files for which didOpen has been sent — LSP servers reject didSave without prior didOpen.
    opened_files: Mutex<HashSet<PathBuf>>,
    /// Per-file monotonically increasing version counter required by LSP spec.
    file_versions: Mutex<HashMap<PathBuf, u64>>,
    shutdown_called: AtomicBool,
}

impl LspClient {
    pub fn spawn(binary: &str, args: &[&str], workspace_root: &Path) -> Result<Arc<Self>> {
        let mut cmd = std::process::Command::new(binary);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn LSP server '{}'", binary))?;

        let stdin = child.stdin.take().context("no stdin")?;
        let stdout = child.stdout.take().context("no stdout")?;

        let diagnostics: Arc<Mutex<HashMap<PathBuf, Vec<Diagnostic>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let diagnostics_received: Arc<Mutex<HashSet<PathBuf>>> =
            Arc::new(Mutex::new(HashSet::new()));

        let diag_clone = Arc::clone(&diagnostics);
        let recv_clone = Arc::clone(&diagnostics_received);

        std::thread::spawn(move || {
            read_lsp_stdout(stdout, diag_clone, recv_clone);
        });

        let client = Arc::new(Self {
            stdin: Mutex::new(stdin),
            diagnostics,
            diagnostics_received,
            _child: Mutex::new(child),
            workspace_root: workspace_root.to_path_buf(),
            next_id: Mutex::new(1),
            opened_files: Mutex::new(HashSet::new()),
            file_versions: Mutex::new(HashMap::new()),
            shutdown_called: AtomicBool::new(false),
        });

        client.initialize()?;
        Ok(client)
    }

    fn next_id(&self) -> u64 {
        let mut id = self.next_id.lock().unwrap();
        let current = *id;
        *id += 1;
        current
    }

    fn send(&self, message: &str) -> Result<()> {
        let mut stdin = self.stdin.lock().unwrap();
        stdin.write_all(message.as_bytes())?;
        stdin.flush()?;
        Ok(())
    }

    fn initialize(&self) -> Result<()> {
        let root_uri = path_to_uri(&self.workspace_root);
        let id = self.next_id();
        let init = make_request(
            id,
            "initialize",
            serde_json::json!({
                "processId": std::process::id(),
                "rootUri": root_uri,
                "capabilities": {
                    "textDocument": {
                        "publishDiagnostics": { "relatedInformation": true }
                    }
                }
            }),
        );
        self.send(&init)?;
        // Give the server time to process initialize before sending initialized.
        // This is blocking intentionally — spawn() is only called from spawn_blocking context.
        std::thread::sleep(std::time::Duration::from_millis(200));
        let initialized = make_notification("initialized", serde_json::json!({}));
        self.send(&initialized)?;
        Ok(())
    }

    /// Send textDocument/didOpen. Must be called before didSave for a given file.
    pub fn did_open(&self, path: &Path, content: &str) -> Result<()> {
        let uri = path_to_uri(path);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("txt");
        let lang_id = ext_to_language_id(ext);
        let msg = make_notification(
            "textDocument/didOpen",
            serde_json::json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": lang_id,
                    "version": 1,
                    "text": content,
                }
            }),
        );
        self.send(&msg)?;
        self.opened_files.lock().unwrap().insert(path.to_path_buf());
        self.file_versions
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), 1);
        Ok(())
    }

    /// Notify the LSP server that a file was saved. Sends didOpen first if needed.
    pub fn did_save(&self, path: &Path) -> Result<()> {
        let uri = path_to_uri(path);
        let content = std::fs::read_to_string(path).unwrap_or_default();

        let already_opened = self.opened_files.lock().unwrap().contains(path);
        if !already_opened {
            self.did_open(path, &content)?;
        }

        let version = {
            let mut versions = self.file_versions.lock().unwrap();
            let v = versions.entry(path.to_path_buf()).or_insert(1);
            *v += 1;
            *v
        };

        // Clear the received flag so wait_for_diagnostics waits for fresh results
        self.diagnostics_received.lock().unwrap().remove(path);

        let change = make_notification(
            "textDocument/didChange",
            serde_json::json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": content }]
            }),
        );
        self.send(&change)?;
        let save = make_notification(
            "textDocument/didSave",
            serde_json::json!({
                "textDocument": { "uri": uri },
                "text": content,
            }),
        );
        self.send(&save)
    }

    pub fn diagnostics_for(&self, path: &Path) -> Vec<Diagnostic> {
        self.diagnostics
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .unwrap_or_default()
    }

    /// Wait up to `timeout_ms` for a fresh publishDiagnostics response for `path`.
    /// Exits as soon as the LSP responds — even if the response is empty (no errors).
    pub fn wait_for_diagnostics(&self, path: &Path, timeout_ms: u64) -> Vec<Diagnostic> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            if self.diagnostics_received.lock().unwrap().contains(path) {
                return self.diagnostics_for(path);
            }
            if std::time::Instant::now() >= deadline {
                return self.diagnostics_for(path);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// Graceful shutdown: send LSP shutdown request, then kill the process.
    /// Safe to call multiple times (idempotent via shutdown_called flag).
    pub fn shutdown(&self) {
        if self.shutdown_called.swap(true, Ordering::SeqCst) {
            return;
        }
        let id = self.next_id();
        let _ = self.send(&make_request(id, "shutdown", serde_json::json!(null)));
        let _ = self.send(&make_notification("exit", serde_json::json!(null)));
        if let Ok(mut child) = self._child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// =============================================================================
// Background stdout reader
// =============================================================================

fn read_lsp_stdout(
    stdout: std::process::ChildStdout,
    diagnostics: Arc<Mutex<HashMap<PathBuf, Vec<Diagnostic>>>>,
    received: Arc<Mutex<HashSet<PathBuf>>>,
) {
    use std::io::{BufRead, BufReader, Read};
    let mut reader = BufReader::new(stdout);
    loop {
        let mut content_length: Option<usize> = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return; // EOF — child process died
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                break;
            }
            if let Some(rest) = line.strip_prefix("Content-Length: ") {
                content_length = rest.trim().parse().ok();
            }
        }
        let len = match content_length {
            Some(l) => l,
            None => continue,
        };
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        let Ok(json) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        if json.get("method").and_then(|m| m.as_str()) == Some("textDocument/publishDiagnostics") {
            if let Some(params) = json.get("params") {
                handle_publish_diagnostics(params, &diagnostics, &received);
            }
        }
    }
}

fn handle_publish_diagnostics(
    params: &Value,
    diagnostics: &Arc<Mutex<HashMap<PathBuf, Vec<Diagnostic>>>>,
    received: &Arc<Mutex<HashSet<PathBuf>>>,
) {
    let uri = params.get("uri").and_then(|u| u.as_str()).unwrap_or("");
    let path = uri_to_path(uri);
    let raw_diags = params
        .get("diagnostics")
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();

    let file_content = std::fs::read_to_string(&path).unwrap_or_default();
    let parsed: Vec<Diagnostic> = raw_diags
        .iter()
        .filter_map(|d| parse_diagnostic(d, &path, &file_content))
        .collect();

    diagnostics.lock().unwrap().insert(path.clone(), parsed);
    // Mark as received even if the diagnostic list is empty — allows wait_for_diagnostics
    // to exit immediately on clean files instead of spinning to the timeout.
    received.lock().unwrap().insert(path);
}

fn parse_diagnostic(d: &Value, path: &Path, file_content: &str) -> Option<Diagnostic> {
    let severity = d.get("severity").and_then(|s| s.as_u64()).unwrap_or(1);
    if severity != 1 {
        return None;
    }
    let message = d.get("message").and_then(|m| m.as_str())?.to_string();
    let range = d.get("range")?;
    let start = range.get("start")?;
    let line = start.get("line").and_then(|l| l.as_u64()).unwrap_or(0) as u32 + 1;
    let col = start.get("character").and_then(|c| c.as_u64()).unwrap_or(0) as u32 + 1;
    // LSP code can be integer (clangd) or string (rust-analyzer)
    let code = d.get("code").and_then(|c| match c {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    let related: Vec<String> = d
        .get("relatedInformation")
        .and_then(|r| r.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let msg = item.get("message").and_then(|m| m.as_str())?;
                    Some(format!("note: {}", msg))
                })
                .collect()
        })
        .unwrap_or_default();
    let surrounding_lines = crate::lsp::extract_surrounding_lines(file_content, line, 3);

    Some(Diagnostic {
        file: path.display().to_string(),
        line,
        col,
        code,
        message,
        surrounding_lines,
        related,
    })
}

// =============================================================================
// URI helpers — percent-encode spaces and special chars for valid file:// URIs
// =============================================================================

fn path_to_uri(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let s = abs.display().to_string();
    let encoded: String = s
        .chars()
        .flat_map(|c| match c {
            ' ' => "%20".chars().collect::<Vec<_>>(),
            '#' => "%23".chars().collect::<Vec<_>>(),
            '?' => "%3F".chars().collect::<Vec<_>>(),
            '%' => "%25".chars().collect::<Vec<_>>(),
            c => vec![c],
        })
        .collect();
    format!("file://{}", encoded)
}

fn uri_to_path(uri: &str) -> PathBuf {
    let path = uri.strip_prefix("file://").unwrap_or(uri);
    let decoded = path
        .replace("%20", " ")
        .replace("%23", "#")
        .replace("%3F", "?")
        .replace("%25", "%");
    PathBuf::from(decoded)
}

fn ext_to_language_id(ext: &str) -> &'static str {
    match ext {
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" => "javascript",
        "py" => "python",
        "c" | "h" => "c",
        "cpp" | "hpp" | "cc" | "cxx" => "cpp",
        "go" => "go",
        "lua" => "lua",
        _ => "plaintext",
    }
}
