use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};

/// Result of computing a diff between two texts
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiffResult {
    pub hunks: Vec<DiffHunk>,
}

/// A single hunk of changes
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiffHunk {
    pub old_start: usize,
    pub new_start: usize,
    pub changes: Vec<DiffChange>,
}

/// A single change within a hunk
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DiffChange {
    Equal(String),
    Insert(String),
    Delete(String),
}

/// Number of unchanged context lines kept around each change in a hunk.
const DIFF_CONTEXT_RADIUS: usize = 3;

/// Compute a unified diff between old and new text.
///
/// Uses `similar`'s grouped ops so each hunk carries proper context BOTH above
/// and below the change, and non-contiguous changes (e.g. a multi-edit touching
/// lines 10-20 and 100-102) land in separate hunks instead of being merged.
pub fn compute_diff(old: &str, new: &str) -> DiffResult {
    let diff = TextDiff::from_lines(old, new);
    let mut hunks = Vec::new();

    for group in diff.grouped_ops(DIFF_CONTEXT_RADIUS) {
        let Some(first) = group.first() else { continue };
        // similar ranges are 0-based; unified diffs are 1-based.
        let old_start = first.old_range().start + 1;
        let new_start = first.new_range().start + 1;

        let mut changes = Vec::new();
        for op in &group {
            for change in diff.iter_changes(op) {
                let line = change.value().to_string();
                match change.tag() {
                    ChangeTag::Equal => changes.push(DiffChange::Equal(line)),
                    ChangeTag::Delete => changes.push(DiffChange::Delete(line)),
                    ChangeTag::Insert => changes.push(DiffChange::Insert(line)),
                }
            }
        }

        hunks.push(DiffHunk {
            old_start,
            new_start,
            changes,
        });
    }

    DiffResult { hunks }
}

/// Format a diff result as a unified diff string
pub fn format_unified_diff(result: &DiffResult, old_path: &str, new_path: &str) -> String {
    let mut output = String::new();

    output.push_str(&format!("--- {}\n", old_path));
    output.push_str(&format!("+++ {}\n", new_path));

    for hunk in &result.hunks {
        let old_count = hunk
            .changes
            .iter()
            .filter(|c| matches!(c, DiffChange::Equal(_) | DiffChange::Delete(_)))
            .count();
        let new_count = hunk
            .changes
            .iter()
            .filter(|c| matches!(c, DiffChange::Equal(_) | DiffChange::Insert(_)))
            .count();

        output.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            hunk.old_start, old_count, hunk.new_start, new_count
        ));

        for change in &hunk.changes {
            match change {
                DiffChange::Equal(line) => {
                    output.push_str(&format!(" {}", line));
                }
                DiffChange::Insert(line) => {
                    output.push_str(&format!("+{}", line));
                }
                DiffChange::Delete(line) => {
                    output.push_str(&format!("-{}", line));
                }
            }
        }
    }

    output
}

/// Check if two strings are different
pub fn has_changes(old: &str, new: &str) -> bool {
    old != new
}

/// Get a summary of changes (number of insertions and deletions)
pub fn diff_stats(result: &DiffResult) -> DiffStats {
    let mut insertions = 0usize;
    let mut deletions = 0usize;

    for hunk in &result.hunks {
        for change in &hunk.changes {
            match change {
                DiffChange::Insert(_) => insertions += 1,
                DiffChange::Delete(_) => deletions += 1,
                _ => {}
            }
        }
    }

    DiffStats {
        insertions,
        deletions,
    }
}

/// Statistics about a diff
#[derive(Clone, Debug)]
pub struct DiffStats {
    pub insertions: usize,
    pub deletions: usize,
}

impl DiffStats {
    pub fn total_changes(&self) -> usize {
        self.insertions + self.deletions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_diff_simple() {
        let old = "line1\nline2\nline3";
        let new = "line1\nmodified\nline3";

        let result = compute_diff(old, new);
        assert!(!result.hunks.is_empty());

        let stats = diff_stats(&result);
        assert!(stats.deletions > 0 || stats.insertions > 0);
    }

    #[test]
    fn test_leading_context_is_included() {
        // A change in the middle should carry context lines ABOVE it, not just below.
        let old = "a\nb\nc\nTARGET\ne\nf\ng\n";
        let new = "a\nb\nc\nCHANGED\ne\nf\ng\n";
        let result = compute_diff(old, new);
        assert_eq!(result.hunks.len(), 1);
        let changes = &result.hunks[0].changes;
        // The line immediately before the change must appear as context.
        let has_leading = changes
            .iter()
            .position(|c| matches!(c, DiffChange::Equal(l) if l.trim() == "c"))
            .zip(
                changes
                    .iter()
                    .position(|c| matches!(c, DiffChange::Delete(_))),
            )
            .map(|(ctx, del)| ctx < del)
            .unwrap_or(false);
        assert!(has_leading, "leading context missing: {changes:?}");
    }

    #[test]
    fn test_non_contiguous_changes_produce_separate_hunks() {
        // Changes far apart (more than 2*context lines) must split into 2 hunks.
        let old = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\nl11\nl12\nl13\nl14\nl15\n";
        let new = "L1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\nl11\nl12\nl13\nl14\nL15\n";
        let result = compute_diff(old, new);
        assert_eq!(result.hunks.len(), 2, "expected 2 hunks: {result:?}");
    }

    #[test]
    fn test_compute_diff_no_changes() {
        let text = "line1\nline2\nline3";

        let result = compute_diff(text, text);
        // When there are no changes, hunks might be empty
        assert!(result.hunks.is_empty() || diff_stats(&result).total_changes() == 0);
    }

    #[test]
    fn test_has_changes() {
        assert!(has_changes("old", "new"));
        assert!(!has_changes("same", "same"));
    }

    #[test]
    fn test_format_unified_diff() {
        let old = "line1\nline2\n";
        let new = "line1\nmodified\n";

        let result = compute_diff(old, new);
        let formatted = format_unified_diff(&result, "old.txt", "new.txt");

        assert!(formatted.contains("--- old.txt"));
        assert!(formatted.contains("+++ new.txt"));
        assert!(formatted.contains("@@"));
    }
}
