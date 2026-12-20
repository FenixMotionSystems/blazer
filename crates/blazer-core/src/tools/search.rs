use blazer_common::connectors::{connector_of, Connector, ConnectorsConfig};
use blazer_common::tools::ToolType;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::process::Command;
use walkdir::WalkDir;

use super::bash::truncate_if_long;
use super::system_prompt::{is_browser_tool, is_computer_use_tool};
use super::SessionTools;

/// A tool discovered from a connected MCP server. Plain strings — no blazer-mcp types.
///
/// It travels as JSON when the server publishes the connectors it owns
/// (`GET /api/mcp/tools`) and when a client reads that answer back, so the
/// names on the wire are this one's.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolEntry {
    pub server_name: String,
    pub tool_name: String,
    pub description: String,
    /// The arguments the server declared, whole. The one-line listing cuts it
    /// to stay a listing; `select:` and `include_schema` hand it over as it is,
    /// because a tool with rich arguments reached the model broken otherwise.
    pub input_schema: Value,
    /// A server that says nothing about its tool gets the careful reading:
    /// asking is the default, not the exception.
    #[serde(default)]
    pub annotations: McpToolAnnotations,
}

/// What a server says about one of its tools, and whether the person accepted
/// that. The hints are the standard's (`annotations` in `tools/list`); the
/// card's `always_ask` is Blazer's own, inside the handshake's `_meta`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpToolAnnotations {
    /// `readOnlyHint`: the server says the tool only reads. A hint, not an
    /// order: it only skips the question when the person accepted it when
    /// switching the server on (`hints_accepted`).
    pub read_only: Option<bool>,
    /// `destructiveHint`: the server says the tool changes or deletes.
    pub destructive: Option<bool>,
    /// The connector's card names this tool: a person says yes every time,
    /// YOLO and the web's blanket allow included.
    pub always_ask: bool,
    /// The person accepted the server's `readOnlyHint` when they switched it
    /// on (`trustReadOnlyHints` in its `mcp.json` entry).
    pub hints_accepted: bool,
}

impl McpToolAnnotations {
    /// Only reads, and a person accepted that shortcut. A tool that also says
    /// it destroys is a change, whatever else it says.
    pub fn is_read_only(&self) -> bool {
        self.read_only == Some(true) && self.destructive != Some(true) && self.hints_accepted
    }
}

/// Search for text in files using ripgrep.
///
/// Arguments:
///   pattern      — regex pattern (required)
///   path         — file or directory to search in (optional, defaults to ".")
///   file_pattern — glob filter passed to rg --glob (optional, e.g. "*.rs")
///   case_sensitive — bool, default false
pub async fn search(args: &Value) -> anyhow::Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'pattern' argument"))?;

    // "path" restricts the search to a specific file or directory
    let path = args.get("path").and_then(|v| v.as_str());

    // A path that is not there is its own answer. Answering "No matches found"
    // for a folder nobody can find sends the model hunting for a mistake in its
    // pattern, which is what happened on 06-12 (lote 148).
    if let Some(path) = path {
        if !std::path::Path::new(path).exists() {
            anyhow::bail!(
                "Nothing to search: '{path}' does not exist. Check the path (the workspace root \
                 and the folders inside it are what this tool can see), then search again."
            );
        }
    }

    let file_pattern = args
        .get("glob")
        .and_then(|v| v.as_str())
        .or_else(|| args.get("file_pattern").and_then(|v| v.as_str()));

    let case_sensitive = args
        .get("case_sensitive")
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
    // ripgrep matches `-g` against the paths it prints, and it prints them
    // relative to the folder the *process* runs in. An agent's folder is not
    // that one — one host runs several — so a glob written from the folder
    // (`src/**/*`) threw away every line of a full `src/` and the answer was
    // «No matches found» (13-12, lote 229, the half nobody had reported). The
    // search therefore runs inside the folder it was given, with `.` as the
    // path, and each line gets that folder back so the answer reads as it
    // always did. A file named on its own keeps the plain call: ripgrep ignores
    // globs for a path given explicitly.
    let base = std::path::Path::new(path.unwrap_or("."));
    let inside_the_folder = base.is_dir();

    let mut cmd = Command::new("rg");
    if inside_the_folder {
        cmd.current_dir(base);
    }

    if !case_sensitive {
        cmd.arg("-i");
    }

    cmd.arg("--line-number");

    if let Some(fp) = file_pattern {
        cmd.arg("-g").arg(fp);
    }

    cmd.arg(pattern);

    // Path comes last (rg positional arg)
    cmd.arg(if inside_the_folder {
        "."
    } else {
        path.unwrap_or(".")
    });

    let output = cmd.output()?;

    // ripgrep's exit code is the answer: 0 matched, 1 did not, 2 failed. Only
    // 1 means "no matches"; anything else with an empty stderr used to be
    // reported as "No matches found" too, which told the model its pattern was
    // fine when the search had never run (lote 148).
    match output.status.code() {
        Some(0) => {
            let out = String::from_utf8_lossy(&output.stdout).to_string();
            if out.trim().is_empty() {
                Ok("No matches found".to_string())
            } else {
                let out = if inside_the_folder {
                    with_the_folder_back(&out, base)
                } else {
                    out
                };
                truncate_if_long(out).await
            }
        }
        Some(1) => Ok("No matches found".to_string()),
        code => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = if stderr.trim().is_empty() {
                format!("ripgrep exited with {code:?} and said nothing")
            } else {
                stderr.trim().to_string()
            };
            Err(anyhow::anyhow!("Search failed: {detail}"))
        }
    }
}

