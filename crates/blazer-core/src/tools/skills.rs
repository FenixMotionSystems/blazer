use crate::tools::memory::resolve_scope_dir;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SkillStats {
    pub uses: u64,
    pub successes: u64,
    pub fails: u64,
    pub last_used: Option<String>,
}

/// Base dir of the GLOBAL skills tree: `<blazer_dir()>` (`~/.blazer`, honoring
/// `BLAZER_HOME`), so global skills live at `~/.blazer/skills`.
///
/// Global skills are deliberately decoupled from the "global" MEMORY scope of
/// the host manifest: memory scope dirs move between hosts (TUI vs server), but
/// the user's skill library is canonical per machine — and this is where the
/// server installs the baked `agent-builder` seed, so resolving global skills
/// here makes that seed visible to the agent. Workspace skills keep living
/// under `<workspace memory scope>/skills` (per-workspace, manifest-provided).
fn global_skills_base() -> PathBuf {
    crate::session::blazer_dir()
}

/// Skills shipped inside the deployment itself (`/opt/blazer` in the server
/// image, overridable with `BLAZER_BUNDLED_SKILLS_DIR`).
///
/// READ-ONLY, and the LOWEST precedence of every source: workspace, then
/// `~/.blazer`, then the Claude tree, then this. Anything the user installed
/// wins, exactly as the Claude import already behaves — bundling a skill must
/// never silently replace one somebody chose.
///
/// It exists because `~/.blazer/skills` is a mounted volume on the server, not
/// part of the image: a skill baked into the image would simply not be found.
/// Copying it into the volume at startup was the alternative, and it would
/// overwrite the user's own edits on every deploy.
fn bundled_skills_base() -> Option<PathBuf> {
    let base = std::env::var_os("BLAZER_BUNDLED_SKILLS_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/opt/blazer"));
    base.join("skills").is_dir().then_some(base)
}

/// Base dir of Claude Code's user config (`~/.claude`, or `$CLAUDE_CONFIG_DIR`
/// when set — Claude Code itself honors that override). `None` when there is
/// no home or the dir does not exist. Everything under this dir is treated as
/// READ-ONLY: blazer imports Claude skills/memory but never writes here.
fn claude_skills_base() -> Option<PathBuf> {
    let base = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".claude"))
        })?;
    base.is_dir().then_some(base)
}

/// Folders that hold skills in the common `<base>/skills/<name>/SKILL.md`
/// layout other agents use, highest precedence first: the project's
/// `.agents` and `.claude`, then the user's `~/.agents` and `~/.claude`.
/// Read-only: what Blazer writes still goes to `.blazer` (2026-10-31).
/// The `.claude` ones follow the Claude Code switch.
fn external_skill_bases(manifest: Option<&str>, claude_code_skills: bool) -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Some(root) = crate::tools::memory::project_root_from_manifest(manifest) {
        bases.push(root.join(".agents"));
        if claude_code_skills {
            bases.push(root.join(".claude"));
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        bases.push(PathBuf::from(home).join(".agents"));
    }
    if claude_code_skills {
        bases.extend(claude_skills_base());
    }
    let mut seen = std::collections::HashSet::new();
    bases
        .into_iter()
        .filter(|base| base.join("skills").is_dir())
        .filter(|base| seen.insert(base.canonicalize().unwrap_or_else(|_| base.clone())))
        .collect()
}

/// Find an existing Claude skill dir by name (`<base>/skills/<name>/` —
/// Claude has no category level). Same traversal guard as `find_skill_dir`:
/// `name` can come straight from LLM tool-call args.
fn find_claude_skill_dir(claude_base: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return None;
    }
    let candidate = claude_base.join("skills").join(name);
    candidate.join("SKILL.md").is_file().then_some(candidate)
}

/// Resolve the base dir whose `skills/` subtree backs `scope`: "global" is
/// machine-canonical (see `global_skills_base`); every other scope still comes
/// from the host capabilities manifest memory dirs.
fn resolve_skills_base(scope: &str, manifest: Option<&str>) -> Result<PathBuf> {
    if scope == "global" {
        return Ok(global_skills_base());
    }
    resolve_scope_dir(scope, manifest)
}

/// Find an existing skill dir by name across categories (names are unique per scope).
///
/// `name` reaches here straight from LLM tool-call args in some callers
/// (`skill_refine`, `bump_skill_stats`) that — unlike `skill_write` — never
/// slugify it first. Reject any traversal-shaped name up front instead of
/// letting `cat.path().join(name)` walk out of `scope_dir` into a sibling
/// scope (workspace/global/platform) that this call has no business touching.
fn find_skill_dir(scope_dir: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return None;
    }
    let skills_root = scope_dir.join("skills");
    let cats = std::fs::read_dir(&skills_root).ok()?;
    for cat in cats.flatten() {
        let cand = cat.path().join(name);
        if cand.join("SKILL.md").is_file() {
            return Some(cand);
        }
    }
    None
}

/// Write (create or overwrite) a skill and regenerate the index.
/// `base` is the scope dir; skills live under `<base>/skills/<category>/<name>/`.
pub fn write_skill_at(
    base: &Path,
    category: &str,
    name: &str,
    description: &str,
    body: &str,
) -> Result<PathBuf> {
    let dir = base.join("skills").join(category).join(name);
    std::fs::create_dir_all(&dir).with_context(|| format!("mkdir {}", dir.display()))?;
    let frontmatter = format!(
        "---\nname: {name}\ndescription: {desc}\ncategory: {category}\ncreated_at: {now}\n---\n\n",
        desc = description.replace('\n', " ").trim(),
        now = chrono::Utc::now().to_rfc3339(),
    );
    std::fs::write(dir.join("SKILL.md"), format!("{frontmatter}{body}\n"))?;
    regenerate_index(base)?;
    Ok(dir)
}

/// Append a learned note to a skill body and regenerate the index.
pub fn refine_skill_at(base: &Path, name: &str, note: &str) -> Result<()> {
    let dir =
        find_skill_dir(base, name).ok_or_else(|| anyhow::anyhow!("skill '{name}' not found"))?;
    let path = dir.join("SKILL.md");
    let mut body = std::fs::read_to_string(&path)?;
    body.push_str(&format!(
        "\n\n## Learned ({})\n{}\n",
        chrono::Utc::now().to_rfc3339(),
        note.trim()
    ));
    std::fs::write(&path, body)?;
    regenerate_index(base)?;
    Ok(())
}

pub fn bump_stats_at(base: &Path, name: &str, success: bool) -> Result<()> {
    let dir =
        find_skill_dir(base, name).ok_or_else(|| anyhow::anyhow!("skill '{name}' not found"))?;
    let p = dir.join("stats.json");
    let mut stats: SkillStats = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    stats.uses += 1;
    if success {
        stats.successes += 1
    } else {
        stats.fails += 1
    }
    stats.last_used = Some(chrono::Utc::now().to_rfc3339());
    std::fs::write(&p, serde_json::to_string_pretty(&stats)?)?;
    Ok(())
}

/// Parse a SKILL.md's frontmatter name + description (cheap, no full YAML dep:
/// the frontmatter we write is line-based `key: value`).
fn parse_frontmatter(md: &str) -> (Option<String>, Option<String>) {
    let mut name = None;
    let mut desc = None;
    let normalized = md.replace("\r\n", "\n");
    if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            for line in rest[..end].lines() {
                if let Some(v) = line.strip_prefix("name:") {
                    name = Some(v.trim().to_string());
                }
                if let Some(v) = line.strip_prefix("description:") {
                    desc = Some(v.trim().to_string());
                }
            }
        }
    }
    (name, desc)
}

/// Regenerate `<base>/SKILLS.md` from the skill files (source of truth = files).
pub fn regenerate_index(base: &Path) -> Result<()> {
    let skills_root = base.join("skills");
    let mut lines: Vec<String> = Vec::new();
    if let Ok(cats) = std::fs::read_dir(&skills_root) {
        for cat in cats.flatten() {
            if !cat.path().is_dir() {
                continue;
            }
            if let Ok(names) = std::fs::read_dir(cat.path()) {
                for n in names.flatten() {
                    let md = n.path().join("SKILL.md");
                    if let Ok(content) = std::fs::read_to_string(&md) {
                        let (name, desc) = parse_frontmatter(&content);
                        if let (Some(name), Some(desc)) = (name, desc) {
                            lines.push(format!("- {name} — {desc}"));
                        }
                    }
                }
            }
        }
    }
    lines.sort();
    let body = format!("# SKILLS.md — available skills\n\n{}\n", lines.join("\n"));
    std::fs::write(base.join("SKILLS.md"), body)?;
    Ok(())
}

/// Resolve the base dir holding `name` (workspace shadows global), then bump stats.
/// Returns `Ok(())` if the skill is unknown (it may have been pruned) — no-op.
pub fn bump_skill_stats(manifest: Option<&str>, name: &str, success: bool) -> Result<()> {
    for scope in ["workspace", "global"] {
        if let Ok(base) = resolve_skills_base(scope, manifest) {
            if find_skill_dir(&base, name).is_some() {
                return bump_stats_at(&base, name, success);
            }
        }
    }
    Ok(()) // unknown skill: no-op
}

/// Default skill scope is "global" (cross-workspace library); callers may pass
/// "workspace" for project-specific skills.
fn scope_of(args: &Value) -> String {
    args.get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("global")
        .to_string()
}

pub async fn skill_index(args: &Value, manifest: Option<&str>) -> Result<String> {
    let base = resolve_skills_base(&scope_of(args), manifest)?;
    regenerate_index(&base)?;
    Ok(std::fs::read_to_string(base.join("SKILLS.md"))
        .unwrap_or_else(|_| "# SKILLS.md — available skills\n\n(none)\n".into()))
}

pub async fn skill_read(args: &Value, manifest: Option<&str>) -> Result<String> {
    skill_read_with_options(args, manifest, &SkillDiscoveryOptions::default()).await
}

