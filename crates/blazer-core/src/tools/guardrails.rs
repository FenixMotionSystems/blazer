//! Hard guardrails: tool calls that are refused instantly, in EVERY permission
//! mode (the future YOLO included) and for subagents too, without asking
//! anyone. The model gets the reason back as the tool result and has to take
//! another route.
//!
//! Two kinds of protected places:
//! - **Protected subtrees**: nothing inside them may be written, moved or
//!   deleted (`~/.ssh`, `~/.gnupg`, `/etc`, `/usr`, `/boot`, system binary and
//!   kernel dirs, and any `.git` directory).
//! - **Protected roots**: they may not be deleted or moved as a whole, nor
//!   emptied with a glob, but work inside them is fine (`/`, `/home`, the
//!   user's home, the workspace root, the repository root).
//!
//! Deliberately narrow: `rm -rf target/` or `rm -rf /home/me/proj/target`
//! must keep working. Anything merely risky is the job of the approval layer
//! (`bash_classifier`), not of this module.

use std::path::{Component, Path, PathBuf};

use blazer_common::tools::ToolType;

/// Where the call runs: what "~", "." and relative paths mean.
#[derive(Debug, Clone, Default)]
pub struct GuardContext {
    pub home: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    /// Directory that holds `.git` for the workspace, if any.
    pub repo_root: Option<PathBuf>,
}

impl GuardContext {
    /// Build from the agent's workspace directory, the process HOME, and the
    /// nearest enclosing git repository.
    pub fn for_workspace(workspace_root: Option<&Path>) -> Self {
        // The person's real home on purpose, and not `blazer_dir()`: what these
        // guardrails protect is their own files (`~/.ssh`, their home folder,
        // another tool's config), which a build under test may perfectly well
        // be asked to classify. Nothing here writes anything.
        //
        // Windows has no HOME: the user's profile lives in USERPROFILE. Without
        // this fallback `~/.ssh` and `C:\Users\tú` were unprotected there.
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|h| !h.is_empty())
            .map(PathBuf::from);
        let workspace_root = workspace_root.map(Path::to_path_buf);
        let repo_root = workspace_root.as_deref().and_then(find_repo_root);
        Self {
            home,
            workspace_root,
            repo_root,
        }
    }
}

fn find_repo_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

/// Why this call must not run at all, or `None` if the guardrails have no
/// objection (the normal approval rules still apply afterwards).
pub fn hard_block_reason(
    tool: &ToolType,
    args: &serde_json::Value,
    ctx: &GuardContext,
) -> Option<String> {
    let str_arg = |key: &str| args.get(key).and_then(|v| v.as_str());
    let cwd = str_arg("cwd")
        .map(|c| resolve(c, ctx, None))
        .or_else(|| ctx.workspace_root.clone());
    match tool {
        // Reading the credential store hands every key in it to the model
        // provider and the logs (2026-10-03). Reading is refused here; a
        // result that still carries a key is masked by `secrets.rs`.
        ToolType::ReadFile | ToolType::Grep => {
            str_arg("path").and_then(|p| credential_read_block(&resolve(p, ctx, cwd.as_deref())))
        }
        ToolType::WriteFile | ToolType::EditFile | ToolType::NotebookEdit => {
            str_arg("path").and_then(|p| write_block(&resolve(p, ctx, cwd.as_deref()), ctx))
        }
        ToolType::MoveFile => {
            if let Some(reason) =
                str_arg("from").and_then(|p| delete_block(&resolve(p, ctx, cwd.as_deref()), ctx))
            {
                return Some(reason);
            }
            str_arg("to").and_then(|p| write_block(&resolve(p, ctx, cwd.as_deref()), ctx))
        }
        ToolType::CopyFile => {
            // Copying the store into the workspace is reading it with extra steps.
            if let Some(reason) = str_arg("from")
                .and_then(|p| credential_read_block(&resolve(p, ctx, cwd.as_deref())))
            {
                return Some(reason);
            }
            str_arg("to").and_then(|p| write_block(&resolve(p, ctx, cwd.as_deref()), ctx))
        }
        // A generated file is a write like any other: approving the spend
        // does not make ~/.ssh or a .git a place to put it.
        ToolType::GenerateImage | ToolType::GenerateVideo => {
            str_arg("output_path").and_then(|p| write_block(&resolve(p, ctx, cwd.as_deref()), ctx))
        }
        ToolType::Bash | ToolType::WorkspaceExec => {
            str_arg("command")
                .and_then(|c| command_block(tool, c, ctx, cwd.as_deref()))
        }
        ToolType::SuperShellSpawn | ToolType::SuperShellWrite => {
            str_arg("text").and_then(|c| command_block(tool, c, ctx, cwd.as_deref()))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// Blazer's credential store: `~/.blazer/auth.json`, the file `BLAZER_AUTH_FILE`
/// names, and Codex's twin under `~/.codex`. Matched on the path's tail rather
/// than its full text so `~`, `$HOME` and relative spellings all land on it,
/// while an unrelated `auth.json` in a project does not.
fn is_credential_store(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str());
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str());
    // The `*.env` files beside it (`blazer.env`, a leftover `codex.env`) hold
    // keys too.
    if matches!(parent, Some(".blazer") | Some(".codex"))
        && name.is_some_and(|n| n.ends_with(".env"))
    {
        return true;
    }
    if name != Some("auth.json") {
        return false;
    }
    if matches!(parent, Some(".blazer") | Some(".codex")) {
        return true;
    }
    blazer_common::auth::auth_store_path().is_some_and(|store| store == path)
}

fn credential_read_block(path: &Path) -> Option<String> {
    is_credential_store(path).then(|| {
        "Blocked by Blazer's guardrails: that file is the credential store. Opening it would \
         send every API key and login token in it to the model provider and into the logs. \
         You do not need it. If a key is missing, tell the person which environment variable \
         to set (for example FAL_KEY) or that they can add it under their `tui` namespace in \
         ~/.blazer/auth.json themselves — and never ask them to paste a key into the chat."
            .to_string()
    })
}

const SYSTEM_SUBTREES: &[&str] = &[
    "/etc", "/usr", "/boot", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/sys", "/proc",
];

/// Windows system places an agent may never write to. Kept as written so the
/// same list protects both systems: on Windows these are real paths, and on
/// Linux they are simply never reached.
const WINDOWS_SUBTREES: &[&str] = &[
    r"C:\Windows",
    r"C:\Program Files",
    r"C:\Program Files (x86)",
    r"C:\ProgramData",
];

/// Writing here is never legitimate for an agent. `/dev` is handled apart
/// because redirecting to `/dev/null` is everyday shell.
fn protected_subtrees(ctx: &GuardContext) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = SYSTEM_SUBTREES.iter().map(PathBuf::from).collect();
    out.extend(WINDOWS_SUBTREES.iter().map(PathBuf::from));
    if let Some(home) = &ctx.home {
        out.push(home.join(".ssh"));
        out.push(home.join(".gnupg"));
    }
    out
}

/// The places under `home` the YOLO jail must not mount at all (P5, lote 105).
///
/// It is the same list this module already refuses to write and, for the
/// credential store, to read: `~/.ssh`, `~/.gnupg`, `~/.blazer/auth.json`,
/// `~/.codex/auth.json`, the `*.env` beside them, and the store
/// `BLAZER_AUTH_FILE` may have moved elsewhere. Kept here, next to the
/// predicates that decide them, so the jail and the guardrails cannot drift
/// apart: a key folder protected by one and mounted by the other would be a
/// hole with two owners.
pub fn unmounted_in_jail(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for name in [".ssh", ".gnupg"] {
        let path = home.join(name);
        if path.exists() {
            out.push(path);
        }
    }
    for name in [".blazer", ".codex"] {
        let dir = home.join(name);
        let store = dir.join("auth.json");
        if is_credential_store(&store) && store.exists() {
            out.push(store);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_credential_store(&path) && path.exists() {
                out.push(path);
            }
        }
    }
    if let Some(store) = blazer_common::auth::auth_store_path() {
        if is_credential_store(&store) && store.exists() && !out.contains(&store) {
            out.push(store);
        }
    }
    out
}

