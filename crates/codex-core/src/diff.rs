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

/// Compute a unified diff between old and new text
pub fn compute_diff(old: &str, new: &str) -> DiffResult {
    let diff = TextDiff::from_lines(old, new);
    let mut hunks = Vec::new();

    let mut current_hunk: Option<DiffHunk> = None;
    let mut old_line = 1usize;
    let mut new_line = 1usize;
    let mut hunk_old_start = 0usize;
    let mut hunk_new_start = 0usize;

    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Equal => {
                let line = change.value().to_string();

                // If we have a current hunk and this is the end of changes, finalize it
                if let Some(ref mut hunk) = current_hunk {
                    // Add context lines after changes
                    if hunk.changes.len() < 6 || hunk.changes.len() > 3 {
                        hunk.changes.push(DiffChange::Equal(line.clone()));
                    }

                    // Check if we should finalize this hunk (context limit reached)
                    if hunk.changes.len() >= 6 {
                        if let Some(h) = current_hunk.take() {
                            hunks.push(h);
                        }
                    }
                }

                old_line += 1;
                new_line += 1;
            }
            ChangeTag::Delete => {
                let line = change.value().to_string();

                if current_hunk.is_none() {
                    hunk_old_start = old_line.saturating_sub(3);
                    hunk_new_start = new_line.saturating_sub(3);
                    current_hunk = Some(DiffHunk {
                        old_start: hunk_old_start,
                        new_start: hunk_new_start,
                        changes: Vec::new(),
                    });

                    // Add context lines before the change
                    // This is simplified - in production you'd want proper context handling
                }

                if let Some(ref mut hunk) = current_hunk {
                    hunk.changes.push(DiffChange::Delete(line));
                }

                old_line += 1;
            }
            ChangeTag::Insert => {
                let line = change.value().to_string();

                if current_hunk.is_none() {
                    hunk_old_start = old_line.saturating_sub(3);
                    hunk_new_start = new_line.saturating_sub(3);
                    current_hunk = Some(DiffHunk {
                        old_start: hunk_old_start,
                        new_start: hunk_new_start,
                        changes: Vec::new(),
                    });
                }

                if let Some(ref mut hunk) = current_hunk {
                    hunk.changes.push(DiffChange::Insert(line));
                }

                new_line += 1;
            }
        }
    }

    // Don't forget the last hunk
    if let Some(hunk) = current_hunk {
        hunks.push(hunk);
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