/// `skill_read` with explicit discovery switches. Resolution order:
/// workspace → global → (when `opts.claude_code_skills`) the read-only Claude
/// tree → (when `opts.builtin_customize`) the in-code built-in skills. A disk
/// skill always beats the built-in of the same name — the built-in is a
/// default, not a lock-in. Built-ins answer with
/// `{skill, body, files: [], location: "<built-in>"}`; nothing is ever
/// written to the Claude tree (no SKILLS.md index, no stats.json).
pub async fn skill_read_with_options(
    args: &Value,
    manifest: Option<&str>,
    opts: &SkillDiscoveryOptions,
) -> Result<String> {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("skill_read requires 'name'"))?;

    // Resolve scope: if explicit scope is provided, use it.
    // If not, search workspace first, then global (workspace shadows global).
    let base = if let Some(s) = args.get("scope").and_then(|v| v.as_str()) {
        resolve_skills_base(s, manifest)?
    } else {
        match resolve_skills_base("workspace", manifest) {
            Ok(w_dir) if find_skill_dir(&w_dir, name).is_some() => w_dir,
            _ => global_skills_base(),
        }
    };

    let dir = find_skill_dir(&base, name)
        .or_else(|| {
            external_skill_bases(manifest, opts.claude_code_skills)
                .iter()
                .find_map(|base| find_claude_skill_dir(base, name))
        })
        // Last on disk, so every installed copy shadows the shipped one.
        .or_else(|| bundled_skills_base().and_then(|base| find_skill_dir(&base, name)));

    // Built-in fallback: only when no disk skill (workspace/global/claude)
    // claimed the name — a user skill with the same name always wins.
    let Some(dir) = dir else {
        // Always available, unlike `customize-blazer`: the swarm tools are
        // gated on having read it, so a host that could not serve it would
        // gate a coordinator out of a contract it has no way to reach.
        if name == SWARM_COORDINATOR_SKILL_NAME {
            return Ok(serde_json::json!({
                "skill": name,
                "version": SWARM_COORDINATOR_SKILL_VERSION,
                "body": swarm_coordinator_skill_body(),
                "files": Vec::<String>::new(),
                "files_truncated": 0,
                "location": BUILTIN_SKILL_LOCATION,
            })
            .to_string());
        }
        if opts.builtin_customize && name == CUSTOMIZE_BLAZER_SKILL_NAME {
            return Ok(serde_json::json!({
                "skill": name,
                "body": customize_blazer_skill_body(),
                "files": Vec::<String>::new(),
                "files_truncated": 0,
                "location": BUILTIN_SKILL_LOCATION,
            })
            .to_string());
        }
        anyhow::bail!("skill '{name}' not found");
    };
    let body = std::fs::read_to_string(dir.join("SKILL.md"))?;
    let (files, files_truncated) = skill_files_in(&dir);
    // NOTE: this body is agent/teacher-authored → the caller injects it as
    // untrusted `user` content, never system.
    //
    // `location` travels for disk skills too, not just built-ins: the paths in
    // `files` are relative, and a relative path with nothing to resolve it
    // against is a path the model has to guess.
    Ok(serde_json::json!({
        "skill": name,
        "body": body,
        "files": files,
        "files_truncated": files_truncated,
        "location": dir.join("SKILL.md").to_string_lossy(),
    })
    .to_string())
}

/// How many of a skill's files to name. A skill that ships a hundred worked
/// examples is answering a different question than "what can I read next", and
/// naming every one of them costs more context than it returns.
const SKILL_FILE_LIST_MAX: usize = 120;

/// Every file a skill ships, as paths relative to the skill dir, plus how many
/// were left out.
///
/// Recursive, because a skill is a tree. The one-level listing this replaced
/// showed the model the word `references` and stopped there, so a `SKILL.md`
/// telling it to consult `references/type-flowchart.md` was naming something it
/// had no way to reach — the instruction and the means to follow it lived one
/// directory apart.
///
/// The count of what was dropped travels with the list because a model that
/// cannot see a file concludes the file is not there.
/// The budget is spent round-robin across directories, not on the first
/// `SKILL_FILE_LIST_MAX` paths in sorted order.
///
/// Sorted order is alphabetical order, and alphabetical order is not
/// importance order. Measured against the real `diagram-design` skill — 155
/// files in `assets/`, 53 in `references/`, 3 in `scripts/` — a flat cut kept
/// 120 worked examples and **none** of the reference files the skill routes
/// to. That is this function's own bug, one level down: the model would see a
/// long list, conclude it had seen the tree, and never learn `references/`
/// had anything in it.
///
/// One file per directory per pass means every directory is represented before
/// any directory is exhausted.
fn skill_files_in(dir: &Path) -> (Vec<String>, usize) {
    let mut found = Vec::new();
    collect_skill_files(dir, dir, &mut found);
    let total = found.len();

    let mut by_dir: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for path in found {
        let parent = path.rsplit_once('/').map(|(dir, _)| dir.to_string());
        by_dir
            .entry(parent.unwrap_or_default())
            .or_default()
            .push(path);
    }
    for paths in by_dir.values_mut() {
        paths.sort();
    }

    let mut queues: Vec<std::vec::IntoIter<String>> = by_dir
        .into_values()
        .map(|paths| paths.into_iter())
        .collect();
    let mut picked = Vec::new();
    while picked.len() < SKILL_FILE_LIST_MAX {
        let before = picked.len();
        for queue in queues.iter_mut() {
            if picked.len() >= SKILL_FILE_LIST_MAX {
                break;
            }
            if let Some(path) = queue.next() {
                picked.push(path);
            }
        }
        // A full pass that added nothing means every directory is drained.
        if picked.len() == before {
            break;
        }
    }
    picked.sort();
    let dropped = total.saturating_sub(picked.len());
    (picked, dropped)
}

fn collect_skill_files(root: &Path, dir: &Path, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Dotfiles are a skill's plumbing (`.git`, `.DS_Store`); `stats.json`
        // is ours, not the skill's.
        if name.starts_with('.') || name == "stats.json" {
            continue;
        }
        if path.is_dir() {
            collect_skill_files(root, &path, found);
        } else if let Ok(relative) = path.strip_prefix(root) {
            // Only the ROOT SKILL.md is the body already being returned; a
            // nested one is a sub-skill's, and worth naming.
            if relative != Path::new("SKILL.md") {
                found.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

/// Description must stay a one-liner — don't let it balloon into an essay.
const SKILL_DESC_MAX: usize = 200;
/// Longest description the prompt listing shows: the Agent Skills limit.
/// Raised from 200 on 2026-10-31 at Javiju's request: opencode lists them in
/// full on purpose ("the agents seem to ingest the information about skills a
/// bit better" verbose). Costs ~2.5k tokens per session with 43 long Claude
/// skills, nearly all of it cached.
const SKILL_LISTING_DESC_MAX: usize = 1024;
/// A skill is a concise recipe, not a document. Cap the body to keep the store
/// lean and reject weak-model output that dumps a whole transcript as a "skill".
const SKILL_BODY_MAX: usize = 8000;

/// Lowercase kebab-case slug: alphanumerics kept, everything else collapses to a
/// single `-`. Also keeps `name`/`category` safe as path segments (no traversal).
pub(crate) fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Cut an IMPORTED skill's description down to the index budget.
///
/// `SKILL_DESC_MAX` is enforced by `validate_skill_fields`, which only runs when
/// `skill_write` is the one creating the skill. A skill imported from
/// `~/.claude/skills` never passes through that path, so its description reached
/// the index verbatim — and the index is in the system prompt of EVERY session,
/// whether the skill is ever used or not. Measured on the installed tree: 43 of
/// 67 exceed 200 chars (median 231, max 619); `diagram-design` spends 761
/// enumerating all 39 diagram types.
///
/// Cuts on a CHARACTER boundary. The naive `&s[..SKILL_DESC_MAX]` slices by
/// BYTE, and these descriptions carry accented text: a byte index landing inside
/// a multi-byte character panics and takes the process down — the same bug
/// already fixed in blazer-server's research summary.
///
/// Backs up to the last word boundary when one is near the cut; a hard cut
/// mid-word reads as corruption rather than as an elision.
fn truncate_skill_description(description: &str) -> String {
    let description = description.trim();
    if description.chars().count() <= SKILL_LISTING_DESC_MAX {
        return description.to_string();
    }
    // One char of the budget pays for the ellipsis, so the result still fits.
    let Some((cut, _)) = description.char_indices().nth(SKILL_LISTING_DESC_MAX - 1) else {
        return description.to_string();
    };
    let head = &description[..cut];
    // Only back up to a space in the last quarter. A description with no space
    // near the cut (a URL, a CJK run) takes the hard cut instead of throwing
    // away most of its budget hunting for one.
    let head = match head.rfind(char::is_whitespace) {
        Some(space) if space * 4 >= head.len() * 3 => &head[..space],
        _ => head,
    };
    format!(
        "{}…",
        head.trim_end_matches(|c: char| c.is_whitespace() || c == ',' || c == ';')
    )
}

/// Validate + normalize skill fields before persisting. Rejects template
/// placeholders, empty fields and over-long content so a weak model can't flood
/// the store with junk or turn a "one line" description into 200 lines. Returns
/// the normalized `(name_slug, description)`.
pub(crate) fn validate_skill_fields(
    name: &str,
    description: &str,
    body: &str,
) -> Result<(String, String)> {
    let slug = slugify(name);
    if slug.is_empty() || slug == "kebab-case-name" {
        anyhow::bail!("invalid skill name '{name}' (empty or the template placeholder)");
    }
    // Collapse the description to a single trimmed line.
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if description.is_empty() || description.eq_ignore_ascii_case("one line: when to use it") {
        anyhow::bail!("invalid skill description (empty or the template placeholder)");
    }
    if description.chars().count() > SKILL_DESC_MAX {
        anyhow::bail!(
            "skill description too long ({} chars, max {SKILL_DESC_MAX}); keep it to one line",
            description.chars().count()
        );
    }
    let body_trimmed = body.trim();
    if body_trimmed.is_empty()
        || body_trimmed.starts_with("## When to use ...")
        || body_trimmed.starts_with("## When to use\n...")
    {
        anyhow::bail!("invalid skill body (empty or the template placeholder)");
    }
    if body.chars().count() > SKILL_BODY_MAX {
        anyhow::bail!(
            "skill body too long ({} chars, max {SKILL_BODY_MAX}); a skill is a concise recipe, not an essay",
            body.chars().count()
        );
    }
    Ok((slug, description))
}

pub async fn skill_write(args: &Value, manifest: Option<&str>) -> Result<String> {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("skill_write requires 'name'"))?;
    let category = args
        .get("category")
        .and_then(|v| v.as_str())
        .unwrap_or("general");
    let description = args
        .get("description")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("skill_write requires 'description'"))?;
    let body = args
        .get("body")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("skill_write requires 'body'"))?;
    let (name, description) = validate_skill_fields(name, description, body)?;
    let category = {
        let slug = slugify(category);
        if slug.is_empty() {
            "general".to_string()
        } else {
            slug
        }
    };
    let base = resolve_skills_base(&scope_of(args), manifest)?;
    let dir = write_skill_at(&base, &category, &name, &description, body)?;
    Ok(format!(
        "Saved skill '{name}' at {} and updated SKILLS.md",
        dir.display()
    ))
}

/// Remove the skill `name` under `base` and rewrite `SKILLS.md`.
pub fn delete_skill_at(base: &Path, name: &str) -> Result<PathBuf> {
    let dir = find_skill_dir(base, name)
        .ok_or_else(|| anyhow::anyhow!("no skill named '{name}' here"))?;
    std::fs::remove_dir_all(&dir).with_context(|| format!("rm {}", dir.display()))?;
    regenerate_index(base)?;
    Ok(dir)
}