fn protected_roots(ctx: &GuardContext) -> Vec<PathBuf> {
    let mut out = vec![PathBuf::from("/"), PathBuf::from("/home")];
    if cfg!(windows) {
        // `C:\`, `C:\Users` and the profile root may not be deleted whole.
        for drive in 'C'..='Z' {
            out.push(PathBuf::from(format!("{drive}:\\")));
        }
        out.push(PathBuf::from(r"C:\Users"));
    }
    out.extend(ctx.home.clone());
    out.extend(ctx.workspace_root.clone());
    out.extend(ctx.repo_root.clone());
    out
}

/// Expand `~`, `$HOME`, `${HOME}`, `%USERPROFILE%`, `$env:USERPROFILE`, the
/// Windows temp variables, make relative paths absolute against `cwd`, and
/// normalise `.`/`..` lexically.
fn resolve(raw: &str, ctx: &GuardContext, cwd: Option<&Path>) -> PathBuf {
    let home = ctx.home.as_deref();
    let expanded: PathBuf = if raw == "~" {
        home.map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(raw))
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(raw))
    } else if let Some(rest) = strip_ci_prefix(raw, "$HOME")
        .or_else(|| strip_ci_prefix(raw, "${HOME}"))
        .or_else(|| strip_ci_prefix(raw, "$env:USERPROFILE"))
        .or_else(|| strip_ci_prefix(raw, "${USERPROFILE}"))
        .or_else(|| strip_ci_prefix(raw, "$USERPROFILE"))
        .or_else(|| {
            // `%USERPROFILE%\x` has the variable wrapped, not as a prefix.
            let lower = raw.to_ascii_lowercase();
            lower
                .starts_with("%userprofile%")
                .then(|| &raw["%USERPROFILE%".len()..])
        })
    {
        match home {
            Some(h) => h.join(rest.trim_start_matches(['/', '\\'])),
            None => PathBuf::from(raw),
        }
    } else if let Some(rest) = strip_ci_prefix(raw, "$env:TEMP")
        .or_else(|| strip_ci_prefix(raw, "$env:TMP"))
        .or_else(|| strip_ci_prefix(raw, "%TEMP%"))
        .or_else(|| strip_ci_prefix(raw, "%TMP%"))
        .or_else(|| strip_ci_prefix(raw, "$TMPDIR"))
        .or_else(|| strip_ci_prefix(raw, "${TMPDIR}"))
    {
        temp_dir()
            .map(|t| t.join(rest.trim_start_matches(['/', '\\'])))
            .unwrap_or_else(|| PathBuf::from(raw))
    } else if let Some(rest) = strip_ci_prefix(raw, "$env:WINDIR")
        .or_else(|| strip_ci_prefix(raw, "%WINDIR%"))
        .or_else(|| strip_ci_prefix(raw, "%SYSTEMROOT%"))
    {
        PathBuf::from(r"C:\Windows").join(rest.trim_start_matches(['/', '\\']))
    } else if let Some(rest) =
        strip_ci_prefix(raw, "$env:PROGRAMFILES").or_else(|| strip_ci_prefix(raw, "%PROGRAMFILES%"))
    {
        PathBuf::from(r"C:\Program Files").join(rest.trim_start_matches(['/', '\\']))
    } else {
        PathBuf::from(raw)
    };
    let absolute = if absolute_by_text(&expanded) {
        expanded
    } else {
        match cwd {
            Some(dir) => dir.join(expanded),
            None => expanded,
        }
    };
    normalize(&absolute)
}

/// Does the text say this path is absolute?
///
/// `Path::is_absolute` answers for the host it runs on, and the answer must not
/// depend on that: `E:\proyectos\…` is a Windows path on any machine, and the
/// classifier already reads it that way (`bash_classifier::is_absolute_text`).
/// Joining it onto the working folder made it *look* inside — a measurement
/// taken on a Linux frontend that says nothing about the Windows one (lote 168).
fn absolute_by_text(path: &Path) -> bool {
    path.is_absolute() || crate::tools::bash_classifier::is_absolute_text(&path.to_string_lossy())
}

/// `path` is `root`, or below it, compared the way its own filesystem compares.
///
/// A path with a drive letter is a Windows path and that filesystem compares
/// without case, so `E:\Proyectos\Blazer` and `e:/proyectos/blazer` name one
/// folder. `Path::starts_with` compares components exactly, which read those two
/// as two folders — a write inside the working folder was graded `High` and went
/// to the `auto` reviewer as «fuera_del_proyecto» (lote 168). A Unix path keeps
/// its case. The comparison is the classifier's, so both halves of a call judge
/// a place the same way.
fn is_under(path: &Path, root: &Path) -> bool {
    let root = crate::tools::bash_classifier::normalize_text(&root.to_string_lossy());
    if root.is_empty() {
        return false;
    }
    let path = crate::tools::bash_classifier::normalize_text(&path.to_string_lossy());
    crate::tools::bash_classifier::text_is_under(&path, &root)
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        out
    }
}

/// Case-insensitive `strip_prefix`, for `%USERPROFILE%` and `$env:...`.
fn strip_ci_prefix<'a>(raw: &'a str, prefix: &str) -> Option<&'a str> {
    let head = raw.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &raw[prefix.len()..])
}

fn temp_dir() -> Option<PathBuf> {
    std::env::var_os("TMPDIR")
        .or_else(|| std::env::var_os("TEMP"))
        .or_else(|| std::env::var_os("TMP"))
        .filter(|t| !t.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from("/tmp")))
}

/// Where the table says a temporary directory counts as inside: cleaning up a
/// scratch file the agent itself created is not "leaving the project".
fn is_temporary_path(raw: &str, path: &Path) -> bool {
    let text = raw.replace('\\', "/").to_ascii_lowercase();
    if text.starts_with("/tmp")
        || text.starts_with("/var/tmp")
        || text.starts_with("/dev/shm")
        || text.starts_with("/private/tmp")
        || text.contains("%temp%")
        || text.contains("%tmp%")
        || text.contains("$env:temp")
        || text.contains("$tmpdir")
    {
        return true;
    }
    let temps = [
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        PathBuf::from("/dev/shm"),
    ];
    if temps.iter().any(|t| path.starts_with(t)) {
        return true;
    }
    temp_dir().is_some_and(|t| path.starts_with(&t))
}

/// Does this call write outside the workspace? P3: writing outside asks in
/// `ask` and `edit`; reading outside does not. Temporaries count as inside.
/// Protected places are refused earlier by `hard_block_reason`.
///
/// The answer is about where the bytes land, not about how the path is spelled:
/// a symlink inside the folder that points out of it is a way out, and the file
/// tools follow it (report of lot 102, §5.4).
pub fn writes_outside_workspace(
    tool: &ToolType,
    args: &serde_json::Value,
    ctx: &GuardContext,
) -> bool {
    let str_arg = |key: &str| args.get(key).and_then(|v| v.as_str());
    match tool {
        ToolType::WriteFile | ToolType::EditFile | ToolType::NotebookEdit => {
            str_arg("path").is_some_and(|p| outside_workspace(p, args, ctx))
        }
        // Moving deletes the source as well, so a source outside also leaves
        // the project. Copying *from* outside only reads it.
        ToolType::MoveFile => {
            str_arg("from").is_some_and(|p| outside_workspace(p, args, ctx))
                || str_arg("to").is_some_and(|p| outside_workspace(p, args, ctx))
        }
        ToolType::CopyFile => str_arg("to").is_some_and(|p| outside_workspace(p, args, ctx)),
        // A generated file is a file written where `output_path` says, so it
        // leaves the folder exactly as `write_file` does (report of lot 102,
        // §5.5).
        ToolType::GenerateImage | ToolType::GenerateVideo => {
            str_arg("output_path").is_some_and(|p| outside_workspace(p, args, ctx))
        }
        _ => false,
    }
}

