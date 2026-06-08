use std::path::Path;
use anyhow::Result;
use crate::tools::skills::{regenerate_index, SkillStats};

/// Audit the skill library rooted at `base` (i.e. `~/.blazer` or a workspace base dir).
///
/// v1 audit is **deterministic prune-only**: skills that have been used ≥ 5 times but
/// have a success rate below 25% are archived (moved to `<base>/skills/.archive/`).
/// The index is regenerated after pruning.
///
/// Returns the number of pruned skills.
///
/// The `provider` parameter is reserved for a future v2 LLM-assisted merge/polish pass;
/// v1 ignores it entirely so no dummy provider is needed.
pub async fn audit_skills(base: &Path) -> Result<usize> {
    let skills_root = base.join("skills");
    let mut pruned = 0usize;

    let cats = match std::fs::read_dir(&skills_root) {
        Ok(c) => c,
        Err(_) => return Ok(0), // no skills dir yet — nothing to do
    };

    for cat in cats.flatten() {
        let cat_path = cat.path();
        if !cat_path.is_dir() {
            continue;
        }
        // Skip the archive dir itself
        if cat.file_name() == ".archive" {
            continue;
        }

        for n in std::fs::read_dir(&cat_path).into_iter().flatten().flatten() {
            let skill_dir = n.path();
            if !skill_dir.is_dir() {
                continue;
            }

            let stats: SkillStats = std::fs::read_to_string(skill_dir.join("stats.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();

            // Prune rule: used ≥ 5 times and success rate < 25%
            let failing = stats.uses >= 5
                && (stats.successes as f64) / (stats.uses as f64) < 0.25;

            if failing {
                let archive = skills_root.join(".archive");
                std::fs::create_dir_all(&archive)?;
                let dest = archive.join(n.file_name());
                // Best-effort rename; ignore errors (race conditions, cross-device, etc.)
                if let Err(e) = std::fs::rename(&skill_dir, &dest) {
                    tracing::warn!(
                        skill = ?n.file_name(),
                        error = %e,
                        "skills audit: failed to archive failing skill"
                    );
                } else {
                    pruned += 1;
                    tracing::info!(
                        skill = ?n.file_name(),
                        uses = stats.uses,
                        successes = stats.successes,
                        "skills audit: archived failing skill"
                    );
                }
            }
        }
    }

    // Regenerate SKILLS.md to reflect any pruned entries
    regenerate_index(base)?;

    Ok(pruned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::skills::{write_skill_at, bump_stats_at};

    #[tokio::test]
    async fn prunes_a_consistently_failing_skill() {
        let dir = tempfile::tempdir().unwrap();
        write_skill_at(dir.path(), "general", "bad", "Bad skill.", "body").unwrap();
        // 6 failures, 0 successes → rate = 0% < 25%
        for _ in 0..6 {
            bump_stats_at(dir.path(), "bad", false).unwrap();
        }
        let pruned = audit_skills(dir.path()).await.unwrap();
        assert_eq!(pruned, 1);
        assert!(
            !dir.path().join("skills/general/bad").exists(),
            "skill dir should have been archived"
        );
        assert!(
            dir.path().join("skills/.archive/bad").exists(),
            "skill should appear in .archive"
        );
    }

    #[tokio::test]
    async fn does_not_prune_successful_skill() {
        let dir = tempfile::tempdir().unwrap();
        write_skill_at(dir.path(), "general", "good", "Good skill.", "body").unwrap();
        // 6 successes, 0 failures → rate = 100%
        for _ in 0..6 {
            bump_stats_at(dir.path(), "good", true).unwrap();
        }
        let pruned = audit_skills(dir.path()).await.unwrap();
        assert_eq!(pruned, 0);
        assert!(dir.path().join("skills/general/good").exists());
    }

    #[tokio::test]
    async fn does_not_prune_skill_with_fewer_than_5_uses() {
        let dir = tempfile::tempdir().unwrap();
        write_skill_at(dir.path(), "general", "new", "New skill.", "body").unwrap();
        // 4 failures — not enough uses to prune
        for _ in 0..4 {
            bump_stats_at(dir.path(), "new", false).unwrap();
        }
        let pruned = audit_skills(dir.path()).await.unwrap();
        assert_eq!(pruned, 0);
        assert!(dir.path().join("skills/general/new").exists());
    }

    #[tokio::test]
    async fn handles_empty_skills_dir_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        // No skills dir at all
        let pruned = audit_skills(dir.path()).await.unwrap();
        assert_eq!(pruned, 0);
    }
}