pub async fn skill_delete(args: &Value, manifest: Option<&str>) -> Result<String> {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("skill_delete requires 'name'"))?;
    // The scope that holds it: workspace first, as everywhere else.
    let scopes: Vec<String> = match args.get("scope").and_then(|v| v.as_str()) {
        Some(scope) => vec![scope.to_string()],
        None => vec!["workspace".into(), "global".into()],
    };
    for scope in scopes {
        if let Ok(base) = resolve_skills_base(&scope, manifest) {
            if find_skill_dir(&base, name).is_some() {
                let dir = delete_skill_at(&base, name)?;
                return Ok(format!(
                    "Deleted skill '{name}' ({}) and updated SKILLS.md",
                    dir.display()
                ));
            }
        }
    }
    anyhow::bail!("No skill named '{name}'. Use skill_index to see the names.")
}

pub async fn skill_refine(args: &Value, manifest: Option<&str>) -> Result<String> {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("skill_refine requires 'name'"))?;
    let note = args
        .get("notes")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("skill_refine requires 'notes'"))?;

    let base = if let Some(s) = args.get("scope").and_then(|v| v.as_str()) {
        resolve_skills_base(s, manifest)?
    } else {
        // Try workspace first, then global (workspace shadows global)
        match resolve_skills_base("workspace", manifest) {
            Ok(w_dir) if find_skill_dir(&w_dir, name).is_some() => w_dir,
            _ => global_skills_base(),
        }
    };

    refine_skill_at(&base, name, note)?;
    Ok(format!("Refined skill '{name}'"))
}

/// One enumerated skill: name + description parsed from its `SKILL.md`
/// frontmatter, plus the `category` it lives under (the directory segment
/// `<base>/skills/<category>/<name>/`). Used by the server's `GET /api/skills`
/// listing — `name`/`description` alone (see `read_skills_from_dir`) aren't
/// enough for the UI to group skills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub category: String,
    /// Where the skill lives: the on-disk `SKILL.md` path for disk skills,
    /// or `"<built-in>"` for skills registered in code (see
    /// `CUSTOMIZE_BLAZER_SKILL_NAME`).
    pub location: String,
}

/// Enumerate all skills under `<base>/skills/<category>/<name>/SKILL.md`.
///
/// Pure read-only walk: parses each `SKILL.md`'s frontmatter but never writes
/// anything (unlike `regenerate_index`, which also rewrites `SKILLS.md`).
/// Directories without a readable `SKILL.md`, or one missing `name`/
/// `description`, are silently skipped rather than erroring — a scope with no
/// `skills/` dir at all just yields an empty list.
pub fn list_skills_in(base: &Path) -> Vec<SkillInfo> {
    let skills_root = base.join("skills");
    let mut results = Vec::new();
    if let Ok(cats) = std::fs::read_dir(&skills_root) {
        for cat in cats.flatten() {
            if !cat.path().is_dir() {
                continue;
            }
            let category = cat.file_name().to_string_lossy().into_owned();
            if let Ok(names) = std::fs::read_dir(cat.path()) {
                for n in names.flatten() {
                    let md = n.path().join("SKILL.md");
                    if let Ok(content) = std::fs::read_to_string(&md) {
                        let (name, desc) = parse_frontmatter(&content);
                        if let (Some(name), Some(description)) = (name, desc) {
                            results.push(SkillInfo {
                                name,
                                description,
                                category: category.clone(),
                                location: md.display().to_string(),
                            });
                        }
                    }
                }
            }
        }
    }
    results
}

/// Enumerate Claude Code skills under `<base>/skills/<name>/SKILL.md`.
///
/// Claude has no category level (flat `<name>/` dirs), so every skill is
/// reported under the synthetic category `"claude"`. Pure read-only walk with
/// the same frontmatter parser as blazer skills — never writes anything
/// (no `SKILLS.md` index, no stats) into the Claude tree.
pub fn list_claude_skills_in(base: &Path) -> Vec<SkillInfo> {
    let skills_root = base.join("skills");
    let mut results = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&skills_root) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let md = entry.path().join("SKILL.md");
            if let Ok(content) = std::fs::read_to_string(&md) {
                let (name, desc) = parse_frontmatter(&content);
                if let (Some(name), Some(description)) = (name, desc) {
                    results.push(SkillInfo {
                        name,
                        description,
                        category: "claude".to_string(),
                        location: md.display().to_string(),
                    });
                }
            }
        }
    }
    results
}

/// Helper to read all skills from a scope directory without parsing the full index file.
fn read_skills_from_dir(base: &Path) -> Result<Vec<(String, String)>> {
    Ok(list_skills_in(base)
        .into_iter()
        .map(|s| (s.name, s.description))
        .collect())
}

// =============================================================================
// Built-in skills (registered in code, overridable from disk)
// =============================================================================

/// Name of the built-in `customize-blazer` skill: the anti-hallucination
/// vaccine for blazer's own config schemas (the model invents
/// blazer-server.toml fields otherwise). TUI-only by default — the server
/// leaves `SkillDiscoveryOptions::builtin_customize` off.
/// The swarm operating contract. Fixed and versioned on purpose: it is the
/// agreement a coordinator is held to, not a note it may rewrite about itself.
pub const SWARM_COORDINATOR_SKILL_NAME: &str = "swarm-coordinator";

/// Bumped only when the contract changes in a way a coordinator that read the
/// previous version would get wrong. A session that recorded an older version
/// is asked to read it again; a session that recorded this one is not.
pub const SWARM_COORDINATOR_SKILL_VERSION: u32 = 3;

/// One line, because it competes for attention with every other skill in the
/// index and its whole job is to be read before the first swarm call.
pub const SWARM_COORDINATOR_SKILL_SUMMARY: &str =
    "If you are going to run a swarm, read this first: how members are woken, \
     what counts as delivery, and what closing does.";

pub fn swarm_coordinator_skill_body() -> String {
    format!(
        r#"# Running a swarm

Version {SWARM_COORDINATOR_SKILL_VERSION}. Read this before spawning a team.

## The first call is held, not refused

The first swarm call of a session does not run on the spot: it is kept as a
draft, and this contract comes back with it. Confirm the draft to launch it
unchanged — `swarm_spawn` with `{{"confirm_draft": true}}` and nothing else —
or send the call again with the changes, because a new call replaces the
draft. A draft does not survive a compaction: a confirmation that answers
there is none means the call has to be sent again.

## A member's final response IS the delivery

When a member finishes its turn, its last assistant message is delivered to
you automatically, as one typed completion. You do not need to ask for it and
the member must not announce it.

`swarm_message` is for something you need BEFORE it finishes: a question, a
blocker, a finding a sibling needs now. A member that sends "I'm done" and
then finishes has told you twice, and the second one is the real one.

## Members stay alive until you close them

A member that finishes a turn goes idle. It keeps its session, its history and
its mailbox, and a later message wakes it into a fresh turn. It is not gone,
and re-tasking it is cheaper than spawning a replacement.

## What each verb does

- `swarm_message` — delivered at the recipient's next safe boundary. If it is
  idle, this starts a turn; if it is mid-tool, it arrives when that tool ends.
  It never interrupts.
- `delivery: reminder` — same, but never wakes an idle member. Context, not an
  instruction.
- `delivery: steer` — cuts the member's current model call and restarts its
  turn with your text. Use it to redirect work that is going wrong, not to
  pass along information.
- `swarm_pause` — interrupts the current turn. The member stays a member and a
  later message starts a fresh turn.
- `swarm_close` — ends the member. Its work stops, its record stays listable
  and resumable. Closing a team closes that team only.

Cancellation is cooperative: a member inside a long tool stops when that tool
returns. It takes no further turns, but do not assume its workspace is quiet
the instant you close it.

## When a member is stuck

It cannot ask the user, spawn its own crew, or call the oracle — those are
yours. A member that needs one of them will tell you through
`swarm_ask_coordinator`, and it waits without spending tokens until you
answer. Answer it, put the question to the user with `ask_user`, or run the
tool yourself and reply with the result.

## Who you are talking to

Every event you receive names its sender, its kind, and the request it answers
when it answers one. Two members asking at once produce two separate requests;
reply to each by its `request_id`.

## Choosing what to spawn

`agent_type` picks the role and its permissions — `investigate`, `plan`,
`explore` and `review` cannot write. `profile` picks the runtime: provider,
model, effort, prompt. A profile may make a worker safer than its base type;
it may not make a read-only type able to write.

Spawn the cheap model for the wide work and keep the expensive one for
judgement. That is the entire point of a team.

## Listing, attaching and recovery

Use `swarm_list` with `this_session` for the current coordinator, `attached`
for every team this session can address, and `all` only when recovering or
reusing work from another session. Narrow `all` with status, swarm, provider,
model, profile or workspace filters.

Resume may keep a worker standalone, attach it to the current or an explicit
swarm, or create a new swarm. A quiet worker still has an owner: takeover is a
separate explicit choice. If an imported record says `legacy_unknown`, choose
its profile/runtime explicitly rather than inheriting today's parent and
pretending it was the historical configuration."#
    )
}

pub const CUSTOMIZE_BLAZER_SKILL_NAME: &str = "customize-blazer";

/// Single source of truth for the built-in skill's description (the
/// frontmatter in `prompts/skills/customize-blazer.md` mirrors this — keep
/// them in sync). The negative scoping ("Do NOT use…") is deliberate: it
/// keeps the skill out of general coding conversations.
pub const CUSTOMIZE_BLAZER_SKILL_DESCRIPTION: &str = "Use ONLY when editing or creating blazer's own configuration: blazer-server.toml, blazer-client.toml, providers.json, or files under ~/.blazer/. Do NOT use for the user's own application code, for projects that merely run inside blazer, or for general Rust/LLM questions.";

/// Location reported for skills that live in code instead of on disk.
pub const BUILTIN_SKILL_LOCATION: &str = "<built-in>";

/// Body of the built-in `customize-blazer` skill (frontmatter stripped, same
/// pattern as `ensure_seed_skill_installed`).
fn customize_blazer_skill_body() -> &'static str {
    let doc = include_str!("../../../../prompts/skills/customize-blazer.md");
    match doc.find("\n---\n") {
        Some(idx) => &doc[idx + 5..],
        None => doc,
    }
}

/// Discovery switches for [`build_skills_prompt_with_options`].
pub struct SkillDiscoveryOptions {
    /// Also import Claude Code skills (`~/.claude/skills`), read-only. Default
    /// true: opting IN to a new source is the friendly default, and the user
    /// can turn it off via `claude_code_skills_enabled = false`.
    pub claude_code_skills: bool,
    /// Register the built-in `customize-blazer` skill. Default false: it is a
    /// TUI-level skill, so the server (web) leaves it off.
    pub builtin_customize: bool,
    /// Whether this agent can start a swarm at all. Gates only the index
    /// entry — `skill_read` always serves the contract, because a coordinator
    /// refused for not having read it must be able to reach it.
    pub swarm_tools: bool,
}