/// Whether one path an argument names lands outside the working folder.
///
/// The body of [`writes_outside_workspace`], one path at a time, so the two
/// questions that need it — does this call write outside, and does it take a
/// file away from outside — answer from the same rule.
fn outside_workspace(raw: &str, args: &serde_json::Value, ctx: &GuardContext) -> bool {
    let Some(workspace) = ctx.workspace_root.as_deref() else {
        return false;
    };
    let real_workspace = real_path(workspace);
    let cwd = args
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(|c| resolve(c, ctx, None))
        .or_else(|| ctx.workspace_root.clone());
    let path = resolve(raw, ctx, cwd.as_deref());
    let named_inside = is_under(&path, workspace);
    // A temporary folder the command names itself counts as inside (design,
    // 14-11): cleaning up a scratch file the agent made is not leaving the
    // project. It does not cover a path that claims to be inside the
    // project and lands in a temporary folder through a link — that is the
    // door this rule would otherwise open.
    if !named_inside && is_temporary_path(raw, &path) {
        return false;
    }
    // A file that does not exist yet is decided by its parent, which is
    // what `real_path` walks. Either spelling being outside is enough: the
    // text is the place the model named, and the real path is where the
    // bytes land.
    let real = real_path(&path);
    let inside = |p: &Path| is_under(p, workspace) || is_under(p, &real_workspace);
    !inside(&path) || !inside(&real)
}

/// The risk level of a tool that writes a file, from where the write lands and
/// what the write does: the four file tools and the two that generate media
/// onto a path, because writing a generated image outside the folder is the
/// write `write_file` outside it (§5.5 of lot 102's report). `None` for
/// anything else: the mode's own list answers those, and the level of a shell
/// command comes from the classifier.
///
/// Lote 227 — a write outside the working folder is the small write a shell
/// write there is: `Medium`, so `auto` runs it (the decision of 13-12-2026:
/// «debe detectar intención, no el dónde») and `edit` and `ask` still ask. A
/// **move** whose source is outside stays `High`: it takes the file away from
/// where it was, which is the delete the classifier also keeps high. The two
/// channels are asked the same thing, so a `copy_file` and a `Copy-Item` to
/// one place never disagree about it (lotes 168 and 170).
pub fn file_write_risk(
    tool: &ToolType,
    args: &serde_json::Value,
    ctx: &GuardContext,
) -> Option<crate::tools::bash_classifier::RiskLevel> {
    use crate::tools::bash_classifier::RiskLevel;
    if !matches!(
        tool,
        ToolType::WriteFile
            | ToolType::EditFile
            | ToolType::NotebookEdit
            | ToolType::MoveFile
            | ToolType::CopyFile
            | ToolType::GenerateImage
            | ToolType::GenerateVideo
    ) {
        return None;
    }
    let takes_away = matches!(tool, ToolType::MoveFile)
        && args
            .get("from")
            .and_then(|v| v.as_str())
            .is_some_and(|from| outside_workspace(from, args, ctx));
    Some(if takes_away {
        RiskLevel::High
    } else if writes_outside_workspace(tool, args, ctx) {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    })
}

/// The path as the OS will actually reach it: follow symlinks in the part that
/// exists, keep the rest as written. A symlink inside the workspace that points
/// at `~/.ssh` must not be a way around the guard.
fn real_path(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canon) = std::fs::canonicalize(&existing) {
            let mut out = canon;
            for part in tail.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (
            existing.file_name().map(|n| n.to_os_string()),
            existing.parent(),
        ) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                existing = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn is_git_internal(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::Normal(n) if n == ".git"))
}

fn both_forms(path: &Path) -> [PathBuf; 2] {
    [path.to_path_buf(), real_path(path)]
}

fn write_block(path: &Path, ctx: &GuardContext) -> Option<String> {
    // The commands the person lets out of the jail: an agent that writes this
    // file gives itself the yes only a person may give.
    let exits = crate::tools::jail_exit::rules_path();
    if path == exits || real_path(path) == real_path(&exits) {
        return Some(format!(
            "Blocked by Blazer's guardrails: '{}' is the person's list of commands allowed outside the jail. Only their answer on a card adds to it.",
            path.display()
        ));
    }
    for p in both_forms(path) {
        if let Some(sub) = protected_subtrees(ctx).iter().find(|s| p.starts_with(s)) {
            return Some(format!(
                "Blocked by Blazer's guardrails: '{}' is inside the protected directory '{}', which an agent may never modify. Work inside the project instead.",
                path.display(),
                sub.display()
            ));
        }
        if is_git_internal(&p) {
            return Some(format!(
                "Blocked by Blazer's guardrails: '{}' is inside a .git directory. Change the repository with the git tool, never by editing .git by hand.",
                path.display()
            ));
        }
    }
    None
}

fn delete_block(path: &Path, ctx: &GuardContext) -> Option<String> {
    if let Some(reason) = write_block(path, ctx) {
        return Some(reason);
    }
    for p in both_forms(path) {
        // Deleting a protected root, or anything that contains one, wipes it.
        if let Some(root) = protected_roots(ctx).iter().find(|r| r.starts_with(&p)) {
            return Some(format!(
                "Blocked by Blazer's guardrails: deleting or moving '{}' would remove '{}' as a whole. Remove the specific files or folders inside it instead.",
                path.display(),
                root.display()
            ));
        }
    }
    None
}

/// `rm -rf ~/*`: a glob that is the last component means "everything in the
/// parent", so the parent is what is really being emptied.
fn glob_parent(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy();
    if name.contains('*') || name.contains('?') || name.contains('[') {
        path.parent().map(Path::to_path_buf)
    } else {
        None
    }
}

fn delete_block_with_glob(raw: &str, ctx: &GuardContext, cwd: Option<&Path>) -> Option<String> {
    let path = resolve(raw, ctx, cwd);
    if let Some(parent) = glob_parent(&path) {
        if protected_roots(ctx).iter().any(|r| *r == parent) {
            return Some(format!(
                "Blocked by Blazer's guardrails: '{}' would empty '{}' entirely. Name the specific files or folders to remove.",
                raw,
                parent.display()
            ));
        }
        return write_block(&parent, ctx);
    }
    delete_block(&path, ctx)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum Tok {
    Word(String),
    /// `;`, `&&`, `||`, `|`, `&`, newline: ends a simple command.
    Sep,
    /// `>` / `>>` (any fd): the next word is written to.
    Redirect,
}

/// Small shell lexer: quotes, backslash escapes, command separators and
/// output redirections. Enough to find what a command deletes or writes; it
/// does not try to be a full shell.
fn lex(input: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = input.chars().peekable();
    let flush = |word: &mut String, in_word: &mut bool, out: &mut Vec<Tok>| {
        if *in_word {
            out.push(Tok::Word(std::mem::take(word)));
            *in_word = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    word.push(q);
                }
            }
            '"' => {
                in_word = true;
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        // Inside double quotes a backslash only escapes these
                        // five; anywhere else it is the Windows separator
                        // (`"C:\Users\ana"`) and has to survive, or the path
                        // stops naming the place it protects. Same rule as
                        // `bash_classifier::lex`.
                        '\\' => match chars.peek().copied() {
                            Some(n) if matches!(n, '"' | '\\' | '$' | '`') || n == '\n' => {
                                chars.next();
                                if n != '\n' {
                                    word.push(n);
                                }
                            }
                            _ => word.push('\\'),
                        },
                        _ => word.push(q),
                    }
                }
            }
            '\\' => {
                in_word = true;
                // A Windows separator (`C:\Users`) must survive. A backslash
                // before a space or a shell metacharacter still escapes it.
                match chars.peek().copied() {
                    Some(n)
                        if n.is_whitespace()
                            || matches!(
                                n,
                                '\'' | '"' | '\\' | ';' | '|' | '&' | '<' | '>' | '(' | ')' | '`'
                            ) =>
                    {
                        chars.next();
                        if n != '\n' {
                            word.push(n);
                        }
                    }
                    _ => word.push('\\'),
                }
            }
            ';' | '\n' | '|' | '&' | '(' | ')' | '`' => {
                // `2>&1` / `&>`: an ampersand glued to a redirect is not a separator.
                if c == '&' && chars.peek() == Some(&'>') {
                    flush(&mut word, &mut in_word, &mut out);
                    chars.next();
                    if chars.peek() == Some(&'>') {
                        chars.next();
                    }
                    out.push(Tok::Redirect);
                    continue;
                }
                flush(&mut word, &mut in_word, &mut out);
                if matches!(c, '|' | '&') && chars.peek() == Some(&c) {
                    chars.next();
                }
                out.push(Tok::Sep);
            }
            '>' => {
                // A leading fd number (`2>`) belongs to the redirect.
                if in_word && word.chars().all(|d| d.is_ascii_digit()) {
                    word.clear();
                    in_word = false;
                } else {
                    flush(&mut word, &mut in_word, &mut out);
                }
                if chars.peek() == Some(&'>') {
                    chars.next();
                }
                if chars.peek() == Some(&'&') {
                    // `>&2`: duplicating a descriptor writes no file.
                    chars.next();
                    while chars
                        .peek()
                        .is_some_and(|d| d.is_ascii_digit() || *d == '-')
                    {
                        chars.next();
                    }
                    continue;
                }
                out.push(Tok::Redirect);
            }
            c if c.is_whitespace() => flush(&mut word, &mut in_word, &mut out),
            _ => {
                in_word = true;
                word.push(c);
            }
        }
    }
    flush(&mut word, &mut in_word, &mut out);
    out
}

