/// Shared activity-indicator primitives for compaction and future tool-progress.

const FRAMES: &[char] = &['⣾', '⣽', '⣻', '⢿', '⡿', '⣟', '⣯', '⣷'];

/// Return the spinner character for the given tick (wraps every 8).
pub fn frame_for(tick: u64) -> char {
    FRAMES[tick as usize % FRAMES.len()]
}

/// Build a single-line activity string: `⣾ compactando…  (2s)`
pub fn activity_line(label: &str, tick: u64, elapsed_secs: u64) -> String {
    format!("{} {}…  ({}s)", frame_for(tick), label, elapsed_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_cycle_and_line_includes_label() {
        assert_eq!(frame_for(0), FRAMES[0]);
        assert_eq!(frame_for(8), FRAMES[0]); // wraps
        assert_eq!(frame_for(3), FRAMES[3]);
        let line = activity_line("compactando", 3, 2);
        assert!(line.contains("compactando") && line.contains("2s"));
    }
}
