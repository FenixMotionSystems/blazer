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
        if let Ok(base) = resolve_scope_dir(scope, manifest) {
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
    let base = resolve_scope_dir(&scope_of(args), manifest)?;
    regenerate_index(&base)?;
    Ok(std::fs::read_to_string(base.join("SKILLS.md"))
        .unwrap_or_else(|_| "# SKILLS.md — available skills\n\n(none)\n".into()))
}

pub async fn skill_read(args: &Value, manifest: Option<&str>) -> Result<String> {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("skill_read requires 'name'"))?;

    // Resolve scope: if explicit scope is provided, use it.
    // If not, search workspace first, then global.
    let base = if let Some(s) = args.get("scope").and_then(|v| v.as_str()) {
        resolve_scope_dir(s, manifest)?
    } else {
        // Try workspace first, then global
        if let Ok(w_dir) = resolve_scope_dir("workspace", manifest) {
            if find_skill_dir(&w_dir, name).is_some() {
                w_dir
            } else if let Ok(g_dir) = resolve_scope_dir("global", manifest) {
                g_dir
            } else {
                w_dir
            }
        } else {
            resolve_scope_dir("global", manifest)?
        }
    };

    let dir =
        find_skill_dir(&base, name).ok_or_else(|| anyhow::anyhow!("skill '{name}' not found"))?;
    let body = std::fs::read_to_string(dir.join("SKILL.md"))?;
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|f| f != "SKILL.md" && f != "stats.json")
        .collect();
    files.sort();
    // NOTE: this body is agent/teacher-authored → the caller injects it as
    // untrusted `user` content, never system.
    Ok(serde_json::json!({ "skill": name, "body": body, "files": files }).to_string())
}

/// Description must stay a one-liner — don't let it balloon into an essay.
const SKILL_DESC_MAX: usize = 200;
/// A skill is a concise recipe, not a document. Cap the body to keep the store
/// lean and reject weak-model output that dumps a whole transcript as a "skill".
const SKILL_BODY_MAX: usize = 8000;

/// Lowercase kebab-case slug: alphanumerics kept, everything else collapses to a
/// single `-`. Also keeps `name`/`category` safe as path segments (no traversal).
fn slugify(input: &str) -> String {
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

/// Validate + normalize skill fields before persisting. Rejects template
/// placeholders, empty fields and over-long content so a weak model can't flood
/// the store with junk or turn a "one line" description into 200 lines. Returns
/// the normalized `(name_slug, description)`.
fn validate_skill_fields(name: &str, description: &str, body: &str) -> Result<(String, String)> {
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
    let base = resolve_scope_dir(&scope_of(args), manifest)?;
    let dir = write_skill_at(&base, &category, &name, &description, body)?;
    Ok(format!(
        "Saved skill '{name}' at {} and updated SKILLS.md",
        dir.display()
    ))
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
        resolve_scope_dir(s, manifest)?
    } else {
        // Try workspace first, then global
        if let Ok(w_dir) = resolve_scope_dir("workspace", manifest) {
            if find_skill_dir(&w_dir, name).is_some() {
                w_dir
            } else if let Ok(g_dir) = resolve_scope_dir("global", manifest) {
                g_dir
            } else {
                w_dir
            }
        } else {
            resolve_scope_dir("global", manifest)?
        }
    };

    refine_skill_at(&base, name, note)?;
    Ok(format!("Refined skill '{name}'"))
}

/// Helper to read all skills from a scope directory without parsing the full index file.
fn read_skills_from_dir(base: &Path) -> Result<Vec<(String, String)>> {
    let skills_root = base.join("skills");
    let mut results = Vec::new();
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
                            results.push((name, desc));
                        }
                    }
                }
            }
        }
    }
    Ok(results)
}

/// Builds the unified skills prompt by reading and merging skills from both the global
/// and workspace scopes. A workspace skill shadows a global skill with the same name.
pub fn build_skills_prompt(manifest: Option<&str>) -> Option<String> {
    let global_dir = resolve_scope_dir("global", manifest).ok();
    let workspace_dir = resolve_scope_dir("workspace", manifest).ok();

    if global_dir.is_none() && workspace_dir.is_none() {
        return None;
    }

    let mut skills_map = std::collections::BTreeMap::new();

    if let Some(ref g_dir) = global_dir {
        let _ = regenerate_index(g_dir);
        if let Ok(skills) = read_skills_from_dir(g_dir) {
            for (name, desc) in skills {
                skills_map.insert(name, desc);
            }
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

    if skills_map.is_empty() {
        return None;
    }

    let mut lines = vec![
        "# Available skills".to_string(),
        "Call skill_read to load one before using it.".to_string(),
        "".to_string(),
    ];
    for (name, desc) in skills_map {
        lines.push(format!("- {} — {}", name, desc));
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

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
        let dir = tempdir().unwrap();
        // Write skill using "global" scope dir directly
        write_skill_at(dir.path(), "general", "x", "X skill.", "body").unwrap();
        // Build a fake manifest pointing global base to our temp dir
        let manifest = serde_json::json!({ "memory": { "global": dir.path() } }).to_string();
        bump_skill_stats(Some(&manifest), "x", true).unwrap();
        let s: SkillStats = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("skills/general/x/stats.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(s.successes, 1);
        assert_eq!(s.uses, 1);
    }

    #[test]
    fn bump_skill_stats_noop_for_unknown_skill() {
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
        let dir = tempdir().unwrap();
        let manifest = serde_json::json!({ "memory": { "global": dir.path() } }).to_string();
        assert!(build_skills_prompt(Some(&manifest)).is_none());
    }

    #[test]
    fn build_skills_prompt_lists_a_global_skill() {
        let dir = tempdir().unwrap();
        write_skill_at(dir.path(), "general", "x", "X skill.", "body").unwrap();
        let manifest = serde_json::json!({ "memory": { "global": dir.path() } }).to_string();

        let prompt = build_skills_prompt(Some(&manifest)).unwrap();
        assert!(prompt.starts_with("# Available skills"));
        assert!(prompt.contains("- x — X skill."));
    }

    #[test]
    fn build_skills_prompt_merges_global_and_workspace_skills() {
        let global = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        write_skill_at(global.path(), "general", "from-global", "Global skill.", "body").unwrap();
        write_skill_at(workspace.path(), "general", "from-workspace", "Workspace skill.", "body").unwrap();
        let manifest = serde_json::json!({
            "memory": { "global": global.path(), "workspace": workspace.path() }
        })
        .to_string();

        let prompt = build_skills_prompt(Some(&manifest)).unwrap();
        assert!(prompt.contains("- from-global — Global skill."));
        assert!(prompt.contains("- from-workspace — Workspace skill."));
    }

    #[test]
    fn build_skills_prompt_workspace_shadows_global_on_name_collision() {
        let global = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        write_skill_at(global.path(), "general", "shared", "Global version.", "body").unwrap();
        write_skill_at(workspace.path(), "general", "shared", "Workspace version.", "body").unwrap();
        let manifest = serde_json::json!({
            "memory": { "global": global.path(), "workspace": workspace.path() }
        })
        .to_string();

        let prompt = build_skills_prompt(Some(&manifest)).unwrap();
        assert!(prompt.contains("- shared — Workspace version."));
        assert!(!prompt.contains("Global version."));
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
}