/// Undo the `.` rg was run with: it prints `./src/main.rs:3:…`, and a caller
/// that asked about `/…/proyecto` has always been answered with the path it
/// gave. A line that is not `path:line:text` is left alone.
fn with_the_folder_back(matches: &str, base: &std::path::Path) -> String {
    matches
        .lines()
        .map(|line| {
            let rest = line
                .strip_prefix("./")
                .or_else(|| line.strip_prefix(".\\"))
                .and_then(|rest| rest.split_once(':'));
            match rest {
                Some((file, tail)) => format!("{}:{}", base.join(file).display(), tail),
                None => line.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Find files by glob pattern using walkdir
pub async fn glob_files(args: &Value) -> anyhow::Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'pattern' argument"))?;

    let base_path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");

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
            // A pattern is written from the folder being walked (`src/**/*`,
            // `tests/**/*`), so it is matched against the path relative to it.
            // Matching only the full path failed on every folder a local
            // runtime hands over resolved — an agent's folder is absolute — and
            // `src/**/*` answered «No files matching» over a full `src/`
            // (13-12, lote 229). The full path and the bare name stay: a
            // pattern that walks every depth (`**/*.rs`) and one that is only a
            // name keep finding what they always did.
            let relative = glob_relative(path, std::path::Path::new(base_path));
            if glob_pattern.matches(path_str)
                || glob_pattern.matches(&relative)
                || glob_pattern.matches(name)
            {
                files.push(path_str.to_string());
            }
        }
    }

    files.sort();
    if files.is_empty() {
        Ok(format!("No files matching '{}'", pattern))
    } else {
        truncate_if_long(files.join("\n")).await
    }
}

/// The path as a glob spells it: relative to the folder being walked, with `/`
/// between the parts on every platform.
fn glob_relative(path: &std::path::Path, base: &std::path::Path) -> String {
    let relative = path.strip_prefix(base).unwrap_or(path);
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Search using walkdir as fallback when ripgrep is not available.
///
/// The pattern is a REGULAR EXPRESSION, like the one ripgrep gets: this is the
/// same tool either way, and it used to be a bare substring here. On 06-12 the
/// server image (which ships no ripgrep) answered "No matches found" for
/// `多|casos` — an alternation — while the text was in the file and the same
/// pattern found it through a shell `grep`; five turns went on that (lote 148).
pub async fn search_fallback(args: &Value) -> anyhow::Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'pattern' argument"))?;

    let file_pattern = args
        .get("glob")
        .and_then(|v| v.as_str())
        .or_else(|| args.get("file_pattern").and_then(|v| v.as_str()));

    let base_path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");

    let case_sensitive = args
        .get("case_sensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut results = Vec::new();

    let regex = regex::RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|error| {
            anyhow::anyhow!(
                "Invalid pattern '{pattern}': {error}. This is a regular expression, the same as \
                 with ripgrep; escape it (\\|) to search for the character itself."
            )
        })?;

    for entry in WalkDir::new(base_path)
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

        // Search in file content. A file that is not UTF-8 text (an image, a
        // binary) is skipped rather than failing the whole search.
        if let Ok(content) = std::fs::read_to_string(path) {
            for (line_num, line) in content.lines().enumerate() {
                if regex.is_match(line) {
                    results.push(format!("{}:{}:{}", path.display(), line_num + 1, line));
                }
            }
        }
    }

    if results.is_empty() {
        Ok("No matches found".to_string())
    } else {
        truncate_if_long(results.join("\n")).await
    }
}

#[derive(Clone)]
struct ToolSearchEntry {
    tool: ToolType,
    keywords: &'static [&'static str],
}