/// Split into simple commands, collecting redirect targets separately.
fn simple_commands(input: &str) -> Vec<(Vec<String>, Vec<String>)> {
    let mut cmds = Vec::new();
    let mut words = Vec::new();
    let mut redirects = Vec::new();
    let mut expect_redirect = false;
    for tok in lex(input) {
        match tok {
            Tok::Sep => {
                if !words.is_empty() || !redirects.is_empty() {
                    cmds.push((std::mem::take(&mut words), std::mem::take(&mut redirects)));
                }
                expect_redirect = false;
            }
            Tok::Redirect => expect_redirect = true,
            Tok::Word(w) => {
                if expect_redirect {
                    redirects.push(w);
                    expect_redirect = false;
                } else {
                    words.push(w);
                }
            }
        }
    }
    if !words.is_empty() || !redirects.is_empty() {
        cmds.push((words, redirects));
    }
    cmds
}

const PREFIX_WRAPPERS: &[&str] = &[
    "sudo", "doas", "env", "nice", "nohup", "ionice", "time", "command", "exec", "builtin",
];

/// Drop `sudo -u x`, `env A=B`, `nice -n 5`… so the real program is first.
fn strip_prefixes(words: &[String]) -> &[String] {
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        if PREFIX_WRAPPERS.contains(&w) {
            i += 1;
            // Their own options and VAR=value assignments.
            while i < words.len()
                && (words[i].starts_with('-')
                    || words[i].contains('=') && !words[i].starts_with('/'))
            {
                // `-n 5`, `-u user`: a short option with a separate value.
                if matches!(words[i].as_str(), "-n" | "-u" | "-g" | "-c") && i + 1 < words.len() {
                    i += 1;
                }
                i += 1;
            }
        } else if w.contains('=') && !w.starts_with('/') && !w.starts_with('-') {
            i += 1; // VAR=value before the command
        } else {
            break;
        }
    }
    &words[i..]
}

fn program_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

fn operands(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut after_dashdash = false;
    for a in args {
        if !after_dashdash && a == "--" {
            after_dashdash = true;
            continue;
        }
        if !after_dashdash && a.starts_with('-') && a.len() > 1 {
            continue;
        }
        out.push(a.as_str());
    }
    out
}

fn is_block_device(path: &str) -> bool {
    let Some(dev) = path.strip_prefix("/dev/") else {
        return false;
    };
    [
        "sd", "hd", "vd", "xvd", "nvme", "mmcblk", "disk", "md", "dm-", "loop", "mapper/",
    ]
    .iter()
    .any(|p| dev.starts_with(p))
}

fn is_harmless_device(path: &str) -> bool {
    matches!(
        path,
        "/dev/null" | "/dev/stdout" | "/dev/stderr" | "/dev/tty" | "/dev/zero"
    ) || path.starts_with("/dev/fd/")
}

fn command_block(
    tool: &ToolType,
    command: &str,
    ctx: &GuardContext,
    cwd: Option<&Path>,
) -> Option<String> {
    if crate::tools::bash_classifier::is_fork_bomb_pub(command) {
        return Some("Blocked by Blazer's guardrails: this is a fork bomb.".to_string());
    }
    // The classifier's `Forbidden` row, in one place for both systems:
    // `rm -rf /`, `Remove-Item -Recurse $env:USERPROFILE`, `rd /s /q C:\`,
    // `Format-Volume`, `bcdedit`, `reg delete HKLM`…
    // The classifier gets the home this guardrails pass was built with, not the
    // process's own: `$env:USERPROFILE` and `~` must name the same folder on
    // both halves of the question, and a test that classifies against its own
    // home must not depend on whose machine runs it.
    //
    // Workspace and cwd stay out of it for a command on this machine: this row
    // is about places that are protected whatever the project is (`/`, a
    // user's home, a disk), and the workspace root has its own checks below.
    //
    // `workspace_exec` is the exception, because it runs inside the jail. In
    // there `$HOME` IS `scratch/`, so `~` names a folder of the session's own
    // workspace; reading it as the home of the process that classifies it
    // refused `cd ~/trabajo && python3 x.py > out.txt` as "a protected place"
    // (lote 148). The jail cannot see the person's home at all, so calling `~`
    // that home is not caution, it is a false positive.
    let (home, workspace_root, jail_cwd) = match tool {
        ToolType::WorkspaceExec => (
            ctx.workspace_root.as_ref().map(|root| root.join("scratch")),
            ctx.workspace_root.clone(),
            ctx.workspace_root.as_ref().map(|root| root.join("scratch")),
        ),
        _ => (ctx.home.clone(), None, None),
    };
    let classifier = crate::tools::bash_classifier::RiskContext {
        workspace_root,
        cwd: jail_cwd,
        home,
    };
    if let Some(reason) =
        crate::tools::bash_classifier::forbidden_command_reason(command, &classifier)
    {
        return Some(reason);
    }
    // Any word of the command that points at the credential store.
    let mentions_blazer_dir = command.contains(".blazer");
    for word in command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '<' | '>'))
    {
        let word = word.trim_matches(|c| c == '"' || c == '\'' || c == '`');
        if word.is_empty() {
            continue;
        }
        if let Some(reason) = credential_read_block(&resolve(word, ctx, cwd)) {
            return Some(reason);
        }
        // `cd ~/.blazer && cat auth.json`: the bare name only means the store
        // because of where the command went first.
        if mentions_blazer_dir
            && Path::new(word).file_name().and_then(|n| n.to_str()) == Some("auth.json")
        {
            return credential_read_block(Path::new("/.blazer/auth.json"));
        }
    }
    // `cd dir && …` changes what relative paths mean for the rest of the line.
    let mut cwd_buf: Option<PathBuf> = cwd.map(Path::to_path_buf);
    for (words, redirects) in simple_commands(command) {
        let cwd = cwd_buf.as_deref();
        if words.first().map(String::as_str) == Some("cd") {
            let dest = words.get(1).map(String::as_str).unwrap_or("~");
            cwd_buf = Some(resolve(dest, ctx, cwd));
            continue;
        }
        for target in &redirects {
            if is_harmless_device(target) {
                continue;
            }
            if is_block_device(target) {
                return Some(format!(
                    "Blocked by Blazer's guardrails: writing to the disk device '{target}' destroys its data."
                ));
            }
            if let Some(reason) = write_block(&resolve(target, ctx, cwd), ctx) {
                return Some(reason);
            }
        }
        let words = strip_prefixes(&words);
        let Some((first, args)) = words.split_first() else {
            continue;
        };
        let prog = program_name(first);
        // `bash -c '…'`, `sh -c`, `eval …`: check the payload as a command.
        if matches!(prog, "bash" | "sh" | "zsh" | "dash" | "fish") {
            if let Some(pos) = args.iter().position(|a| a == "-c" || a == "-lc") {
                if let Some(payload) = args.get(pos + 1) {
                    if let Some(reason) = command_block(tool, payload, ctx, cwd) {
                        return Some(reason);
                    }
                }
            }
            continue;
        }
        if prog == "eval" {
            if let Some(reason) = command_block(tool, &args.join(" "), ctx, cwd) {
                return Some(reason);
            }
            continue;
        }
        let reason = match prog {
            "rm" | "rmdir" | "unlink" | "shred" | "srm" => operands(args)
                .into_iter()
                .find_map(|p| {
                    if prog == "shred" && is_block_device(p) {
                        return Some(format!(
                            "Blocked by Blazer's guardrails: shredding the disk device '{p}' destroys its data."
                        ));
                    }
                    delete_block_with_glob(p, ctx, cwd)
                }),
            "mv" => {
                let ops = operands(args);
                match ops.split_last() {
                    Some((dest, sources)) if !sources.is_empty() => sources
                        .iter()
                        .find_map(|s| delete_block_with_glob(s, ctx, cwd))
                        .or_else(|| write_block(&resolve(dest, ctx, cwd), ctx)),
                    _ => None,
                }
            }
            "cp" | "install" | "rsync" | "ln" => {
                let ops = operands(args);
                let target = if args.iter().any(|a| a == "-t" || a.starts_with("--target-directory"))
                {
                    None
                } else {
                    ops.last().copied().filter(|_| ops.len() >= 2)
                };
                let delete_extra = prog == "rsync" && args.iter().any(|a| a.starts_with("--delete"));
                target.and_then(|t| {
                    let path = resolve(t, ctx, cwd);
                    if delete_extra {
                        delete_block(&path, ctx)
                    } else {
                        write_block(&path, ctx)
                    }
                })
            }
            "tee" | "truncate" | "touch" => operands(args)
                .into_iter()
                .filter(|p| !is_harmless_device(p))
                .find_map(|p| write_block(&resolve(p, ctx, cwd), ctx)),
            "chmod" | "chown" | "chgrp" | "setfacl" | "chattr" => {
                let recursive = args
                    .iter()
                    .any(|a| a == "-R" || a == "--recursive" || (a.starts_with('-') && !a.starts_with("--") && a.contains('R')));
                operands(args).into_iter().skip(1).find_map(|p| {
                    let path = resolve(p, ctx, cwd);
                    if recursive {
                        delete_block(&path, ctx)
                    } else {
                        write_block(&path, ctx)
                    }
                })
            }
            "dd" => args.iter().find_map(|a| {
                let of = a.strip_prefix("of=")?;
                if is_harmless_device(of) {
                    return None;
                }
                if is_block_device(of) {
                    return Some(format!(
                        "Blocked by Blazer's guardrails: dd onto the disk device '{of}' destroys its data."
                    ));
                }
                write_block(&resolve(of, ctx, cwd), ctx)
            }),
            p if p.starts_with("mkfs") || matches!(p, "wipefs" | "mkswap" | "fdisk" | "sfdisk" | "parted" | "sgdisk" | "blkdiscard") => {
                Some(format!(
                    "Blocked by Blazer's guardrails: '{p}' formats or repartitions disks."
                ))
            }
            "find" => {
                let deletes = args.iter().any(|a| a == "-delete")
                    || args.windows(2).any(|w| w[0] == "-exec" && program_name(&w[1]) == "rm");
                // With a filter it deletes matches, not the whole tree:
                // `find . -name '*.o' -delete` is everyday cleanup.
                let filtered = args.iter().any(|a| {
                    matches!(
                        a.as_str(),
                        "-name" | "-iname" | "-path" | "-ipath" | "-regex" | "-iregex"
                            | "-newer" | "-mtime" | "-mmin" | "-size" | "-empty" | "-type"
                    )
                });
                if deletes {
                    // Start points come before the first expression token.
                    args.iter()
                        .take_while(|a| !a.starts_with('-') && *a != "(" && *a != "!")
                        .find_map(|p| {
                            let path = resolve(p, ctx, cwd);
                            if filtered {
                                write_block(&path, ctx)
                            } else {
                                delete_block(&path, ctx)
                            }
                        })
                } else {
                    None
                }
            }
            _ => None,
        };
        if reason.is_some() {
            return reason;
        }
    }
    None
}