impl Default for SkillDiscoveryOptions {
    fn default() -> Self {
        Self {
            claude_code_skills: true,
            builtin_customize: false,
            swarm_tools: false,
        }
    }
}

/// Builds the unified skills prompt by reading and merging skills from both the global
/// and workspace scopes. A workspace skill shadows a global skill with the same name.
///
/// The global tree is machine-canonical (`<blazer_dir()>/skills`) and does NOT come
/// from the manifest; the workspace tree still comes from the manifest's workspace
/// memory scope. Without a manifest there is no host context at all → no prompt.
pub fn build_skills_prompt(manifest: Option<&str>) -> Option<String> {
    build_skills_prompt_with_options(manifest, &SkillDiscoveryOptions::default())
}

/// `build_skills_prompt` with explicit discovery switches. Claude Code skills
/// (`~/.claude/skills`, read-only) are inserted FIRST so that on a name
/// collision the user's own blazer skills (global, then workspace) always win
/// — import, never shadow. Built-in (in-code) skills go in even earlier, so a
/// disk skill with the same name overrides them without a recompile.
pub(crate) fn installed_skill_map(
    manifest: Option<&str>,
    opts: &SkillDiscoveryOptions,
) -> Option<std::collections::BTreeMap<String, String>> {
    manifest?;
    let global_dir = global_skills_base();
    let workspace_dir = resolve_scope_dir("workspace", manifest).ok();

    let mut skills_map = std::collections::BTreeMap::new();

    // Listed only where the swarm tools exist. A coordinator has to be able to
    // find the contract it is gated on; a session that could not spawn a team
    // anyway should not carry the line in its prompt. A disk skill of the same
    // name still wins, below.
    if opts.swarm_tools {
        skills_map.insert(
            SWARM_COORDINATOR_SKILL_NAME.to_string(),
            SWARM_COORDINATOR_SKILL_SUMMARY.to_string(),
        );
    }

    if opts.builtin_customize {
        skills_map.insert(
            CUSTOMIZE_BLAZER_SKILL_NAME.to_string(),
            CUSTOMIZE_BLAZER_SKILL_DESCRIPTION.to_string(),
        );
    }

    // Inserted before every other source: the map is overwritten by whatever
    // comes later, so first place = lowest precedence.
    if let Some(bundled) = bundled_skills_base() {
        for (name, desc) in read_skills_from_dir(&bundled).unwrap_or_default() {
            skills_map.insert(name, desc);
        }
    }

    // Lowest precedence first: later inserts win.
    for base in external_skill_bases(manifest, opts.claude_code_skills)
        .iter()
        .rev()
    {
        for skill in list_claude_skills_in(base) {
            skills_map.insert(skill.name, skill.description);
        }
    }

    let _ = regenerate_index(&global_dir);
    if let Ok(skills) = read_skills_from_dir(&global_dir) {
        for (name, desc) in skills {
            skills_map.insert(name, desc);
        }
    }

    if let Some(ref w_dir) = workspace_dir {
        let _ = regenerate_index(w_dir);
        if let Ok(skills) = read_skills_from_dir(w_dir) {
            for (name, desc) in skills {
                skills_map.insert(name, desc);
            }
        }
    }

    Some(skills_map)
}

/// One `- name — description` line per skill, for the system prompt.
///
/// Truncate HERE and not in `list_claude_skills_in` / `list_skills_in`: this
/// is the one place the descriptions become system prompt, it covers every
/// source at once (Claude imports, hand-placed or migrated SKILL.md files
/// that never went through `skill_write`, built-ins), and the server's
/// `/api/skills` listing keeps the full text for its UI.
pub(crate) fn skill_listing_lines(
    skills: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    skills
        .iter()
        .map(|(name, desc)| format!("- {} — {}", name, truncate_skill_description(desc)))
        .collect()
}

pub fn build_skills_prompt_with_options(
    manifest: Option<&str>,
    opts: &SkillDiscoveryOptions,
) -> Option<String> {
    let skills_map = installed_skill_map(manifest, opts)?;
    if skills_map.is_empty() {
        return None;
    }
    let mut lines = vec![
        "# Available skills".to_string(),
        "Skills hold specialized instructions and workflows for specific tasks. When a task matches a skill's description, load it with skill_read before starting, and follow it.".to_string(),
        "".to_string(),
    ];
    lines.extend(skill_listing_lines(&skills_map));
    Some(lines.join("\n"))
}

pub fn ensure_seed_skill_installed(base: &Path) -> Result<()> {
    if find_skill_dir(base, "agent-builder").is_none() {
        let seed = include_str!("../../../../prompts/skills/agent-builder.md");
        let body = if let Some(idx) = seed.find("\n---\n") {
            &seed[idx + 5..]
        } else {
            seed
        };
        write_skill_at(
            base,
            "general",
            "agent-builder",
            "Designs custom agents by interviewing the user and filling the draft",
            body,
        )?;
    }
    Ok(())
}

pub fn agent_builder_skill_body(base: &Path) -> Option<String> {
    let dir = find_skill_dir(base, "agent-builder")?;
    std::fs::read_to_string(dir.join("SKILL.md")).ok()
}

/// Name of the skill the server used to install on startup. It is gone from
/// the binary (the designer has its own prompt now), but copies live on in the
/// skill trees the old seeds wrote to.
const LEGACY_AGENT_BUILDER_SKILL_NAME: &str = "agent-builder";

/// The legacy seed's directory, if any copy is still on disk.
///
/// The seed was written under `general`, but a hand-placed copy may sit in
/// another category, so the name is looked up tree-wide first and the exact
/// seed path second (that one also catches a half copy with no `SKILL.md`).
fn legacy_agent_builder_dir(base: &Path) -> Option<PathBuf> {
    if let Some(dir) = find_skill_dir(base, LEGACY_AGENT_BUILDER_SKILL_NAME) {
        return Some(dir);
    }
    let seed_path = base
        .join("skills")
        .join("general")
        .join(LEGACY_AGENT_BUILDER_SKILL_NAME);
    seed_path.is_dir().then_some(seed_path)
}

/// Delete the old `agent-builder` skill from `base` (the global tree) and
/// return how many copies went away: 0 or 1.
///
/// The server installed that seed on every start until 2026-11-30, so it ended
/// up in the skill list of every chat, where it talks about tools those chats
/// do not have. The designer has its own prompt now; the copy is dead weight
/// (answer 7 of the designer design: remove it, by code, at startup).
///
/// Only that one directory is touched — the rest of the tree is left byte for
/// byte. `SKILLS.md` is rebuilt through the crate's own delete path so no ghost
/// line points at the removed skill. Idempotent: with no copy left it returns
/// `Ok(0)` and writes nothing.
pub fn remove_legacy_agent_builder_skill(base: &Path) -> Result<usize> {
    let Some(dir) = legacy_agent_builder_dir(base) else {
        return Ok(0);
    };
    if dir.join("SKILL.md").is_file() && base.join("SKILLS.md").is_file() {
        delete_skill_at(base, LEGACY_AGENT_BUILDER_SKILL_NAME)?;
    } else {
        // A half copy (no SKILL.md) was never listed in the index, and without
        // an index there is nothing to rewrite: drop just the directory.
        std::fs::remove_dir_all(&dir).with_context(|| format!("rm -r {}", dir.display()))?;
    }
    Ok(1)
}

// =============================================================================
// One-time migration: <legacy memory scope>/skills → <blazer_dir()>/skills
// =============================================================================