const TOOL_SEARCH_CATALOG: &[ToolSearchEntry] = &[
    ToolSearchEntry {
        tool: ToolType::ReadFile,
        keywords: &["file", "read", "content", "cat", "inspect"],
    },
    ToolSearchEntry {
        tool: ToolType::WriteFile,
        keywords: &["file", "write", "create", "save", "overwrite"],
    },
    ToolSearchEntry {
        tool: ToolType::EditFile,
        keywords: &["edit", "replace", "patch", "modify", "file"],
    },
    ToolSearchEntry {
        tool: ToolType::ListDir,
        keywords: &["ls", "list", "directory", "tree", "files"],
    },
    ToolSearchEntry {
        tool: ToolType::MoveFile,
        keywords: &["move", "rename", "mv", "path"],
    },
    ToolSearchEntry {
        tool: ToolType::CopyFile,
        keywords: &["copy", "duplicate", "cp", "file"],
    },
    ToolSearchEntry {
        tool: ToolType::Grep,
        keywords: &["grep", "regex", "search", "content", "match"],
    },
    ToolSearchEntry {
        tool: ToolType::Glob,
        keywords: &["glob", "find", "pattern", "files", "paths"],
    },
    ToolSearchEntry {
        tool: ToolType::Bash,
        keywords: &["shell", "bash", "command", "run", "terminal"],
    },
    ToolSearchEntry {
        tool: ToolType::Git,
        keywords: &["git", "branch", "commit", "diff", "pr"],
    },
    ToolSearchEntry {
        tool: ToolType::WorkspaceExec,
        keywords: &["workspace", "exec", "sandbox", "scratch", "lab", "command"],
    },
    ToolSearchEntry {
        tool: ToolType::WorkspacePutAttachment,
        keywords: &[
            "attachment",
            "upload",
            "uploaded",
            "file",
            "zip",
            "pull",
            "workspace",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::WorkspaceManage,
        keywords: &[
            "workspace",
            "clone",
            "github",
            "repo",
            "git",
            "private",
            "pull",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::WorkspaceGuide,
        keywords: &[
            "workspace",
            "guide",
            "workspace.md",
            "notes",
            "gotchas",
            "installed",
            "toolchain",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::ArtifactList,
        keywords: &["artifact", "list", "published", "output", "download"],
    },
    ToolSearchEntry {
        tool: ToolType::ArtifactRead,
        keywords: &["artifact", "read", "content", "inspect", "view"],
    },
    ToolSearchEntry {
        tool: ToolType::ArtifactPublish,
        keywords: &["artifact", "publish", "promote", "export", "output"],
    },
    ToolSearchEntry {
        tool: ToolType::WebFetch,
        keywords: &["web", "fetch", "url", "page", "http", "docs"],
    },
    ToolSearchEntry {
        tool: ToolType::WebSearch,
        keywords: &["web", "search", "internet", "research", "current"],
    },
    ToolSearchEntry {
        tool: ToolType::YoutubeSearch,
        keywords: &[
            "youtube", "video", "search", "review", "talk", "tutorial", "channel", "yt",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::YoutubeInspect,
        keywords: &[
            "youtube",
            "video",
            "inspect",
            "transcript",
            "subtitles",
            "captions",
            "chapters",
            "description",
            "timestamps",
            "yt",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::YoutubeFrames,
        keywords: &[
            "youtube",
            "video",
            "frames",
            "screenshot",
            "timestamp",
            "chart",
            "benchmark",
            "visual",
            "ffmpeg",
            "yt",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::StorageRead,
        keywords: &[
            "storage",
            "nas",
            "webdav",
            "rclone",
            "drive",
            "onedrive",
            "dropbox",
            "nextcloud",
            "synology",
            "mount",
            "stage",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::StorageWrite,
        keywords: &[
            "storage", "nas", "webdav", "rclone", "upload", "drive", "onedrive", "dropbox", "mount",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::ContactsRead,
        keywords: &[
            "contacts",
            "address",
            "email",
            "person",
            "alias",
            "vcard",
            "vcf",
            "directory",
            "contactos",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::ContactsWrite,
        keywords: &[
            "contacts",
            "address",
            "email",
            "vcard",
            "vcf",
            "save",
            "import",
            "contactos",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::GithubRead,
        keywords: &[
            "github", "gh", "issue", "issues", "pr", "pull", "diff", "actions", "ci", "checks",
            "repo",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::GithubWrite,
        keywords: &["github", "gh", "issue", "pr", "pull", "comment", "create"],
    },
    ToolSearchEntry {
        tool: ToolType::FigmaInspect,
        keywords: &[
            "figma",
            "design",
            "ui",
            "frame",
            "component",
            "tokens",
            "layout",
            "css",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::FigmaExport,
        keywords: &["figma", "export", "render", "png", "svg", "frame", "design"],
    },
    ToolSearchEntry {
        tool: ToolType::MailRead,
        keywords: &[
            "mail",
            "email",
            "inbox",
            "correo",
            "thread",
            "unread",
            "mail-hub",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::MailWrite,
        keywords: &[
            "mail",
            "email",
            "draft",
            "send",
            "reply",
            "correo",
            "mail-hub",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::ImageAnalysis,
        keywords: &["image", "vision", "screenshot", "analyze"],
    },
    ToolSearchEntry {
        tool: ToolType::Canvas,
        keywords: &["canvas", "preview", "html", "render", "artifact", "ui"],
    },
    ToolSearchEntry {
        tool: ToolType::CanvasEdit,
        keywords: &["canvas", "edit", "patch", "replace", "preview", "html"],
    },
    ToolSearchEntry {
        tool: ToolType::SubAgent,
        keywords: &["agent", "delegate", "parallel", "worker"],
    },
    ToolSearchEntry {
        tool: ToolType::SubAgentInject,
        keywords: &["agent", "inject", "message", "steer", "async"],
    },
    ToolSearchEntry {
        tool: ToolType::SubAgentResume,
        keywords: &[
            "agent", "resume", "relaunch", "closed", "session", "context",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::Lsp,
        keywords: &["lsp", "hover", "definition", "references", "diagnostics"],
    },
    ToolSearchEntry {
        tool: ToolType::AskUser,
        keywords: &["ask", "user", "question", "clarify", "choice"],
    },
    ToolSearchEntry {
        tool: ToolType::OracleCall,
        keywords: &[
            "oracle", "consult", "stuck", "escalate", "help", "cloud", "teacher",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::TodoCreate,
        keywords: &["todo", "task", "plan", "checklist", "create"],
    },
    ToolSearchEntry {
        tool: ToolType::TodoEdit,
        keywords: &["todo", "task", "update", "status", "priority"],
    },
    ToolSearchEntry {
        tool: ToolType::TodoDelete,
        keywords: &["todo", "task", "delete", "remove"],
    },
    ToolSearchEntry {
        tool: ToolType::TodoComplete,
        keywords: &["todo", "task", "complete", "done"],
    },
    ToolSearchEntry {
        tool: ToolType::TodoReorder,
        keywords: &["todo", "task", "reorder", "plan"],
    },
    ToolSearchEntry {
        tool: ToolType::TodoRead,
        keywords: &["todo", "task", "list", "read"],
    },
    ToolSearchEntry {
        tool: ToolType::TodoLists,
        keywords: &["todo", "task", "lists", "project", "free"],
    },
    ToolSearchEntry {
        tool: ToolType::TodoTake,
        keywords: &["todo", "task", "list", "take", "continue", "resume"],
    },
    ToolSearchEntry {
        tool: ToolType::TodoRelease,
        keywords: &["todo", "task", "list", "release", "free"],
    },
    ToolSearchEntry {
        tool: ToolType::MemoryIndex,
        keywords: &["memory", "index", "scope", "notes", "context"],
    },
    ToolSearchEntry {
        tool: ToolType::MemoryRead,
        keywords: &["memory", "read", "recall", "notes", "section"],
    },
    ToolSearchEntry {
        tool: ToolType::MemorySave,
        keywords: &["memory", "save", "write", "notes", "persist", "store"],
    },
    ToolSearchEntry {
        tool: ToolType::McpCall,
        keywords: &["mcp", "tool", "external", "server"],
    },
    ToolSearchEntry {
        tool: ToolType::HostCapabilities,
        keywords: &[
            "host",
            "capabilities",
            "workspace",
            "attachments",
            "artifacts",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::ToolSearch,
        keywords: &["tool", "search", "schema", "discover", "capabilities"],
    },
    ToolSearchEntry {
        tool: ToolType::GenerateImage,
        keywords: &[
            "image",
            "picture",
            "photo",
            "draw",
            "illustration",
            "art",
            "generate",
            "create",
            "edit",
            "imagen",
            "foto",
            "dibujo",
            "ilustración",
            "generar",
            "muse",
            "flare",
            "sunburst",
            "ember",
            "bolt",
            "blaze",
            "fal",
            "openrouter",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::GenerateVideo,
        keywords: &[
            "video",
            "clip",
            "animate",
            "animation",
            "movie",
            "film",
            "generate",
            "frames",
            "vídeo",
            "animar",
            "generar",
            "muse",
            "seedance",
            "wan",
            "kling",
            "veo",
            "minimax",
            "ember",
            "bolt",
            "blaze",
            "fal",
            "openrouter",
        ],
    },
    ToolSearchEntry {
        tool: ToolType::FindGenerationModels,
        keywords: &[
            "model",
            "models",
            "search",
            "find",
            "catalog",
            "price",
            "pricing",
            "buscar",
            "modelo",
            "modelos",
            "precio",
            "generate",
            "generar",
            "image",
            "video",
            "imagen",
            "vídeo",
            "fal",
            "openrouter",
            "muse",
            "seedance",
            "kling",
            "veo",
        ],
    },
];

/// Extra search words for a tool, beyond its name and description. Every
/// tool is searchable; this only helps the ones people ask for in other
/// words.
fn keywords_for(tool: &ToolType) -> &'static [&'static str] {
    TOOL_SEARCH_CATALOG
        .iter()
        .find(|entry| entry.tool == *tool)
        .map(|entry| entry.keywords)
        .unwrap_or(&[])
}

/// A schema past this is cut in the one-line listing, which every search
/// carries. Asking for one tool gives it whole instead.
const SCHEMA_CHARS_IN_LISTING: usize = 600;

fn render_mcp_tool_line(entry: &McpToolEntry) -> String {
    render_mcp_tool_line_with_schema(entry, false)
}

/// `whole` is what `include_schema` asks for: the arguments as declared.
fn render_mcp_tool_line_with_schema(entry: &McpToolEntry, whole: bool) -> String {
    let schema = entry.input_schema.to_string();
    let shown = if whole {
        schema
    } else {
        schema.chars().take(SCHEMA_CHARS_IN_LISTING).collect()
    };
    format!(
        "mcp_call · {}/{} — {} Arguments: {}",
        entry.server_name, entry.tool_name, entry.description, shown
    )
}

/// One MCP tool as the JSON `select:` answers with, shape-compatible with the
/// built-in tools' summaries plus where the tool lives.
fn render_mcp_tool_summary_json(entry: &McpToolEntry) -> Value {
    json!({
        "server": entry.server_name,
        "name": entry.tool_name,
        "description": entry.description,
        "parameters": entry.input_schema,
        "call": "mcp_call(server_name, tool_name, arguments)",
    })
}

/// How well `tool` answers the search `terms`; zero means it does not match.
fn tool_match_score(tool: &ToolType, terms: &[String]) -> usize {
    let mut score = 0usize;
    let name = tool.name().to_lowercase();
    let description = tool.description().to_lowercase();
    let keywords = keywords_for(tool);

    for term in terms {
        if name == *term {
            score += 30;
        } else if name.contains(term) {
            score += 12;
        }

        if description.contains(term) {
            score += 5;
        }

        for keyword in keywords {
            if *keyword == term {
                score += 10;
            } else if keyword.contains(term) {
                score += 4;
            }
        }
    }

    score
}

/// What to answer when a search matched nothing but a switched-off connector
/// holds a tool that would have matched.
///
/// A connector's tools are not offered to the agent while it is off, so they
/// cannot be listed or called; without this the answer was "No tools matched",
/// which hid both the tool and the reason it was missing (seen 2026-11-17).
fn switched_off_connector_note(
    query: &str,
    terms: &[String],
    allowed_names: Option<&HashSet<String>>,
    connectors: &ConnectorsConfig,
) -> Option<String> {
    let mut found: Vec<(&'static Connector, Vec<String>)> = Vec::new();
    for tool in ToolType::all() {
        if allowed_names.is_some_and(|allowed| allowed.contains(tool.name())) {
            continue;
        }
        let Some(connector) = connector_of(tool) else {
            continue;
        };
        if connectors.is_enabled(connector.id) || tool_match_score(tool, terms) == 0 {
            continue;
        }
        let name = format!("`{}`", tool.name());
        match found.iter_mut().find(|(seen, _)| seen.id == connector.id) {
            Some((_, names)) => names.push(name),
            None => found.push((connector, vec![name])),
        }
    }

    if found.is_empty() {
        return None;
    }
    let what = found
        .iter()
        .map(|(connector, tools)| {
            let is = if tools.len() == 1 {
                "is a tool"
            } else {
                "are tools"
            };
            format!(
                "{} {is} of the {} connector, which is switched off.",
                tools.join(", "),
                connector.name
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let switch = if found.len() == 1 {
        "Switch it on"
    } else {
        "Switch them on"
    };
    Some(format!(
        "No tool is available for '{query}'. {what} {switch} in `/extras` (TUI) or Connectors (web settings), then search again."
    ))
}

fn render_tool_line(tool: ToolType) -> String {
    let args = tool.args_hint();
    let mut flags = String::new();
    if tool.is_destructive() {
        flags.push_str(" [!]");
    } else if !tool.is_read_only() {
        flags.push_str(" [w]");
    }
    if tool.is_network() {
        flags.push_str(" [net]");
    }
    format!(
        "{}({}){}  —  {}",
        tool.name(),
        args,
        flags,
        tool.description()
    )
}

fn render_tool_summary_json(tool: ToolType) -> Value {
    let mut item = json!({
        "name": tool.name(),
        "description": tool.description(),
        "parameters": tool.parameters_schema(),
    });
    item["guidance"] = tool.guidance();
    item
}

/// Why `tool` is not in this session's catalog, when the reason is one the
/// model can act on: a door the person keeps closed, a connector switched
/// off. `None` for the reasons nobody explains (a surface that never had the
/// tool, a definition that blocked it) — those stay a plain "not offered".
fn not_offered_reason(
    tool: &ToolType,
    switches: SessionTools,
    connectors: &ConnectorsConfig,
) -> Option<String> {
    let name = format!("`{}`", tool.name());
    if *tool == ToolType::RunScript && !switches.run_script {
        return Some(format!(
            "{name} is code mode, and it is off in this session. \\ 
             The person opens it with `/tools script`."
        ));
    }
    if is_browser_tool(tool) && !switches.browser {
        return Some(format!(
            "{name} drives the browser, and that door is closed in this session. \\ 
             The person opens it with `/tools browser`."
        ));
    }
    if is_computer_use_tool(tool) && !switches.computer_use {
        return Some(format!(
            "{name} drives the desktop, and that door is closed in this session. \\ 
             The person opens it with `/tools computer-use`."
        ));
    }
    if let Some(connector) = connector_of(tool) {
        if !connectors.is_enabled(connector.id) {
            return Some(format!(
                "{name} is a tool of the {} connector, which is switched off. \\ 
                 Switch it on in `/extras` (TUI) or Connectors (web settings), then search again.",
                connector.name
            ));
        }
    }
    None
}

pub async fn tool_search(args: &Value) -> anyhow::Result<String> {
    tool_search_filtered(args, None, &[], SessionTools::CLOSED).await
}

fn allowed_tool_names_from_manifest(manifest: Option<&str>) -> Option<HashSet<String>> {
    let manifest = manifest?;
    let value = serde_json::from_str::<Value>(manifest).ok()?;
    let available = value
        .get("tools")
        .and_then(|value| value.get("available"))
        .and_then(|value| value.as_array())?;

    let names = available
        .iter()
        .filter_map(|entry| entry.get("id").and_then(|value| value.as_str()))
        .map(str::to_string)
        .collect::<HashSet<_>>();
    Some(names)
}

pub async fn tool_search_filtered(
    args: &Value,
    manifest: Option<&str>,
    mcp_tools: &[McpToolEntry],
    switches: SessionTools,
) -> anyhow::Result<String> {
    tool_search_filtered_with_connectors(
        args,
        manifest,
        mcp_tools,
        &ConnectorsConfig::load(),
        switches,
    )
    .await
}

/// `tool_search_filtered` with the connector switches passed in, so the answer
/// for a switched-off connector can be exercised without reading a real
/// `connectors.json`.
pub async fn tool_search_filtered_with_connectors(
    args: &Value,
    manifest: Option<&str>,
    mcp_tools: &[McpToolEntry],
    connectors: &ConnectorsConfig,
    switches: SessionTools,
) -> anyhow::Result<String> {
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let explicit_max = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .map(|value| value as usize);

    let include_schema = args
        .get("include_schema")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let allowed_names = allowed_tool_names_from_manifest(manifest);

    // No query → compact list of every available tool, one line each
    let Some(query) = query else {
        let mut lines =
            vec!["# Available tools  (use select:<name> to get full schema)\n".to_string()];
        for tool in ToolType::all() {
            if allowed_names
                .as_ref()
                .map(|allowed| allowed.contains(tool.name()))
                .unwrap_or(true)
            {
                lines.push(render_tool_line(tool.clone()));
            }
        }
        if !mcp_tools.is_empty() {
            lines.push("\n## MCP tools".to_string());
            for entry in mcp_tools {
                lines.push(render_mcp_tool_line(entry));
            }
        }
        return Ok(lines.join("\n"));
    };

    if let Some(selection) = query.strip_prefix("select:") {
        let names = selection
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>();

        let mut matches = Vec::new();
        // A known tool this session was not given: refused with its reason,
        // not silently skipped and not handed a schema no call could use —
        // the live failure of lote 261 read as a loaded tool that then could
        // not be invoked at all.
        let mut refused: Vec<String> = Vec::new();
        for requested in names {
            if allowed_names
                .as_ref()
                .is_some_and(|allowed| !allowed.contains(requested))
            {
                if let Some(tool) = ToolType::from_name(requested) {
                    if let Some(reason) = not_offered_reason(&tool, switches, connectors) {
                        refused.push(reason);
                    }
                }
                continue;
            }
            if let Some(tool) = ToolType::from_name(requested) {
                matches.push(render_tool_summary_json(tool));
                continue;
            }
            // `select:correo/mail_send`, or `select:mail_send` when only one
            // server offers it. Same promise as for a built-in tool: the whole
            // schema, this time the server's.
            let (server, tool) = match requested.split_once('/') {
                Some((server, tool)) => (Some(server), tool),
                None => (None, requested),
            };
            if let Some(entry) = mcp_tools
                .iter()
                .find(|entry| entry.tool_name == tool && server.is_none_or(|s| entry.server_name == s))
            {
                matches.push(render_mcp_tool_summary_json(entry));
            }
        }

        if matches.is_empty() {
            if !refused.is_empty() {
                return Ok(refused.join("\n"));
            }
            return Ok(
                "No matching tools. Try a keyword search or check the tool name spelling."
                    .to_string(),
            );
        }

        let mut out = serde_json::to_string_pretty(&matches)?;
        if !refused.is_empty() {
            out.push_str("\n\nNot loaded:\n");
            out.push_str(&refused.join("\n"));
        }
        return Ok(out);
    }

    let terms = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect::<Vec<_>>();

    // Score MCP tools against the same query terms
    let mut mcp_scored: Vec<(usize, &McpToolEntry)> = mcp_tools
        .iter()
        .filter_map(|entry| {
            let mut score = 0usize;
            let name = entry.tool_name.to_lowercase();
            let server = entry.server_name.to_lowercase();
            let desc = entry.description.to_lowercase();
            for term in &terms {
                if name == *term {
                    score += 30;
                } else if name.contains(term.as_str()) {
                    score += 12;
                }
                if server == *term {
                    score += 15;
                } else if server.contains(term.as_str()) {
                    score += 8;
                }
                if desc.contains(term.as_str()) {
                    score += 5;
                }
            }
            (score > 0).then_some((score, entry))
        })
        .collect();
    mcp_scored.sort_by(|a, b| b.0.cmp(&a.0));

    // Every tool this runtime offers, not a hand-kept subset: the catalogue
    // above listed 37 of ~90, and everything else (the generation tools
    // among them) could never be found, however it was asked for.
    let mut scored = ToolType::all()
        .iter()
        .filter(|tool| {
            allowed_names
                .as_ref()
                .map(|allowed| allowed.contains(tool.name()))
                .unwrap_or(true)
        })
        .filter_map(|tool| {
            let score = tool_match_score(tool, &terms);
            (score > 0).then_some((score, tool.clone()))
        })
        .collect::<Vec<_>>();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name().cmp(b.1.name())));
    scored.truncate(explicit_max.unwrap_or(5).clamp(1, 20));

    let mut all_results: Vec<(usize, String)> = scored
        .into_iter()
        .map(|(score, tool)| (score, render_tool_line(tool)))
        .collect();
    for (score, entry) in mcp_scored {
        all_results.push((score, render_mcp_tool_line_with_schema(entry, include_schema)));
    }
    all_results.sort_by(|a, b| b.0.cmp(&a.0));
    let max_results = explicit_max.unwrap_or(5).clamp(1, 20);
    all_results.truncate(max_results);

    if all_results.is_empty() {
        if let Some(note) =
            switched_off_connector_note(query, &terms, allowed_names.as_ref(), connectors)
        {
            return Ok(note);
        }
        return Ok(format!(
            "No tools matched '{query}'. Try broader keywords or call tool_search() with no args."
        ));
    }
    Ok(all_results
        .into_iter()
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join("\n"))
}

#[cfg(test)]
mod tool_search_tests {
    use super::{tool_search_filtered, tool_search_filtered_with_connectors, SessionTools};
    use blazer_common::connectors::ConnectorsConfig;
    use blazer_common::ToolType;
    use serde_json::json;

    fn manifest_with_everything() -> String {
        let available: Vec<_> = ToolType::all()
            .iter()
            .map(|t| json!({ "id": t.name() }))
            .collect();
        json!({ "tools": { "available": available } }).to_string()
    }

    fn manifest_with_only_read_file() -> String {
        json!({ "tools": { "available": [{ "id": "read_file" }] } }).to_string()
    }

    // Live 2026-11-17: with the YouTube connector off (no connectors.json at
    // all), tool_search answered "No tools matched 'youtube'", hiding both the
    // tool and the reason it was missing.
    #[tokio::test]
    async fn a_search_only_the_switched_off_connector_answers_says_so() {
        let out = tool_search_filtered_with_connectors(
            &json!({ "query": "youtube" }),
            Some(&manifest_with_only_read_file()),
            &[],
            &ConnectorsConfig::default(),
            SessionTools::CLOSED,
        )
        .await
        .unwrap();

        assert!(out.contains("youtube_search"), "{out}");
        assert!(out.contains("YouTube connector"), "{out}");
        assert!(out.contains("switched off"), "{out}");
        assert!(out.contains("/extras"), "{out}");
        assert!(!out.contains("No tools matched"), "{out}");
    }

    #[tokio::test]
    async fn a_connector_that_is_on_is_not_offered_as_an_excuse() {
        let mut config = ConnectorsConfig::default();
        config.set_enabled("youtube", true);
        let out = tool_search_filtered_with_connectors(
            &json!({ "query": "youtube" }),
            Some(&manifest_with_only_read_file()),
            &[],
            &config,
            SessionTools::CLOSED,
        )
        .await
        .unwrap();

        assert!(out.contains("No tools matched"), "{out}");
        assert!(!out.contains("switched off"), "{out}");
    }

    #[tokio::test]
    async fn a_plain_tool_outside_the_manifest_never_mentions_connectors() {
        let out = tool_search_filtered_with_connectors(
            &json!({ "query": "generate_video" }),
            Some(&manifest_with_only_read_file()),
            &[],
            &ConnectorsConfig::default(),
            SessionTools::CLOSED,
        )
        .await
        .unwrap();

        assert!(out.contains("No tools matched"), "{out}");
        assert!(!out.contains("connector"), "{out}");
    }

    // Live 2026-10-02: the agent searched "image generation", "muse" and
    // "generate draw picture art" and found nothing, because the search only
    // looked through a hand-kept list of 37 tools.
    #[tokio::test]
    async fn the_agents_own_searches_find_the_generation_tools() {
        let manifest = manifest_with_everything();
        for query in [
            "image generation",
            "muse",
            "generate draw picture art",
            "imagen",
        ] {
            let found = tool_search_filtered(
                &json!({ "query": query }),
                Some(&manifest),
                &[],
                SessionTools::CLOSED,
            )
            .await
            .unwrap();
            assert!(found.contains("generate_image"), "{query}: {found}");
        }
        let video = tool_search_filtered(
            &json!({ "query": "video" }),
            Some(&manifest),
            &[],
            SessionTools::CLOSED,
        )
        .await
        .unwrap();
        assert!(video.contains("generate_video"), "{video}");
    }

    /// A connector's tool with the kind of schema a real one has: a few dozen
    /// documented arguments, with a marker in the last one so a cut schema is
    /// obvious. Around 3.5 KB, the size the design names.
    fn a_tool_with_a_rich_schema() -> super::McpToolEntry {
        let mut properties = serde_json::Map::new();
        for i in 0..40 {
            properties.insert(
                format!("campo_{i}"),
                json!({
                    "type": "string",
                    "description": format!("El campo número {i} de la herramienta, con su explicación de uso."),
                }),
            );
        }
        properties.insert(
            "ultimo_campo".to_string(),
            json!({
                "type": "string",
                "description": "FINAL-MARKER: el argumento que va al final del esquema.",
            }),
        );
        super::McpToolEntry {
            server_name: "correo".to_string(),
            tool_name: "mail_send".to_string(),
            description: "Envía un correo.".to_string(),
            input_schema: json!({ "type": "object", "properties": properties }),
            // No hints: this fixture is about the arguments, not the danger.
            annotations: Default::default(),
        }
    }

    // `tool_search` answered with the first 600 characters of every MCP
    // schema, so a tool with rich arguments reached the model broken: it could
    // not see the last arguments, or that there were more.
    #[tokio::test]
    async fn select_gives_a_mcp_tools_whole_schema() {
        let entry = a_tool_with_a_rich_schema();
        let schema_len = entry.input_schema.to_string().chars().count();
        assert!(schema_len > 3_000, "the fixture is only {schema_len} chars");

        let out = tool_search_filtered(
            &json!({ "query": "select:correo/mail_send" }),
            None,
            &[entry],
            SessionTools::CLOSED,
        )
        .await
        .unwrap();

        assert!(
            out.contains("FINAL-MARKER"),
            "the schema arrived cut: {out}"
        );
        assert!(out.chars().count() > schema_len, "{}", out.chars().count());
        assert!(out.contains("mail_send"), "{out}");
        assert!(out.contains("correo"), "{out}");
    }

    #[tokio::test]
    async fn include_schema_gives_it_whole_in_a_keyword_search() {
        let out = tool_search_filtered(
            &json!({ "query": "mail_send", "include_schema": true }),
            None,
            &[a_tool_with_a_rich_schema()],
            SessionTools::CLOSED,
        )
        .await
        .unwrap();
        assert!(
            out.contains("FINAL-MARKER"),
            "the schema arrived cut: {out}"
        );
    }

    // The listing is another matter: it travels with every prompt, so a rich
    // schema is still cut there.
    #[tokio::test]
    async fn the_listing_still_cuts_a_rich_schema() {
        let out = tool_search_filtered(
            &json!({}),
            None,
            &[a_tool_with_a_rich_schema()],
            SessionTools::CLOSED,
        )
        .await
        .unwrap();
        let line = out
            .lines()
            .find(|line| line.contains("mcp_call · correo/mail_send"))
            .unwrap_or_else(|| panic!("no line for the tool: {out}"));
        assert!(!line.contains("FINAL-MARKER"), "{line}");
        assert!(line.chars().count() <= 700, "{}", line.chars().count());
    }

    #[tokio::test]
    async fn any_offered_tool_is_findable_and_nothing_else() {
        // A tool outside the old catalogue, found by its own name.
        let manifest = manifest_with_everything();
        let found = tool_search_filtered(
            &json!({ "query": "browser_snapshot" }),
            Some(&manifest),
            &[],
            SessionTools::CLOSED,
        )
        .await
        .unwrap();
        assert!(found.contains("browser_snapshot"), "{found}");
        // Not offered here: not listed, however well it matches.
        let only_read = json!({ "tools": { "available": [{ "id": "read_file" }] } }).to_string();
        let found = tool_search_filtered(
            &json!({ "query": "image" }),
            Some(&only_read),
            &[],
            SessionTools::CLOSED,
        )
        .await
        .unwrap();
        assert!(!found.contains("generate_image"), "{found}");
        let listing = tool_search_filtered(&json!({}), Some(&only_read), &[], SessionTools::CLOSED)
            .await
            .unwrap();
        assert!(
            listing.contains("read_file") && !listing.contains("bash("),
            "{listing}"
        );
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;
    use serde_json::json;

    /// The text of the session of 06-12, in a file of its own.
    fn a_file_with_the_python_of_that_day() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("build_nb.py");
        std::fs::write(
            &file,
            "resenas = cargar()\nlos fallos en casos\u{591a}tema exigen revisión\nprint('fin')\n",
        )
        .unwrap();
        (dir, file)
    }

    /// 06-12 18:09: `grep` answered "No matches found" for `多|casos`, which was
    /// in the file. The server has no ripgrep, so this is the fallback: it
    /// matched the pattern as a bare substring while the tool promises a
    /// regular expression.
    #[tokio::test]
    async fn the_fallback_reads_the_pattern_as_a_regular_expression() {
        let (_dir, file) = a_file_with_the_python_of_that_day();
        for pattern in ["\u{591a}|casos", "\u{591a}", "casos", "revisi\u{f3}n"] {
            let out = search_fallback(&json!({
                "pattern": pattern,
                "path": file.to_str().unwrap(),
            }))
            .await
            .unwrap_or_else(|e| panic!("{pattern} failed: {e}"));
            assert!(
                out.contains("casos\u{591a}tema") || out.contains("revisi\u{f3}n"),
                "{pattern} must find the line: {out}"
            );
        }
        // A pattern that is nowhere is still "no matches", not an error.
        let out = search_fallback(&json!({
            "pattern": "no está en ninguna parte",
            "path": file.to_str().unwrap(),
        }))
        .await
        .unwrap();
        assert_eq!(out, "No matches found");
    }

    /// 13-12 (lote 229, point 2, the half the owner did not see): `grep` with a
    /// glob has the same defect as `glob`. ripgrep matches `-g` against the
    /// paths it prints, and it prints them relative to the folder the *process*
    /// runs in. An agent's folder is not the process's — one host runs several
    /// — so `-g 'src/**/*'` threw away every line of a `src/` full of `.rs` and
    /// the answer was "No matches found".
    #[tokio::test]
    async fn a_glob_filter_looks_in_the_folder_it_was_given() {
        // Visible on purpose: one defect at a time.
        let dir = tempfile::Builder::new()
            .prefix("blazer-grep-")
            .tempdir()
            .unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("tests")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.path().join("tests/it.rs"), "fn main() {}\n").unwrap();
        let base = dir.path().to_str().unwrap();

        let found = search(&json!({
            "pattern": "fn main",
            "glob": "src/**/*",
            "path": base,
        }))
        .await
        .unwrap();
        assert!(
            found.contains("main.rs"),
            "`grep -g src/**/*` must find the file under the folder it was given: {found}"
        );
        assert!(
            found.contains(base),
            "the answer keeps naming the file by the path it was given: {found}"
        );

        // And the filter still filters: the same text under `tests/` is not
        // part of what `src/**/*` asked for.
        assert!(
            !found.contains("it.rs"),
            "`src/**/*` must not answer with `tests/it.rs`: {found}"
        );
        let none = search(&json!({
            "pattern": "fn main",
            "glob": "otra-carpeta/**/*",
            "path": base,
        }))
        .await
        .unwrap();
        assert_eq!(none, "No matches found");
    }

    /// The two answers have to be different: a path nobody can find is a
    /// mistake in the path, and calling it "no matches" hides it.
    #[tokio::test]
    async fn a_missing_path_is_not_reported_as_no_matches() {
        let error = search(&json!({
            "pattern": "casos",
            "path": "/nowhere/at/all/build_nb.py",
        }))
        .await
        .expect_err("a path that does not exist cannot be searched");
        let text = error.to_string();
        assert!(text.contains("/nowhere/at/all/build_nb.py"), "{text}");
        assert!(!text.contains("No matches found"), "{text}");

        // And an existing file without the text still says "no matches".
        let (_dir, file) = a_file_with_the_python_of_that_day();
        let out = search(&json!({
            "pattern": "esto no aparece",
            "path": file.to_str().unwrap(),
        }))
        .await
        .unwrap();
        assert_eq!(out, "No matches found");
    }
}

#[cfg(test)]
mod deferred_select_tests {
    use super::tool_search_filtered;
    use crate::tools::SessionTools;
    use blazer_common::ToolType;
    use serde_json::json;

    fn manifest_with_everything() -> String {
        let available: Vec<_> = ToolType::all()
            .iter()
            .map(|t| json!({ "id": t.name() }))
            .collect();
        json!({ "tools": { "available": available } }).to_string()
    }

    /// Lote 262: a deferred tool travels minimal in the native array, so
    /// `select:` is the door to its FULL definition — description and schema
    /// whole, not the one-line summary the array carries.
    #[tokio::test]
    async fn select_of_a_deferred_tool_returns_the_full_definition() {
        let tool = ToolType::GenerateImage;
        assert!(tool.is_deferred(), "the fixture tool is deferred");
        let out = tool_search_filtered(
            &json!({ "query": "select:generate_image" }),
            Some(&manifest_with_everything()),
            &[],
            SessionTools::CLOSED,
        )
        .await
        .unwrap();

        // The full description, not the minimal line.
        assert!(
            out.contains("ember = cheapest"),
            "the full description arrives: {out}"
        );
        assert!(
            !out.contains("Use tool_search to read its full description"),
            "the minimal line is not the answer: {out}"
        );
        // The full schema, with its arguments.
        assert!(out.contains("output_path"), "the schema arrives: {out}");
        assert!(out.contains("\"parameters\""), "{out}");
    }
}