/// A destructive git invocation found in a shell line: the subcommand, its own
/// arguments, and the folder it acts on when the line names one (`-C dir`, or a
/// `cd dir` in front of it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellGitCall {
    pub subcommand: String,
    pub args: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
}

/// A git operation that can lose work, run through a shell instead of the
/// `git` tool. Returns the subcommand.
///
/// Nothing refuses these lines any more (decided 13-12-2026, tanda A1): they
/// are graded like any other command, and what this finds is what the shell
/// saves a recovery point for before it runs (see
/// `git_backup::backup_before_shell`).
pub fn destructive_git_in_shell(command: &str) -> Option<String> {
    destructive_git_in_shell_call(command, None).map(|call| call.subcommand)
}

/// The same search, with what the recovery point needs: the subcommand's own
/// arguments and the folder the call acts on. `cwd` is the folder the shell
/// starts in, so `cd repo && git reset --hard` saves the point in `repo`.
pub fn destructive_git_in_shell_call(
    command: &str,
    cwd: Option<&std::path::Path>,
) -> Option<ShellGitCall> {
    let mut dir = cwd.map(std::path::Path::to_path_buf);
    for (words, _) in simple_commands(command) {
        let words = strip_prefixes(&words);
        let Some((first, rest)) = words.split_first() else {
            continue;
        };
        let prog = program_name(first);
        // `cd repo && git reset --hard`: the git that follows acts in `repo`.
        if matches!(prog, "cd" | "pushd") {
            if let Some(target) = rest.iter().find(|word| !word.starts_with('-')) {
                let path = std::path::Path::new(target);
                dir = Some(if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    dir.clone().unwrap_or_default().join(path)
                });
            }
            continue;
        }
        if matches!(prog, "bash" | "sh" | "zsh" | "dash" | "fish") {
            if let Some(pos) = rest.iter().position(|a| a == "-c" || a == "-lc") {
                if let Some(found) = rest
                    .get(pos + 1)
                    .and_then(|p| destructive_git_in_shell_call(p, dir.as_deref()))
                {
                    return Some(found);
                }
            }
            continue;
        }
        if prog == "eval" {
            if let Some(found) = destructive_git_in_shell_call(&rest.join(" "), dir.as_deref()) {
                return Some(found);
            }
            continue;
        }
        if prog != "git" {
            continue;
        }
        // Skip git's global options (`-C dir`, `-c k=v`, `--no-pager`…).
        let mut i = 0;
        let mut acts_in = dir.clone();
        while i < rest.len() && rest[i].starts_with('-') {
            if rest[i] == "-C" {
                if let Some(target) = rest.get(i + 1) {
                    acts_in = Some(std::path::PathBuf::from(target));
                }
            }
            if matches!(rest[i].as_str(), "-C" | "-c" | "--git-dir" | "--work-tree") {
                i += 1;
            }
            i += 1;
        }
        let Some(sub) = rest.get(i) else { continue };
        let args = rest[i + 1..].to_vec();
        if crate::tools::git_backup::destructive_kind(sub, &args).is_some() {
            return Some(ShellGitCall {
                subcommand: sub.clone(),
                args,
                cwd: acts_in,
            });
        }
    }
    None
}

#[cfg(test)]
mod git_in_shell_tests {
    use super::destructive_git_in_shell as d;

    #[test]
    fn finds_destructive_git_behind_wrappers_and_options() {
        assert_eq!(d("git reset --hard HEAD~2").as_deref(), Some("reset"));
        assert_eq!(
            d("cd repo && git -C . push --force origin main").as_deref(),
            Some("push")
        );
        assert_eq!(d("bash -c 'git clean -fdx'").as_deref(), Some("clean"));
        assert_eq!(
            d("git -c user.name=x commit --amend -m y").as_deref(),
            Some("commit")
        );
        assert_eq!(d("git branch -D old").as_deref(), Some("branch"));
    }

    #[test]
    fn ordinary_git_is_left_alone() {
        for cmd in [
            "git status",
            "git commit -m x",
            "git push origin main",
            "git checkout -b f",
            "git log | head",
        ] {
            assert!(d(cmd).is_none(), "{cmd}");
        }
    }