/// Outcome of [`migrate_global_skills_tree`] (counts for logging and tests).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SkillsMigration {
    /// Skill dirs copied into the canonical tree.
    pub copied: usize,
    /// Skill dirs already present at the destination (destination wins, untouched).
    pub already_present: usize,
    /// Whether the legacy `skills/` subtree was removed.
    pub removed_legacy: bool,
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst).with_context(|| format!("mkdir {}", dst.display()))?;
    let entries = std::fs::read_dir(src).with_context(|| format!("read_dir {}", src.display()))?;
    for entry in entries {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)
                .with_context(|| format!("copy {} → {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

/// One-time migration of the legacy global skills tree (`<legacy_base>/skills`,
/// historically `~/.blazer/memory/skills` in the TUI) into the canonical
/// `<canonical_base>/skills` (`~/.blazer/skills`).
///
/// Guarantees:
/// - Copies every `<category>/<name>/` skill dir (SKILL.md, stats.json, aux
///   files) that is not already present at the destination — existing
///   destination entries always win, nothing is ever overwritten.
/// - Regenerates the canonical `SKILLS.md` afterwards.
/// - Removes the legacy `skills/` subtree ONLY when every entry was copied (or
///   already present) and nothing unrecognized (stray files, skill dirs
///   without SKILL.md) was seen. Any failure leaves the legacy tree intact, so
///   the migration is never destructive mid-way.
/// - Idempotent: a rerun finds the legacy tree gone (or every entry already
///   present) and does nothing.
pub fn migrate_global_skills_tree(
    legacy_base: &Path,
    canonical_base: &Path,
) -> Result<SkillsMigration> {
    let mut out = SkillsMigration::default();
    let legacy_root = legacy_base.join("skills");
    if !legacy_root.is_dir() {
        return Ok(out); // nothing to migrate
    }
    let canonical_root = canonical_base.join("skills");
    if legacy_root == canonical_root {
        return Ok(out); // same tree — never copy/delete onto itself
    }

    let mut saw_unexpected = false;
    let cats = std::fs::read_dir(&legacy_root)
        .with_context(|| format!("read_dir {}", legacy_root.display()))?;
    for cat in cats.flatten() {
        let cat_path = cat.path();
        if !cat_path.is_dir() {
            saw_unexpected = true; // stray file — don't delete what we didn't copy
            continue;
        }
        let cat_name = cat.file_name();
        let names = std::fs::read_dir(&cat_path)
            .with_context(|| format!("read_dir {}", cat_path.display()))?;
        for entry in names.flatten() {
            let skill_dir = entry.path();
            if !skill_dir.is_dir() || !skill_dir.join("SKILL.md").is_file() {
                saw_unexpected = true;
                continue;
            }
            let dest = canonical_root.join(&cat_name).join(entry.file_name());
            if dest.join("SKILL.md").is_file() {
                out.already_present += 1;
                continue;
            }
            if let Err(e) = copy_dir_recursive(&skill_dir, &dest) {
                // Drop the partial copy so a rerun doesn't mistake it for a
                // complete one; the legacy tree stays fully intact.
                let _ = std::fs::remove_dir_all(&dest);
                return Err(e.context(format!("migrating skill {}", skill_dir.display())));
            }
            out.copied += 1;
        }
    }

    regenerate_index(canonical_base)?;

    if !saw_unexpected {
        std::fs::remove_dir_all(&legacy_root)
            .with_context(|| format!("remove {}", legacy_root.display()))?;
        out.removed_legacy = true;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::blazer_home_guard;
    use tempfile::tempdir;

    // 2026-10-31: with no way to delete a skill, agents ran `rm` on its folder
    // and left the SKILLS.md index pointing at it.
    #[test]
    fn deleting_a_skill_removes_its_folder_and_index_line() {
        let dir = tempdir().unwrap();
        write_skill_at(
            dir.path(),
            "cad",
            "render-step",
            "Render a .step.",
            "## Steps\n1. x",
        )
        .unwrap();
        write_skill_at(dir.path(), "cad", "keep-me", "Stays.", "## Steps\n1. y").unwrap();

        delete_skill_at(dir.path(), "render-step").unwrap();

        assert!(!dir.path().join("skills/cad/render-step").exists());
        let index = std::fs::read_to_string(dir.path().join("SKILLS.md")).unwrap();
        assert!(!index.contains("render-step"), "{index}");
        assert!(index.contains("keep-me"));
        assert!(
            delete_skill_at(dir.path(), "render-step").is_err(),
            "gone already"
        );
        assert!(delete_skill_at(dir.path(), "../keep-me").is_err());
    }

    #[test]
    fn write_creates_skill_dir_and_index_line() {
        let dir = tempdir().unwrap();
        write_skill_at(
            dir.path(),
            "cad",
            "render-step",
            "Render a .step to PNG to verify it.",
            "## Steps\n1. freecadcmd ...",
        )
        .unwrap();
        let skill_md = dir.path().join("skills/cad/render-step/SKILL.md");
        assert!(skill_md.is_file());
        let body = std::fs::read_to_string(&skill_md).unwrap();
        assert!(body.starts_with("---\n")); // frontmatter
        assert!(body.contains("name: render-step"));
        assert!(body.contains("description: Render a .step to PNG to verify it."));
        let index = std::fs::read_to_string(dir.path().join("SKILLS.md")).unwrap();
        assert!(index.contains("- render-step — Render a .step to PNG to verify it."));
    }

    #[test]
    fn list_skills_in_lists_a_skill_with_its_category() {
        let dir = tempdir().unwrap();
        write_skill_at(
            dir.path(),
            "cad",
            "render-step",
            "Render a .step to PNG to verify it.",
            "## Steps\n1. freecadcmd ...",
        )
        .unwrap();

        let skills = list_skills_in(dir.path());

        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "render-step");
        assert_eq!(skills[0].description, "Render a .step to PNG to verify it.");
        assert_eq!(skills[0].category, "cad");
    }

    #[test]
    fn list_skills_in_empty_when_no_skills_dir() {
        let dir = tempdir().unwrap();
        assert!(list_skills_in(dir.path()).is_empty());
    }

    #[test]
    fn index_is_regenerated_from_files_not_appended_blindly() {
        let dir = tempdir().unwrap();
        write_skill_at(dir.path(), "cad", "a", "Skill A.", "body").unwrap();
        write_skill_at(dir.path(), "cad", "a", "Skill A v2.", "body2").unwrap(); // overwrite
        let index = std::fs::read_to_string(dir.path().join("SKILLS.md")).unwrap();
        assert_eq!(index.matches("- a —").count(), 1); // no duplicate line
        assert!(index.contains("Skill A v2."));
    }

    // Security: unlike `skill_write` (which slugifies `name` via
    // `validate_skill_fields` before it ever touches the filesystem),
    // `refine_skill_at`/`bump_stats_at` pass the LLM-supplied `name` straight
    // to `find_skill_dir`, which does `category_dir.join(name)`. A crafted
    // name containing ".." can escape the category dir and reach a skill in
    // ANOTHER scope (e.g. platform/global) that this call wasn't meant to
    // touch — this requires an existing SKILL.md at the target (so it's
    // narrower than an arbitrary read/write), but it's a real cross-scope
    // leak reachable via prompt injection on the `notes`/`name` tool args.
    #[test]
    fn refine_rejects_traversal_and_does_not_reach_another_scopes_skill() {
        let root = tempdir().unwrap();
        let victim_scope = root.path().join("global-scope");
        let attacker_scope = root.path().join("workspace-scope");

        write_skill_at(
            &victim_scope,
            "general",
            "secret-skill",
            "should never be reachable from another scope.",
            "SECRET BODY",
        )
        .unwrap();
        // `refine_skill_at`/`find_skill_dir` must be able to walk through
        // `attacker_scope/skills/<cat>/` on disk for the ".." segments to even
        // be reachable — create at least one real category dir there.
        std::fs::create_dir_all(attacker_scope.join("skills").join("general")).unwrap();

        // Three ".." to climb from `attacker_scope/skills/<cat>/` back to
        // `root/`, then descend into the sibling victim scope.
        let traversal_name = "../../../global-scope/skills/general/secret-skill";
        let result = refine_skill_at(&attacker_scope, traversal_name, "pwned");

        assert!(
            result.is_err(),
            "traversal name must not resolve to another scope's skill, got: {result:?}"
        );
        let victim_body =
            std::fs::read_to_string(victim_scope.join("skills/general/secret-skill/SKILL.md"))
                .unwrap();
        assert!(
            !victim_body.contains("pwned"),
            "the victim scope's skill must be untouched"
        );
    }

    #[test]
    fn stats_update_bumps_counts() {
        let dir = tempdir().unwrap();
        write_skill_at(dir.path(), "cad", "a", "Skill A.", "body").unwrap();
        bump_stats_at(dir.path(), "a", true).unwrap();
        bump_stats_at(dir.path(), "a", false).unwrap();
        let s: SkillStats = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("skills/cad/a/stats.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(s.uses, 2);
        assert_eq!(s.successes, 1);
        assert_eq!(s.fails, 1);
    }

    #[test]
    fn bump_skill_stats_finds_skill_in_global_scope() {
        let home = blazer_home_guard();
        // Global skills base is <blazer_dir()> — the manifest's memory.global
        // dir is deliberately ignored for skills.
        write_skill_at(home.path(), "general", "x", "X skill.", "body").unwrap();
        let manifest =
            serde_json::json!({ "memory": { "global": "/nonexistent/memory/global" } }).to_string();
        bump_skill_stats(Some(&manifest), "x", true).unwrap();
        let s: SkillStats = serde_json::from_str(
            &std::fs::read_to_string(home.path().join("skills/general/x/stats.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(s.successes, 1);
        assert_eq!(s.uses, 1);
    }

    #[test]
    fn bump_skill_stats_noop_for_unknown_skill() {
        let _home = blazer_home_guard(); // hermetic: don't scan the real ~/.blazer
                                         // Should not error even if the skill doesn't exist
        let result = bump_skill_stats(None, "nonexistent-skill", true);
        assert!(result.is_ok());
    }

    #[test]
    fn build_skills_prompt_none_when_manifest_is_none() {
        assert!(build_skills_prompt(None).is_none());
    }

    #[test]
    fn build_skills_prompt_none_when_scope_dirs_have_no_skills() {
        let _home = blazer_home_guard(); // empty canonical global tree
        let dir = tempdir().unwrap();
        let manifest = serde_json::json!({ "memory": { "global": dir.path() } }).to_string();
        assert!(build_skills_prompt(Some(&manifest)).is_none());
    }

    #[test]
    fn build_skills_prompt_lists_a_global_skill() {
        let home = blazer_home_guard();
        write_skill_at(home.path(), "general", "x", "X skill.", "body").unwrap();
        // No memory dirs in the manifest: global skills resolve via blazer_dir().
        let manifest = serde_json::json!({ "memory": {} }).to_string();

        let prompt = build_skills_prompt(Some(&manifest)).unwrap();
        assert!(prompt.starts_with("# Available skills"));
        assert!(prompt.contains("- x — X skill."));
    }

    // The reflection's duplicate check reads names from this map, not from the
    // prompt text, so the map itself must carry each name and description.
    #[test]
    fn installed_skill_map_names_each_skill_with_its_description() {
        let home = blazer_home_guard();
        write_skill_at(home.path(), "general", "x", "X skill.", "body").unwrap();
        let manifest = serde_json::json!({ "memory": {} }).to_string();
        let map = installed_skill_map(Some(&manifest), &SkillDiscoveryOptions::default()).unwrap();
        assert_eq!(map.get("x").map(String::as_str), Some("X skill."));
        assert!(installed_skill_map(None, &SkillDiscoveryOptions::default()).is_none());
    }

    #[test]
    fn skills_in_the_standard_agent_folders_are_listed_and_read() {
        // 2026-10-31, Javiju: «estandarizar y compatibilizar con lo que es
        // estándar en agentes». opencode and Codex read `.agents/skills` and
        // `.claude/skills` in the project; Blazer only read ~/.claude/skills.
        let _home = blazer_home_guard();
        let project = tempdir().unwrap();
        for (folder, name) in [(".agents", "from-agents"), (".claude", "from-claude")] {
            let dir = project.path().join(folder).join("skills").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: A {name} skill.\n---\n\n## Steps\n1. go"),
            )
            .unwrap();
        }
        let manifest = serde_json::json!({
            "memory": { "project_root": project.path() }
        })
        .to_string();

        let prompt = build_skills_prompt(Some(&manifest)).unwrap();
        assert!(prompt.contains("from-agents"), "{prompt}");
        assert!(prompt.contains("from-claude"), "{prompt}");

        let read = tokio::runtime::Runtime::new().unwrap().block_on(skill_read(
            &serde_json::json!({ "name": "from-agents" }),
            Some(&manifest),
        ));
        assert!(read.unwrap().contains("## Steps"));
    }

    #[test]
    fn build_skills_prompt_merges_global_and_workspace_skills() {
        let home = blazer_home_guard();
        let workspace = tempdir().unwrap();
        write_skill_at(
            home.path(),
            "general",
            "from-global",
            "Global skill.",
            "body",
        )
        .unwrap();
        write_skill_at(
            workspace.path(),
            "general",
            "from-workspace",
            "Workspace skill.",
            "body",
        )
        .unwrap();
        let manifest = serde_json::json!({
            "memory": { "workspace": workspace.path() }
        })
        .to_string();

        let prompt = build_skills_prompt(Some(&manifest)).unwrap();
        assert!(prompt.contains("- from-global — Global skill."));
        assert!(prompt.contains("- from-workspace — Workspace skill."));
    }

    #[test]
    fn build_skills_prompt_workspace_shadows_global_on_name_collision() {
        let home = blazer_home_guard();
        let workspace = tempdir().unwrap();
        write_skill_at(home.path(), "general", "shared", "Global version.", "body").unwrap();
        write_skill_at(
            workspace.path(),
            "general",
            "shared",
            "Workspace version.",
            "body",
        )
        .unwrap();
        let manifest = serde_json::json!({
            "memory": { "workspace": workspace.path() }
        })
        .to_string();

        let prompt = build_skills_prompt(Some(&manifest)).unwrap();
        assert!(prompt.contains("- shared — Workspace version."));
        assert!(!prompt.contains("Global version."));
    }

    #[test]
    fn global_scope_resolves_to_blazer_dir_not_manifest_memory_global() {
        let home = blazer_home_guard();
        let memory_global = tempdir().unwrap();
        let manifest =
            serde_json::json!({ "memory": { "global": memory_global.path() } }).to_string();
        let base = resolve_skills_base("global", Some(&manifest)).unwrap();
        assert_eq!(base, home.path());
        assert_ne!(base, memory_global.path());
        // Workspace still comes from the manifest.
        let ws = tempdir().unwrap();
        let manifest = serde_json::json!({ "memory": { "workspace": ws.path() } }).to_string();
        assert_eq!(
            resolve_skills_base("workspace", Some(&manifest)).unwrap(),
            ws.path()
        );
    }

    #[tokio::test]
    async fn skill_write_global_writes_to_canonical_blazer_dir() {
        let home = blazer_home_guard();
        let memory_global = tempdir().unwrap();
        let manifest =
            serde_json::json!({ "memory": { "global": memory_global.path() } }).to_string();
        let args = serde_json::json!({
            "name": "Deploy Aura",
            "category": "ops",
            "description": "Push the server image to aura.",
            "body": "## Steps\n1. docker push ...",
            "scope": "global",
        });
        skill_write(&args, Some(&manifest)).await.unwrap();
        assert!(home
            .path()
            .join("skills/ops/deploy-server/SKILL.md")
            .is_file());
        assert!(
            !memory_global.path().join("skills").exists(),
            "the manifest memory.global dir must stay untouched"
        );
        let index = std::fs::read_to_string(home.path().join("SKILLS.md")).unwrap();
        assert!(index.contains("- deploy-server — Push the server image to aura."));
    }

    /// The copy the server installed on every deploy must not outlive the
    /// designer's own prompt (2026-11-30, answer 7): it showed up in every
    /// chat's skill list, talking about tools those chats do not have.
    #[test]
    fn removing_the_legacy_agent_builder_skill_drops_it_from_the_chat_skill_list() {
        let home = blazer_home_guard();
        // Exactly what the old startup wrote: <blazer_dir()>/skills/general/.
        write_skill_at(
            home.path(),
            "general",
            "agent-builder",
            "Designs custom agents by interviewing the user and filling the draft",
            "## Methodology",
        )
        .unwrap();
        let manifest = serde_json::json!({ "memory": {} }).to_string();
        assert!(build_skills_prompt(Some(&manifest))
            .unwrap()
            .contains("- agent-builder —"));

        assert_eq!(remove_legacy_agent_builder_skill(home.path()).unwrap(), 1);

        assert!(!home.path().join("skills/general/agent-builder").exists());
        let prompt = build_skills_prompt(Some(&manifest)).unwrap_or_default();
        assert!(!prompt.contains("agent-builder"), "{prompt}");
        let index = std::fs::read_to_string(home.path().join("SKILLS.md")).unwrap();
        assert!(!index.contains("agent-builder"), "ghost line left: {index}");
    }

    /// Guard for the blast radius: only that one directory goes.
    #[test]
    fn removing_the_legacy_skill_leaves_the_other_skills_intact() {
        let home = blazer_home_guard();
        write_skill_at(
            home.path(),
            "general",
            "agent-builder",
            "Designs custom agents.",
            "seed body",
        )
        .unwrap();
        let other = write_skill_at(
            home.path(),
            "ops",
            "deploy-server",
            "Push the server image to aura.",
            "## Steps\n1. docker push",
        )
        .unwrap();
        let body_before = std::fs::read_to_string(other.join("SKILL.md")).unwrap();

        assert_eq!(remove_legacy_agent_builder_skill(home.path()).unwrap(), 1);

        assert!(other.join("SKILL.md").is_file(), "the other skill survives");
        assert_eq!(
            std::fs::read_to_string(other.join("SKILL.md")).unwrap(),
            body_before,
            "the other skill is not rewritten"
        );
        let index = std::fs::read_to_string(home.path().join("SKILLS.md")).unwrap();
        assert!(
            index.contains("- deploy-server — Push the server image to aura."),
            "{index}"
        );
        assert!(!index.contains("agent-builder"), "{index}");
    }

    /// Idempotent: it runs on every server start, and old installs do not have
    /// the skill at all.
    #[test]
    fn removing_the_legacy_skill_twice_is_a_no_op() {
        let home = blazer_home_guard();
        // Nothing installed: nothing done, and no index invented for it.
        assert_eq!(
            remove_legacy_agent_builder_skill(home.path()).unwrap(),
            0
        );
        assert!(!home.path().join("SKILLS.md").exists());

        write_skill_at(
            home.path(),
            "general",
            "agent-builder",
            "Designs custom agents.",
            "seed body",
        )
        .unwrap();
        assert_eq!(remove_legacy_agent_builder_skill(home.path()).unwrap(), 1);
        let index_after_first = std::fs::read_to_string(home.path().join("SKILLS.md")).unwrap();

        assert_eq!(
            remove_legacy_agent_builder_skill(home.path()).unwrap(),
            0,
            "the second pass finds nothing to delete"
        );
        assert_eq!(
            std::fs::read_to_string(home.path().join("SKILLS.md")).unwrap(),
            index_after_first,
            "the second pass rewrites nothing"
        );
    }

    #[test]
    fn migration_copies_regenerates_index_and_removes_legacy_tree() {
        let legacy = tempdir().unwrap();
        let canonical = tempdir().unwrap();
        write_skill_at(
            legacy.path(),
            "cad",
            "render-step",
            "Render step files.",
            "body",
        )
        .unwrap();
        write_skill_at(
            legacy.path(),
            "ops",
            "deploy-server",
            "Deploy to aura.",
            "body2",
        )
        .unwrap();
        bump_stats_at(legacy.path(), "render-step", true).unwrap(); // creates stats.json
                                                                    // The rest of the memory scope must be preserved.
        std::fs::write(legacy.path().join("MEMORY.md"), "# MEMORY.md\n").unwrap();

        let m = migrate_global_skills_tree(legacy.path(), canonical.path()).unwrap();
        assert_eq!(m.copied, 2);
        assert_eq!(m.already_present, 0);
        assert!(m.removed_legacy);

        assert!(canonical
            .path()
            .join("skills/cad/render-step/SKILL.md")
            .is_file());
        assert!(canonical
            .path()
            .join("skills/cad/render-step/stats.json")
            .is_file());
        assert!(canonical
            .path()
            .join("skills/ops/deploy-server/SKILL.md")
            .is_file());
        let index = std::fs::read_to_string(canonical.path().join("SKILLS.md")).unwrap();
        assert!(index.contains("- render-step — Render step files."));
        assert!(index.contains("- deploy-server — Deploy to aura."));
        assert!(!legacy.path().join("skills").exists());
        assert!(
            legacy.path().join("MEMORY.md").is_file(),
            "the rest of the memory scope is preserved"
        );
    }

    #[test]
    fn migration_is_idempotent_on_second_run() {
        let legacy = tempdir().unwrap();
        let canonical = tempdir().unwrap();
        write_skill_at(legacy.path(), "cad", "a", "Skill A.", "body").unwrap();
        let first = migrate_global_skills_tree(legacy.path(), canonical.path()).unwrap();
        assert_eq!(first.copied, 1);
        let second = migrate_global_skills_tree(legacy.path(), canonical.path()).unwrap();
        assert_eq!(second, SkillsMigration::default()); // legacy tree gone → no-op
        assert!(canonical.path().join("skills/cad/a/SKILL.md").is_file());
    }

    #[test]
    fn migration_never_overwrites_an_existing_destination_skill() {
        let legacy = tempdir().unwrap();
        let canonical = tempdir().unwrap();
        write_skill_at(legacy.path(), "cad", "a", "Legacy version.", "legacy body").unwrap();
        write_skill_at(
            canonical.path(),
            "cad",
            "a",
            "Canonical version.",
            "canonical body",
        )
        .unwrap();

        let m = migrate_global_skills_tree(legacy.path(), canonical.path()).unwrap();
        assert_eq!(m.copied, 0);
        assert_eq!(m.already_present, 1);
        assert!(m.removed_legacy);
        let body = std::fs::read_to_string(canonical.path().join("skills/cad/a/SKILL.md")).unwrap();
        assert!(body.contains("canonical body"));
        assert!(!legacy.path().join("skills").exists());
    }

    #[test]
    fn migration_mid_copy_failure_leaves_legacy_tree_intact() {
        let legacy = tempdir().unwrap();
        let canonical = tempdir().unwrap();
        write_skill_at(legacy.path(), "general", "a", "Skill A.", "body").unwrap();
        // Block the copy: make the destination category path a regular FILE so
        // create_dir_all(<canonical>/skills/general/a) fails with NotADirectory.
        std::fs::create_dir_all(canonical.path().join("skills")).unwrap();
        std::fs::write(canonical.path().join("skills").join("general"), "not a dir").unwrap();

        let result = migrate_global_skills_tree(legacy.path(), canonical.path());
        assert!(result.is_err(), "copy must fail, got: {result:?}");
        assert!(
            legacy.path().join("skills/general/a/SKILL.md").is_file(),
            "legacy tree untouched on failure"
        );
        assert!(
            !canonical.path().join("skills/general/a").exists(),
            "no partial copy left behind"
        );
    }

    #[test]
    fn migration_with_unrecognized_entries_keeps_legacy_tree() {
        let legacy = tempdir().unwrap();
        let canonical = tempdir().unwrap();
        write_skill_at(legacy.path(), "cad", "a", "Skill A.", "body").unwrap();
        // A stray file the migration did not copy → it must not delete the tree.
        std::fs::write(legacy.path().join("skills").join(".DS_Store"), "junk").unwrap();

        let m = migrate_global_skills_tree(legacy.path(), canonical.path()).unwrap();
        assert_eq!(m.copied, 1);
        assert!(
            !m.removed_legacy,
            "unrecognized entry → legacy tree preserved"
        );
        assert!(legacy.path().join("skills").join(".DS_Store").is_file());
        assert!(canonical.path().join("skills/cad/a/SKILL.md").is_file());
    }

    #[test]
    fn migration_noop_when_no_legacy_tree() {
        let legacy = tempdir().unwrap();
        let canonical = tempdir().unwrap();
        let m = migrate_global_skills_tree(legacy.path(), canonical.path()).unwrap();
        assert_eq!(m, SkillsMigration::default());
        assert!(!canonical.path().join("skills").exists());
    }

    #[test]
    fn ensure_seed_skill_installs_when_absent() {
        let dir = tempdir().unwrap();
        assert!(find_skill_dir(dir.path(), "agent-builder").is_none());
        ensure_seed_skill_installed(dir.path()).unwrap();
        assert!(find_skill_dir(dir.path(), "agent-builder").is_some());
        let body = agent_builder_skill_body(dir.path()).unwrap();
        assert!(body.contains("agent-builder"));
        assert!(body.contains("Designs custom agents"));
    }

    #[test]
    fn ensure_seed_skill_idempotent() {
        let dir = tempdir().unwrap();
        ensure_seed_skill_installed(dir.path()).unwrap();
        // Modify it
        write_skill_at(
            dir.path(),
            "general",
            "agent-builder",
            "desc",
            "modified body",
        )
        .unwrap();
        // Install again
        ensure_seed_skill_installed(dir.path()).unwrap();
        let body = agent_builder_skill_body(dir.path()).unwrap();
        assert!(body.contains("modified body"));
    }

    // =========================================================================
    // Claude Code skills (read-only import)
    // =========================================================================

    /// Write a Claude-layout skill: `<base>/skills/<name>/SKILL.md` (no
    /// category level, unlike blazer skills).
    fn write_claude_skill(base: &Path, name: &str, description: &str, body: &str) {
        let dir = base.join("skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n"),
        )
        .unwrap();
    }

    /// Point `claude_skills_base()` at a fake dir via CLAUDE_CONFIG_DIR and
    /// return the previous value for restoration. Callers MUST hold
    /// `blazer_home_guard()` so env-mutating tests stay serialized crate-wide.
    fn set_claude_config_dir(dir: &Path) -> Option<std::ffi::OsString> {
        let prev = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::set_var("CLAUDE_CONFIG_DIR", dir);
        prev
    }

    fn restore_claude_config_dir(prev: Option<std::ffi::OsString>) {
        match prev {
            Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
    }

    #[test]
    fn list_claude_skills_in_reads_the_flat_layout_under_a_claude_category() {
        let claude = tempdir().unwrap();
        write_claude_skill(claude.path(), "pdf", "Extract PDF text.", "body");
        let skills = list_claude_skills_in(claude.path());
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "pdf");
        assert_eq!(skills[0].description, "Extract PDF text.");
        assert_eq!(skills[0].category, "claude");
        // No skills dir → empty, never an error.
        assert!(list_claude_skills_in(tempdir().unwrap().path()).is_empty());
    }

    #[test]
    fn build_skills_prompt_includes_claude_skills_only_when_enabled() {
        let _home = blazer_home_guard(); // empty blazer tree + env serialization
        let claude = tempdir().unwrap();
        write_claude_skill(claude.path(), "claude-only", "Claude skill.", "body");
        let prev = set_claude_config_dir(claude.path());
        let manifest = serde_json::json!({ "memory": {} }).to_string();

        let on = build_skills_prompt_with_options(
            Some(&manifest),
            &SkillDiscoveryOptions {
                claude_code_skills: true,
                ..Default::default()
            },
        );
        let off = build_skills_prompt_with_options(
            Some(&manifest),
            &SkillDiscoveryOptions {
                claude_code_skills: false,
                ..Default::default()
            },
        );
        restore_claude_config_dir(prev);

        assert!(
            on.unwrap().contains("- claude-only — Claude skill."),
            "claude skill must be discoverable when the toggle is on"
        );
        assert!(
            off.is_none(),
            "toggle off → no claude skills (and the guarded blazer tree is empty)"
        );
    }

    /// `SKILL_DESC_MAX` is enforced by `validate_skill_fields`, which only runs
    /// on WRITE. A skill imported from `~/.claude/skills` never passes through
    /// it, so its description reached the index verbatim — and that index is in
    /// the system prompt of EVERY session, used or not. Measured: 43 of 67
    /// installed skills exceed 200 chars (median 231, max 619);
    /// `diagram-design` spends 761 enumerating all 39 diagram types.
    #[test]
    fn an_imported_description_is_truncated_at_index_time() {
        let _home = blazer_home_guard();
        let claude = tempdir().unwrap();
        let long = format!(
            "Draw diagrams. Supports {}and finally the SECRET TAIL.",
            "flowchart sequence class state entity gantt pie journey mindmap ".repeat(20),
        );
        assert!(
            long.chars().count() > SKILL_LISTING_DESC_MAX,
            "the fixture must be oversized"
        );
        write_claude_skill(claude.path(), "diagram-design", &long, "body");
        let prev = set_claude_config_dir(claude.path());
        let manifest = serde_json::json!({ "memory": {} }).to_string();
        let prompt = build_skills_prompt(Some(&manifest)).unwrap();
        restore_claude_config_dir(prev);

        let line = prompt
            .lines()
            .find(|l| l.starts_with("- diagram-design —"))
            .expect("the skill must still be listed");
        let desc = line.split_once(" — ").unwrap().1;
        assert!(
            desc.chars().count() <= SKILL_LISTING_DESC_MAX,
            "{} chars still in every system prompt: {desc}",
            desc.chars().count()
        );
        assert!(desc.ends_with('…'), "a cut must be visible: {desc}");
        assert!(!desc.contains("SECRET TAIL"));
        assert!(
            desc.starts_with("Draw diagrams."),
            "the head is what matters"
        );
    }

    /// The naive fix is `&s[..200]`, and these descriptions carry accented text:
    /// a byte index landing inside a multi-byte character panics and takes the
    /// process down. Same bug already fixed in the server's research summary.
    #[test]
    fn truncating_an_accented_description_is_not_a_panic() {
        let accented = "Diseña diagramas de flujo, secuencia y estado. ".repeat(60);
        assert!(
            accented.len() > accented.chars().count(),
            "must be multi-byte"
        );
        let cut = truncate_skill_description(&accented);
        assert!(cut.chars().count() <= SKILL_LISTING_DESC_MAX);
        assert!(cut.ends_with('…'));
        // Round-trips as valid UTF-8 with no replacement character.
        assert!(!cut.contains('\u{fffd}'));
    }

    #[test]
    fn a_description_within_the_cap_is_left_exactly_alone() {
        let short = "Extract PDF text.";
        assert_eq!(truncate_skill_description(short), short);
        let exact = "x".repeat(SKILL_LISTING_DESC_MAX);
        assert_eq!(truncate_skill_description(&exact), exact);
    }

    /// A hard cut mid-word reads as corruption; back up to the last space.
    #[test]
    fn truncation_prefers_a_word_boundary() {
        let long = format!("{}supercalifragilistic", "palabra ".repeat(140));
        let cut = truncate_skill_description(&long);
        assert!(cut.chars().count() <= SKILL_LISTING_DESC_MAX);
        assert!(
            cut.ends_with("palabra…"),
            "should end on a whole word: {cut}"
        );
    }

    /// No space anywhere near the cut (a URL, a CJK run) → hard cut, still on a
    /// character boundary, still under the cap.
    #[test]
    fn truncation_falls_back_to_a_hard_cut_without_a_word_boundary() {
        let unbroken = "字".repeat(2 * SKILL_LISTING_DESC_MAX);
        let cut = truncate_skill_description(&unbroken);
        assert_eq!(cut.chars().count(), SKILL_LISTING_DESC_MAX);
        assert!(cut.ends_with('…'));
    }

    /// Import truncates; a skill BLAZER writes with an over-long description is
    /// still an error. The cap keeps both roles.
    #[tokio::test]
    async fn writing_an_over_long_description_is_still_rejected() {
        let _home = blazer_home_guard();
        let long = "palabra ".repeat(40);
        assert!(long.chars().count() > SKILL_DESC_MAX);
        let manifest = serde_json::json!({ "memory": {} }).to_string();
        let args = serde_json::json!({
            "name": "verbose",
            "description": long,
            "body": "## Steps\n1. ...",
            "scope": "global",
        });
        let err = skill_write(&args, Some(&manifest)).await.unwrap_err();
        assert!(
            err.to_string().contains("description too long"),
            "got: {err}"
        );
    }

    #[test]
    fn build_skills_prompt_blazer_skill_shadows_claude_on_name_collision() {
        let home = blazer_home_guard();
        let claude = tempdir().unwrap();
        write_claude_skill(claude.path(), "shared", "Claude version.", "body");
        write_skill_at(home.path(), "general", "shared", "Blazer version.", "body").unwrap();
        let prev = set_claude_config_dir(claude.path());
        let manifest = serde_json::json!({ "memory": {} }).to_string();

        let prompt = build_skills_prompt(Some(&manifest)).unwrap();
        restore_claude_config_dir(prev);

        // Import, never shadow: the user's own blazer skill wins the name.
        assert!(prompt.contains("- shared — Blazer version."));
        assert!(!prompt.contains("Claude version."));
    }

    /// A skill like diagram-design is a TREE, not a file: SKILL.md routes, and
    /// the work happens in `references/type-*.md`. A one-level listing showed
    /// the model the word "references" and nothing else, so instructions that
    /// said "consult references/type-flowchart.md" pointed at something it had
    /// no way to open.
    #[tokio::test]
    async fn skill_read_lists_the_whole_tree_and_says_where_it_lives() {
        let _home = blazer_home_guard();
        let claude = tempdir().unwrap();
        write_claude_skill(claude.path(), "diagrams", "Editorial diagrams.", "ROUTER");
        let root = claude.path().join("skills/diagrams");
        std::fs::create_dir_all(root.join("references")).unwrap();
        std::fs::create_dir_all(root.join("assets/examples")).unwrap();
        std::fs::write(root.join("references/type-flowchart.md"), "flow").unwrap();
        std::fs::write(root.join("references/style-guide.md"), "style").unwrap();
        std::fs::write(root.join("assets/examples/one.html"), "<svg/>").unwrap();
        let prev = set_claude_config_dir(claude.path());
        let manifest = serde_json::json!({ "memory": {} }).to_string();

        let out = skill_read(&serde_json::json!({"name": "diagrams"}), Some(&manifest))
            .await
            .unwrap();
        restore_claude_config_dir(prev);
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();

        let files: Vec<&str> = json["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert!(files.contains(&"references/type-flowchart.md"), "{files:?}");
        assert!(files.contains(&"references/style-guide.md"), "{files:?}");
        assert!(files.contains(&"assets/examples/one.html"), "{files:?}");
        assert!(
            !files.iter().any(|f| *f == "references"),
            "a bare directory name tells the model nothing: {files:?}"
        );

        // Relative paths are only useful with something to resolve them
        // against. Built-ins already answered with a location; disk skills
        // dropped it, so the model had to guess where the tree was.
        assert_eq!(
            json["location"].as_str().unwrap(),
            root.join("SKILL.md").to_string_lossy()
        );
    }

    /// The real shape of `diagram-design`: a big pile of worked examples, a
    /// smaller set of reference files, a couple of scripts. The reference
    /// files are the ones SKILL.md routes to, and they sort last.
    #[tokio::test]
    async fn a_crowded_directory_does_not_starve_the_others() {
        let _home = blazer_home_guard();
        let claude = tempdir().unwrap();
        write_claude_skill(claude.path(), "diagrams", "Editorial diagrams.", "ROUTER");
        let root = claude.path().join("skills/diagrams");
        for (sub, count) in [("assets", 155usize), ("references", 53), ("scripts", 3)] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
            for n in 0..count {
                std::fs::write(root.join(sub).join(format!("f{n:04}.md")), "x").unwrap();
            }
        }
        let prev = set_claude_config_dir(claude.path());
        let manifest = serde_json::json!({ "memory": {} }).to_string();

        let out = skill_read(&serde_json::json!({"name": "diagrams"}), Some(&manifest))
            .await
            .unwrap();
        restore_claude_config_dir(prev);
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        let files: Vec<&str> = json["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();

        let counted = |prefix: &str| files.iter().filter(|f| f.starts_with(prefix)).count();
        assert_eq!(files.len(), SKILL_FILE_LIST_MAX);
        assert!(
            counted("references/") >= 40,
            "alphabetical order is not importance order: a flat cut spends the \
             whole budget on assets/ and shows none of the files SKILL.md \
             actually routes to. Got {} references.",
            counted("references/")
        );
        assert_eq!(counted("scripts/"), 3, "a tiny directory fits entirely");
        assert!(
            counted("assets/") > 0,
            "the crowded one is not starved either"
        );
    }

    #[tokio::test]
    async fn a_huge_skill_tree_is_capped_and_says_so() {
        let _home = blazer_home_guard();
        let claude = tempdir().unwrap();
        write_claude_skill(claude.path(), "big", "Many files.", "BODY");
        let examples = claude.path().join("skills/big/assets");
        std::fs::create_dir_all(&examples).unwrap();
        for n in 0..(SKILL_FILE_LIST_MAX + 50) {
            std::fs::write(examples.join(format!("e{n:04}.html")), "x").unwrap();
        }
        let prev = set_claude_config_dir(claude.path());
        let manifest = serde_json::json!({ "memory": {} }).to_string();

        let out = skill_read(&serde_json::json!({"name": "big"}), Some(&manifest))
            .await
            .unwrap();
        restore_claude_config_dir(prev);
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();

        let files = json["files"].as_array().unwrap();
        assert_eq!(files.len(), SKILL_FILE_LIST_MAX);
        assert!(
            json["files_truncated"].as_u64().unwrap() >= 50,
            "the model must know the listing is partial, or it will conclude a \
             file it cannot see does not exist"
        );
    }

    /// The server image ships skills at `/opt/blazer/skills`, outside the
    /// `~/.blazer` volume. They must be visible — and must lose to anything the
    /// user installed, or a deploy would quietly replace someone's own copy.
    #[tokio::test]
    async fn a_bundled_skill_is_visible_and_loses_to_an_installed_one() {
        let home = blazer_home_guard();
        let bundled = tempdir().unwrap();
        write_skill_at(
            bundled.path(),
            "design",
            "diagram-design",
            "Shipped with the image.",
            "BUNDLED BODY",
        )
        .unwrap();
        std::env::set_var("BLAZER_BUNDLED_SKILLS_DIR", bundled.path());
        let manifest = serde_json::json!({ "memory": {} }).to_string();

        // Visible with nothing installed.
        let prompt = build_skills_prompt(Some(&manifest)).expect("index");
        assert!(prompt.contains("diagram-design"), "{prompt}");
        assert!(prompt.contains("Shipped with the image."), "{prompt}");
        let out = skill_read(
            &serde_json::json!({"name": "diagram-design"}),
            Some(&manifest),
        )
        .await
        .unwrap();
        assert!(out.contains("BUNDLED BODY"));

        // The user installs their own. It wins, both in the index and the body.
        write_skill_at(
            home.path(),
            "design",
            "diagram-design",
            "Mine, edited.",
            "MY BODY",
        )
        .unwrap();
        let prompt = build_skills_prompt(Some(&manifest)).expect("index");
        assert!(prompt.contains("Mine, edited."), "{prompt}");
        assert!(
            !prompt.contains("Shipped with the image."),
            "an installed skill must shadow the bundled one: {prompt}"
        );
        let out = skill_read(
            &serde_json::json!({"name": "diagram-design"}),
            Some(&manifest),
        )
        .await
        .unwrap();
        assert!(out.contains("MY BODY"), "{out}");
        assert!(!out.contains("BUNDLED BODY"));

        std::env::remove_var("BLAZER_BUNDLED_SKILLS_DIR");
    }

    #[tokio::test]
    async fn skill_read_falls_back_to_claude_skills_and_never_writes_there() {
        let _home = blazer_home_guard(); // empty blazer tree + env serialization
        let claude = tempdir().unwrap();
        write_claude_skill(claude.path(), "claude-skill", "From claude.", "CLAUDE BODY");
        std::fs::write(claude.path().join("skills/claude-skill/extra.txt"), "aux").unwrap();
        let prev = set_claude_config_dir(claude.path());
        let manifest = serde_json::json!({ "memory": {} }).to_string();
        let args = serde_json::json!({"name": "claude-skill"});

        let out = skill_read(&args, Some(&manifest)).await.unwrap();
        restore_claude_config_dir(prev);

        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(json["skill"], "claude-skill");
        assert!(json["body"].as_str().unwrap().contains("CLAUDE BODY"));
        assert_eq!(json["files"], serde_json::json!(["extra.txt"]));

        // READ-ONLY guarantee: reading a Claude skill must not create blazer
        // artifacts (SKILLS.md index, stats.json) inside the Claude tree.
        assert!(!claude.path().join("SKILLS.md").exists());
        assert!(!claude
            .path()
            .join("skills/claude-skill/stats.json")
            .exists());
    }

    #[tokio::test]
    async fn skill_read_skips_the_claude_fallback_when_disabled() {
        let _home = blazer_home_guard();
        let claude = tempdir().unwrap();
        write_claude_skill(claude.path(), "claude-skill", "From claude.", "CLAUDE BODY");
        let prev = set_claude_config_dir(claude.path());
        let manifest = serde_json::json!({ "memory": {} }).to_string();
        let args = serde_json::json!({"name": "claude-skill"});

        let result = skill_read_with_options(
            &args,
            Some(&manifest),
            &SkillDiscoveryOptions {
                claude_code_skills: false,
                ..Default::default()
            },
        )
        .await;
        restore_claude_config_dir(prev);

        assert!(
            result.is_err(),
            "toggle off → claude skill must not resolve"
        );
    }

    // =========================================================================
    // Built-in customize-blazer skill
    // =========================================================================

    fn builtin_opts(builtin_customize: bool) -> SkillDiscoveryOptions {
        SkillDiscoveryOptions {
            claude_code_skills: false,
            builtin_customize,
            swarm_tools: false,
        }
    }

    #[test]
    fn builtin_skill_description_has_explicit_negative_scoping() {
        // The scoping is the vaccine: without an explicit "Do NOT use", the
        // model pulls this skill into general coding conversations.
        assert!(CUSTOMIZE_BLAZER_SKILL_DESCRIPTION.contains("Do NOT use"));
        assert!(CUSTOMIZE_BLAZER_SKILL_DESCRIPTION.contains("Use ONLY"));
    }

    #[test]
    fn build_skills_prompt_lists_the_builtin_only_when_enabled() {
        let _home = blazer_home_guard(); // empty blazer tree
        let manifest = serde_json::json!({ "memory": {} }).to_string();

        let on = build_skills_prompt_with_options(Some(&manifest), &builtin_opts(true)).unwrap();
        assert!(on.contains(&format!("- {CUSTOMIZE_BLAZER_SKILL_NAME} — ")));
        assert!(on.contains("Do NOT use"));

        let off = build_skills_prompt_with_options(Some(&manifest), &builtin_opts(false));
        assert!(off.is_none(), "flag off → no built-in, no prompt");
    }

    #[test]
    fn disk_skill_shadows_the_builtin_on_name_collision() {
        let home = blazer_home_guard();
        write_skill_at(
            home.path(),
            "general",
            CUSTOMIZE_BLAZER_SKILL_NAME,
            "User override.",
            "user body",
        )
        .unwrap();
        let manifest = serde_json::json!({ "memory": {} }).to_string();

        // The built-in registers BEFORE disk discovery, so the user's own
        // skill wins the name without a recompile.
        let prompt =
            build_skills_prompt_with_options(Some(&manifest), &builtin_opts(true)).unwrap();
        assert!(prompt.contains(&format!("- {CUSTOMIZE_BLAZER_SKILL_NAME} — User override.")));
        assert!(!prompt.contains("Do NOT use"));
    }

    #[tokio::test]
    async fn skill_read_returns_the_builtin_body_with_builtin_location() {
        let _home = blazer_home_guard(); // empty blazer tree
        let manifest = serde_json::json!({ "memory": {} }).to_string();
        let args = serde_json::json!({"name": CUSTOMIZE_BLAZER_SKILL_NAME});

        let out = skill_read_with_options(&args, Some(&manifest), &builtin_opts(true))
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(json["skill"], CUSTOMIZE_BLAZER_SKILL_NAME);
        assert_eq!(json["location"], BUILTIN_SKILL_LOCATION);
        assert_eq!(json["files"], serde_json::json!([]));
        let body = json["body"].as_str().unwrap();
        // Frontmatter stripped, real content present.
        assert!(!body.starts_with("---"));
        assert!(body.contains("blazer-server.toml"));

        // Flag off → the built-in does not resolve.
        let missing = skill_read_with_options(&args, Some(&manifest), &builtin_opts(false)).await;
        assert!(missing.is_err());
    }

    #[tokio::test]
    async fn skill_read_prefers_a_disk_override_over_the_builtin() {
        let home = blazer_home_guard();
        write_skill_at(
            home.path(),
            "general",
            CUSTOMIZE_BLAZER_SKILL_NAME,
            "User override.",
            "USER DISK BODY",
        )
        .unwrap();
        let manifest = serde_json::json!({ "memory": {} }).to_string();
        let args = serde_json::json!({"name": CUSTOMIZE_BLAZER_SKILL_NAME});

        let out = skill_read_with_options(&args, Some(&manifest), &builtin_opts(true))
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(json["body"].as_str().unwrap().contains("USER DISK BODY"));
        // A disk read must never report itself as built-in. This used to be
        // asserted as "there is no location at all", which held only because
        // disk skills carried none — a proxy for the real claim, not the claim.
        // Now that every read says where it came from, the claim can be made
        // directly.
        let location = json["location"]
            .as_str()
            .expect("a disk skill says where it lives");
        assert_ne!(location, BUILTIN_SKILL_LOCATION);
        assert!(location.ends_with("SKILL.md"), "{location}");
    }
}