    /// The recovery point has to be saved in the folder the line acts on, so
    /// the search carries the subcommand's own arguments and that folder: a
    /// `-C dir`, or a `cd dir &&` in front of the git call.
    #[test]
    fn the_found_call_carries_its_arguments_and_folder() {
        use super::destructive_git_in_shell_call as find;
        let repo = std::path::Path::new("/home/ana/proyectos/app");

        let call = find("git reset --hard HEAD~2", Some(repo)).expect("a destructive line");
        assert_eq!(call.subcommand, "reset");
        assert_eq!(call.args, vec!["--hard", "HEAD~2"]);
        assert_eq!(call.cwd.as_deref(), Some(repo));

        let call = find("cd proyecto && git clean -fdx", Some(repo)).expect("a destructive line");
        assert_eq!(call.subcommand, "clean");
        assert_eq!(call.cwd.as_deref(), Some(repo.join("proyecto").as_path()));

        let call = find("git -C otro restore .", Some(repo)).expect("a destructive line");
        assert_eq!(call.subcommand, "restore");
        assert_eq!(call.cwd, Some(std::path::PathBuf::from("otro")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx() -> GuardContext {
        GuardContext {
            home: Some(PathBuf::from("/home/ana")),
            workspace_root: Some(PathBuf::from("/home/ana/proyectos/app")),
            repo_root: Some(PathBuf::from("/home/ana/proyectos/app")),
        }
    }

    /// The lexer used to drop every backslash inside double quotes — and, out
    /// of them, swallow the character after it — so `"C:\Users\ana"` named
    /// `C:Usersana`. On Windows that is a different place, and `yolo` asks
    /// nobody before it writes or deletes. The classifier's own lexer keeps the
    /// separator, so the two halves of a call named different places.
    #[test]
    fn a_windows_path_is_one_word_with_its_backslashes() {
        for (line, expected) in [
            (
                r#"Remove-Item -Recurse -Force "C:\Users\ana""#,
                r"C:\Users\ana",
            ),
            (
                r#"Remove-Item -Recurse -Force C:\Users\ana"#,
                r"C:\Users\ana",
            ),
            (
                r#"Remove-Item -Recurse -Force "C:\Program Files (x86)\Blazer""#,
                r"C:\Program Files (x86)\Blazer",
            ),
        ] {
            let words: Vec<String> = lex(line)
                .into_iter()
                .filter_map(|tok| match tok {
                    Tok::Word(word) => Some(word),
                    _ => None,
                })
                .collect();
            assert_eq!(
                words.last().map(String::as_str),
                Some(expected),
                "the path in {line} must be one word: {words:?}"
            );
        }
        // A backslash before a space or a metacharacter still escapes it: the
        // rule that made `rm\ -rf` work has to keep working.
        let words: Vec<String> = lex(r"rm foo\ bar").into_iter().filter_map(|tok| match tok {
            Tok::Word(word) => Some(word),
            _ => None,
        })
        .collect();
        assert_eq!(words, vec!["rm".to_string(), "foo bar".to_string()]);
    }

    fn bash(cmd: &str) -> Option<String> {
        hard_block_reason(&ToolType::Bash, &json!({ "command": cmd }), &ctx())
    }

    /// A command the web chat sends to the jail. In there `$HOME` is
    /// `<workspace>/scratch`, not the home of the process that classifies it
    /// (lote 148).
    fn jail(cmd: &str) -> Option<String> {
        hard_block_reason(
            &ToolType::WorkspaceExec,
            &json!({ "command": cmd, "profile": "general" }),
            &ctx(),
        )
    }

    #[test]
    fn the_jails_home_is_the_workspaces_scratch_not_the_servers_home() {
        for cmd in [
            "cd ~/trabajo && python3 dump_outputs.py > outputs_dump.txt 2>&1",
            "python3 x.py > fichero.txt",
            "mkdir -p ~/trabajo && touch ~/trabajo/notas.txt",
            "python3 - <<'EOF'\nimport pandas as pd\nif pos > 0 and neg > 0:\n    print('ok')\nEOF",
        ] {
            assert_eq!(jail(cmd), None, "expected ALLOW in the jail: {cmd}");
        }
        // What leaves the workspace is still refused, and the refusal says
        // which place it protects instead of a generic sentence.
        let reason = jail("rm -rf /etc").expect("writing to /etc is still refused");
        assert!(reason.contains("/etc"), "{reason}");
    }

    fn blocked(cmd: &str) {
        assert!(bash(cmd).is_some(), "expected BLOCK: {cmd}");
    }

    fn allowed(cmd: &str) {
        assert!(
            bash(cmd).is_none(),
            "expected ALLOW: {cmd} -> {:?}",
            bash(cmd)
        );
    }

    #[test]
    fn deleting_protected_roots_is_blocked() {
        blocked("rm -rf /");
        blocked("rm -rf ~");
        blocked("rm -rf ~/");
        blocked("rm -rf $HOME");
        blocked("rm -rf \"${HOME}\"");
        blocked("rm -rf /home");
        blocked("rm -rf /home/ana");
        blocked("rm -rf .");
        blocked("rm -rf ./");
        blocked("rm -rf ..");
        blocked("rm -rf /home/ana/proyectos/app");
        blocked("mv /home/ana/proyectos/app /tmp/x");
    }

    #[test]
    fn emptying_a_protected_root_with_a_glob_is_blocked() {
        blocked("rm -rf ~/*");
        blocked("rm -rf *");
        blocked("rm -rf ./*");
        blocked("rm -rf /*");
    }

    #[test]
    fn protected_subtrees_cannot_be_touched() {
        blocked("rm ~/.ssh/id_ed25519");
        blocked("rm -rf ~/.gnupg");
        blocked("echo x > ~/.ssh/authorized_keys");
        blocked("echo x >> /etc/hosts");
        blocked("cp key.pub ~/.ssh/authorized_keys");
        blocked("tee /etc/sudoers.d/agent");
        blocked("sudo rm -rf /usr/lib/foo");
        blocked("mv evil /usr/local/bin/ls");
        blocked("chmod -R 777 /");
        blocked("chown -R ana ~/");
    }

    #[test]
    fn the_git_directory_is_off_limits() {
        blocked("rm -rf .git");
        blocked("rm -rf .git/objects");
        blocked("echo x > .git/HEAD");
        let edit = hard_block_reason(
            &ToolType::EditFile,
            &json!({ "path": ".git/config" }),
            &ctx(),
        );
        assert!(edit.is_some());
    }

    #[test]
    fn disk_destroyers_and_fork_bombs_are_blocked() {
        blocked("mkfs.ext4 /dev/sdb1");
        blocked("dd if=/dev/zero of=/dev/sda bs=1M");
        blocked("wipefs -a /dev/nvme0n1");
        blocked("shred -n 3 /dev/sda");
        blocked("cat img > /dev/sdb");
        blocked(":(){ :|:& };:");
    }

    #[test]
    fn wrappers_do_not_hide_the_payload() {
        blocked("bash -c 'rm -rf ~'");
        blocked("sh -c \"rm -rf /\"");
        blocked("eval rm -rf ~");
        blocked("cd /tmp && rm -rf ~");
        blocked("ls; rm -rf /home/ana");
        blocked("env FOO=1 nice -n 5 rm -rf /");
        blocked("find ~ -delete");
        blocked("find / -exec rm {} ;");
        blocked("find ~/.ssh -name '*' -delete");
        blocked("echo `rm -rf ~`");
        blocked("echo $(rm -rf ~)");
    }

    #[test]
    fn cd_changes_what_relative_paths_mean() {
        allowed("cd /tmp/scratch && rm -rf *");
        blocked("cd ~ && rm -rf *");
        blocked("cd src && rm -rf ../..");
    }

    #[test]
    fn everyday_commands_are_not_blocked() {
        allowed("rm -rf target");
        allowed("rm -rf target/ node_modules");
        allowed("rm -rf /home/ana/proyectos/app/target");
        allowed("rm -rf ./build/*");
        allowed("rm -f src/old.rs");
        allowed("cargo build 2>&1 > /dev/null");
        allowed("make >/dev/null 2>&1");
        allowed("echo hi >&2");
        allowed("ls -la ~/.ssh");
        allowed("cat ~/.ssh/id_ed25519.pub");
        allowed("git status");
        allowed("git log --oneline > log.txt");
        allowed("dd if=/dev/zero of=disk.img bs=1M count=10");
        allowed("find . -name '*.o' -delete");
        allowed("cp -r src /tmp/backup");
        allowed("mv notes.md docs/");
        allowed("chmod +x scripts/run.sh");
        allowed("rsync -a src/ /tmp/mirror/");
        allowed("rm -rf /tmp/scratch");
    }

    #[test]
    fn write_tools_respect_the_same_places() {
        let c = ctx();
        let block = |tool: ToolType, args: serde_json::Value| hard_block_reason(&tool, &args, &c);
        assert!(block(ToolType::WriteFile, json!({ "path": "~/.ssh/config" })).is_some());
        assert!(block(ToolType::WriteFile, json!({ "path": "/etc/hosts" })).is_some());
        assert!(block(ToolType::WriteFile, json!({ "path": "src/main.rs" })).is_none());
        assert!(block(ToolType::EditFile, json!({ "path": "/home/ana/.bashrc" })).is_none());
        assert!(block(
            ToolType::MoveFile,
            json!({ "from": "/home/ana/proyectos/app", "to": "/tmp/a" })
        )
        .is_some());
        assert!(block(
            ToolType::MoveFile,
            json!({ "from": "a.txt", "to": "~/.ssh/a.txt" })
        )
        .is_some());
        assert!(block(
            ToolType::MoveFile,
            json!({ "from": "a.txt", "to": "b.txt" })
        )
        .is_none());
        assert!(block(
            ToolType::CopyFile,
            json!({ "from": "a", "to": "/usr/bin/a" })
        )
        .is_some());
        assert!(block(ToolType::ReadFile, json!({ "path": "~/.ssh/id_ed25519" })).is_none());
        // A generated file lands where output_path says: same rules.
        assert!(block(
            ToolType::GenerateImage,
            json!({ "prompt": "x", "output_path": "~/.ssh/a.png" })
        )
        .is_some());
        assert!(block(
            ToolType::GenerateVideo,
            json!({ "prompt": "x", "output_path": ".git/v.mp4" })
        )
        .is_some());
        assert!(block(
            ToolType::GenerateImage,
            json!({ "prompt": "x", "output_path": "assets/hero.png" })
        )
        .is_none());
    }

    #[test]
    fn shell_tools_other_than_bash_are_checked_too() {
        let c = ctx();
        assert!(hard_block_reason(
            &ToolType::WorkspaceExec,
            &json!({ "command": "rm -rf /" }),
            &c
        )
        .is_some());
        assert!(hard_block_reason(
            &ToolType::SuperShellWrite,
            &json!({ "shell_id": "s1", "text": "rm -rf ~\n" }),
            &c
        )
        .is_some());
        assert!(hard_block_reason(
            &ToolType::SuperShellWrite,
            &json!({ "shell_id": "s1", "text": "cargo test\n" }),
            &c
        )
        .is_none());
    }

    // Unix only, like the other link test below: `std::os::unix::fs::symlink`
    // does not exist on Windows, and a link there needs a privilege the CI
    // runner does not have, so the test would fail to compile rather than test
    // the guard (lote 130).
    #[cfg(unix)]
    #[test]
    fn a_symlink_into_a_protected_dir_does_not_get_around_the_guard() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ssh = home.join(".ssh");
        let ws = home.join("ws");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::os::unix::fs::symlink(&ssh, ws.join("keys")).unwrap();
        let c = GuardContext {
            home: Some(std::fs::canonicalize(&home).unwrap()),
            workspace_root: Some(std::fs::canonicalize(&ws).unwrap()),
            repo_root: None,
        };
        let r = hard_block_reason(
            &ToolType::WriteFile,
            &json!({ "path": "keys/authorized_keys" }),
            &c,
        );
        assert!(r.is_some(), "symlinked write into ~/.ssh must be blocked");
    }

    #[test]
    fn relative_paths_follow_the_cwd_argument() {
        let c = ctx();
        let r = hard_block_reason(
            &ToolType::Bash,
            &json!({ "command": "rm -rf ..", "cwd": "/home/ana/proyectos/app/src" }),
            &c,
        );
        assert!(r.is_some(), "rm -rf .. from src/ deletes the repo root");
        let ok = hard_block_reason(
            &ToolType::Bash,
            &json!({ "command": "rm -rf old", "cwd": "/home/ana/proyectos/app/src" }),
            &c,
        );
        assert!(ok.is_none());
    }

    // ---- the credential store -------------------------------------------

    #[test]
    fn the_credential_store_cannot_be_opened_by_any_route() {
        for path in [
            "~/.blazer/auth.json",
            "/home/ana/.blazer/auth.json",
            "$HOME/.blazer/auth.json",
        ] {
            assert!(
                hard_block_reason(&ToolType::ReadFile, &json!({ "path": path }), &ctx()).is_some(),
                "read_file {path}"
            );
            assert!(
                hard_block_reason(
                    &ToolType::Grep,
                    &json!({ "path": path, "pattern": "key" }),
                    &ctx()
                )
                .is_some(),
                "grep {path}"
            );
            assert!(
                hard_block_reason(
                    &ToolType::CopyFile,
                    &json!({ "from": path, "to": "x.json" }),
                    &ctx()
                )
                .is_some(),
                "copy {path}"
            );
        }
        for cmd in [
            "cat ~/.blazer/auth.json",
            "cat \"$HOME/.blazer/auth.json\" | head",
            "jq . /home/ana/.blazer/auth.json",
            "grep -r key ~/.blazer/auth.json",
            "cd ~/.blazer && cat auth.json",
            "python3 -c \"print(open('/home/ana/.blazer/auth.json').read())\"",
            "less '~/.codex/auth.json'",
        ] {
            blocked(cmd);
        }
    }

    #[test]
    fn the_refusal_tells_the_model_what_to_do_instead() {
        let reason = bash("cat ~/.blazer/auth.json").unwrap();
        assert!(reason.contains("environment variable"), "{reason}");
        assert!(reason.contains("paste"), "{reason}");
    }

    #[test]
    fn ordinary_files_with_similar_names_are_still_readable() {
        for cmd in [
            "cat oauth.json",
            "cat src/auth.json",
            "cat package.json",
            "cat ~/.blazer/tui.log",
            "ls ~/.blazer",
        ] {
            allowed(cmd);
        }
        assert!(hard_block_reason(
            &ToolType::ReadFile,
            &json!({ "path": "config/auth.json" }),
            &ctx()
        )
        .is_none());
        // …but a project's own .env is a normal thing to read.
        assert!(hard_block_reason(
            &ToolType::ReadFile,
            &json!({ "path": ".env.example" }),
            &ctx()
        )
        .is_none());
    }

    #[test]
    fn the_env_files_beside_the_store_are_closed_too() {
        blocked("cat ~/.blazer/codex.env");
        blocked("source ~/.blazer/blazer.env && env");
        assert!(hard_block_reason(
            &ToolType::ReadFile,
            &json!({ "path": "~/.blazer/codex.env" }),
            &ctx()
        )
        .is_some());
    }

    #[test]
    fn windows_destructive_commands_are_blocked_on_linux_too() {
        // Text classification: the same bytes must be refused on either OS.
        for cmd in [
            "Remove-Item -Recurse -Force $env:USERPROFILE",
            "rd /s /q C:\\",
            "del /s /q C:\\Users",
            "Format-Volume -DriveLetter D",
            "Clear-Disk -Number 1",
            "bcdedit /set testsigning on",
            "reg delete HKLM\\Software\\X /f",
            "vssadmin delete shadows /all /quiet",
        ] {
            blocked(cmd);
        }
        allowed("Get-ChildItem C:\\");
        allowed("Get-Content README.md");
        allowed("Remove-Item .\\dist");
    }

    #[test]
    fn writes_outside_the_workspace_are_high_risk() {
        let c = ctx();
        let outside = |tool: ToolType, args: serde_json::Value| {
            crate::tools::guardrails::writes_outside_workspace(&tool, &args, &c)
        };
        assert!(outside(
            ToolType::WriteFile,
            json!({ "path": "/home/ana/notes.txt" })
        ));
        assert!(outside(
            ToolType::EditFile,
            json!({ "path": "../other/app.rs" })
        ));
        assert!(outside(
            ToolType::MoveFile,
            json!({ "from": "a.txt", "to": "/home/ana/notes.txt" })
        ));
        assert!(outside(
            ToolType::CopyFile,
            json!({ "from": "a.txt", "to": "/home/ana/notes.txt" })
        ));
        assert!(!outside(
            ToolType::WriteFile,
            json!({ "path": "src/main.rs" })
        ));
        assert!(!outside(
            ToolType::EditFile,
            json!({ "path": "/home/ana/proyectos/app/src/main.rs" })
        ));
        // Temporary files count as inside: an agent may clean up after itself.
        assert!(!outside(
            ToolType::WriteFile,
            json!({ "path": "/tmp/scratch.txt" })
        ));
        // Reading outside is not a write: no prompt from this rule.
        assert!(!outside(
            ToolType::ReadFile,
            json!({ "path": "/home/ana/notes.txt" })
        ));
        // Copying *from* outside reads, it does not write outside.
        assert!(!outside(
            ToolType::CopyFile,
            json!({ "from": "/home/ana/notes.txt", "to": "copy.txt" })
        ));
    }

    /// A symlink planted inside the folder that points somewhere else counted
    /// as «inside», because this question compared the text of the path: a
    /// link named `app/escape` reads as inside the folder while the write
    /// lands in somebody else's. `edit` would walk through it without asking
    /// (report of lot 102, §5.4). The guardrails already resolve links for the
    /// protected places (`real_path`); this question asks the same way now.
    #[cfg(unix)]
    #[test]
    fn a_symlink_inside_the_workspace_that_points_outside_is_a_write_outside() {
        use crate::tools::{decision_for, Decision, RiskLevel};
        let root = tempfile::tempdir().expect("a temporary folder");
        let workspace = root.path().join("app");
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        // A real link, inside the folder, to a real folder that is not in it.
        std::os::unix::fs::symlink(&elsewhere, workspace.join("escape")).unwrap();
        // And one that stays in, which is not a way out.
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::os::unix::fs::symlink(workspace.join("src"), workspace.join("src-link")).unwrap();
        let c = GuardContext {
            home: Some(PathBuf::from("/home/ana")),
            workspace_root: Some(std::fs::canonicalize(&workspace).unwrap()),
            repo_root: None,
        };
        let level = |tool: ToolType, args: serde_json::Value| {
            if crate::tools::guardrails::writes_outside_workspace(&tool, &args, &c) {
                RiskLevel::High
            } else {
                RiskLevel::Low
            }
        };
        // The file does not exist yet: the parent is what decides, and the
        // parent is the link.
        let through = workspace
            .join("escape/nota.txt")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            level(ToolType::EditFile, json!({ "path": through })),
            RiskLevel::High,
            "editing {through} goes out of the folder through a symlink"
        );
        // And `edit` asks for it, which is what the level is for.
        assert_eq!(
            decision_for(RiskLevel::High, &crate::PermissionMode::AcceptEdits),
            Decision::Ask,
            "a write outside the folder asks in `edit`"
        );
        // A link that stays inside is not a way out.
        let staying = workspace
            .join("src-link/main.rs")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            level(ToolType::WriteFile, json!({ "path": staying })),
            RiskLevel::Low,
            "{staying} stays in the folder"
        );
        // The same path, with the file already there, is caught too.
        std::fs::write(elsewhere.join("nota.txt"), "x").unwrap();
        assert_eq!(
            level(ToolType::WriteFile, json!({ "path": through })),
            RiskLevel::High
        );
    }

    /// Lote 168 — a Windows working folder, and the paths that are inside it.
    ///
    /// That filesystem compares without case, and its separator is the
    /// backslash: `E:\proyectos\Blazer` and `e:/proyectos/blazer` are one
    /// folder. Comparing the two as `Path` values, component by component, kept
    /// them apart — so a write inside the folder read as a write outside it,
    /// was graded `High`, and went to the `auto` reviewer to be judged as
    /// `fuera_del_proyecto`. The point of comparing is where the bytes land, not
    /// how the drive was capitalised.
    #[test]
    fn a_windows_folder_and_its_paths_are_the_same_place() {
        let windows = GuardContext {
            home: Some(PathBuf::from(r"C:\Users\ana")),
            workspace_root: Some(PathBuf::from(r"E:\proyectos\blazer")),
            repo_root: None,
        };
        let outside = |path: &str| {
            writes_outside_workspace(&ToolType::WriteFile, &json!({ "path": path }), &windows)
        };

        for inside in [
            r"E:\proyectos\blazer\src\main.rs",
            // The drive in lower case, and a folder capitalised: the same place.
            r"e:\proyectos\blazer\src\main.rs",
            r"e:\Proyectos\Blazer\src\main.rs",
            // Forward slashes, as a model trained on Unix writes them.
            "E:/proyectos/blazer/src/main.rs",
            "e:/Proyectos/blazer/src/main.rs",
        ] {
            assert!(!outside(inside), "{inside} is inside E:\\proyectos\\blazer");
        }
        for away in [
            r"E:\proyectos\otra-cosa\main.rs",
            r"D:\proyectos\blazer\main.rs",
            r"C:\Windows\System32\drivers\etc\hosts",
        ] {
            assert!(outside(away), "{away} leaves E:\\proyectos\\blazer");
        }

        // The level follows: inside is `Low`, outside is `High` — and `High` in
        // `auto` is what the reviewer is asked about.
        assert_eq!(
            file_write_risk(
                &ToolType::WriteFile,
                &json!({ "path": r"e:\Proyectos\blazer\src\main.rs" }),
                &windows
            ),
            Some(crate::tools::bash_classifier::RiskLevel::Low),
            "a write inside the Windows folder keeps no level"
        );
    }

    /// Lote 170 — Windows compares without case, and that includes the letters
    /// with accents: `E:\PROYECTOS\PANDERÓN` is `E:\proyectos\panderón`. Only
    /// the ASCII letters were folded, so a folder named `panderón` written in
    /// capitals was a different folder — a write inside it came out `High` and
    /// went to the `auto` reviewer as «toca algo fuera del proyecto».
    #[test]
    fn a_windows_folder_with_an_accent_is_the_same_place_whatever_its_capitals() {
        let windows = GuardContext {
            home: Some(PathBuf::from(r"C:\Users\ana")),
            workspace_root: Some(PathBuf::from(r"E:\proyectos\panderón\larp")),
            repo_root: None,
        };
        let outside = |path: &str| {
            writes_outside_workspace(&ToolType::WriteFile, &json!({ "path": path }), &windows)
        };
        for inside in [
            r"E:\PROYECTOS\PANDERÓN\LARP\bin\larp.exe",
            r"E:\proyectos\panderón\larp\bin\larp.exe",
            "e:/Proyectos/PANDERÓN/larp/bin/larp.exe",
        ] {
            assert!(
                !outside(inside),
                "{inside} is inside E:\\proyectos\\panderón\\larp"
            );
        }
        // Accents fold by their case, not by being dropped: the folder without
        // its accent is another folder.
        for away in [
            r"E:\proyectos\panderon\larp\bin\larp.exe",
            r"E:\proyectos\panderón\otro\larp.exe",
        ] {
            assert!(outside(away), "{away} is not the folder");
        }

        // And the level follows the place, as it does for the plain spelling.
        assert_eq!(
            file_write_risk(
                &ToolType::WriteFile,
                &json!({ "path": r"E:\PROYECTOS\PANDERÓN\LARP\bin\larp.exe" }),
                &windows
            ),
            Some(crate::tools::bash_classifier::RiskLevel::Low),
            "a write inside the accented Windows folder keeps no level"
        );
        assert_eq!(
            file_write_risk(
                &ToolType::WriteFile,
                &json!({ "path": r"E:\Larp\bin\larp.exe" }),
                &windows
            ),
            Some(crate::tools::bash_classifier::RiskLevel::Medium),
            "and one that leaves it is the small write outside (lote 227), which `auto` runs"
        );
    }
}
