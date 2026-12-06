//! The correction a model taught us, for the times it says nothing.
//!
//! A provider that reports `usage` is the authority and stays the authority:
//! its number is what was spent, not a guess about it. The problem is the
//! other kind of turn — a provider with no `usage`, no `/tokenize` and no
//! vocabulary on disk — where Blazer falls back to `bytes / 4`-ish arithmetic
//! that, measured live on 2026-11-30, read **1.7× low on the same prompt**
//! (lote 99, §1).
//!
//! But those same providers do report `usage` sometimes. Every time they do,
//! two figures exist for one request: what the estimator said before the call
//! and what the provider counted after it. Their ratio is the model's own bias,
//! and it is worth keeping:
//!
//! > if the estimate said 10k and the provider said 17k, this model counts
//! > ×1.7 what Blazer's estimator counts, and the next sealed turn is corrected
//! > by that.
//!
//! Kept in `~/.blazer/token_factors.json`, one entry per model, and read at
//! `/status`. Nothing leaves the machine, nothing is sent anywhere: the ratio
//! is arithmetic over two numbers Blazer already had.
//!
//! The rule is the sum, not the average of ratios: a long prompt says more
//! about the bias than a short one, and a sum weights them by size for free.
//! Old evidence is forgotten by halving once the count reaches
//! [`MAX_SAMPLES`], so a model that changes its tokenizer (a version bump) does
//! not carry yesterday's bias forever.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A prompt shorter than this teaches nothing: the ratio of a 40-token
/// question is dominated by the four tokens of the reply's role markers.
const MIN_ESTIMATE_TOKENS: u64 = 500;

/// Below and above these, the ratio is a measurement error (a truncated
/// stream that reported a partial count) rather than a bias, and publishing it
/// would make `/status` wrong in the name of being exact.
const MIN_FACTOR: f64 = 0.5;
const MAX_FACTOR: f64 = 3.0;

/// How many samples one model keeps before it starts forgetting. Ten turns is
/// plenty to see a bias and little enough to follow a change.
const MAX_SAMPLES: u32 = 20;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Sample {
    /// What the estimator said, summed over the samples taken.
    estimate: u64,
    /// What the provider counted for those same requests.
    real: u64,
    samples: u32,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct Book {
    #[serde(default)]
    models: BTreeMap<String, Sample>,
}

/// Where the learned ratios live: beside the rest of this install's state, so
/// a test build (which gets a directory of its own, `machine_guard`) never
/// reads or writes the person's file.
pub(crate) fn path() -> PathBuf {
    blazer_common::machine_guard::blazer_dir().join("token_factors.json")
}

/// Learn from one request whose real count the provider did report.
///
/// Silent about small prompts and about nonsense: this is called on the turn
/// path, and a bookkeeping error must never be something the person sees.
pub(crate) fn record(on_disk: &Path, model: &str, estimate: u64, real: u64) {
    let model = model.trim();
    if model.is_empty() || real == 0 || estimate < MIN_ESTIMATE_TOKENS {
        return;
    }
    let mut book = read(on_disk);
    let entry = book.models.entry(model.to_string()).or_default();
    if entry.samples >= MAX_SAMPLES {
        // Halve, then add: the new sample weighs the same as the old ones
        // together, which is what "forget the oldest" means without keeping
        // every sample around.
        entry.estimate /= 2;
        entry.real /= 2;
        entry.samples /= 2;
    }
    entry.estimate += estimate;
    entry.real += real;
    entry.samples += 1;
    let _ = write(on_disk, &book);
}

/// The factor this model's own reports taught, if there is one to trust.
pub(crate) fn factor(on_disk: &Path, model: &str) -> Option<f64> {
    let book = read(on_disk);
    factor_in(&book, model)
}

/// [`factor`] over an already-parsed book, so a caller that needs several
/// models in one paint reads the file once.
fn factor_in(book: &Book, model: &str) -> Option<f64> {
    let sample = book.models.get(model.trim())?;
    if sample.estimate == 0 || sample.real == 0 {
        return None;
    }
    let ratio = sample.real as f64 / sample.estimate as f64;
    Some(ratio.clamp(MIN_FACTOR, MAX_FACTOR))
}

/// The estimate, corrected by what the model taught. No factor is the same
/// estimate that was always published — this function never invents one.
pub(crate) fn corrected(estimate: u64, factor: Option<f64>) -> u64 {
    match factor {
        Some(factor) => (estimate as f64 * factor).round() as u64,
        None => estimate,
    }
}

fn read(on_disk: &Path) -> Book {
    std::fs::read_to_string(on_disk)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write(on_disk: &Path, book: &Book) -> std::result::Result<(), String> {
    if let Some(parent) = on_disk.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let rendered = serde_json::to_string_pretty(book).map_err(|error| error.to_string())?;
    // Atomic: a crash mid-write must not leave a half a file behind that the
    // next read treats as "no factors at all".
    let temporary = on_disk.with_extension("json.tmp");
    std::fs::write(&temporary, rendered).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, on_disk).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example the lot was written from: the estimate said 10k, the
    /// provider said 17k, so this model counts ×1.7.
    #[test]
    fn one_honest_report_teaches_the_ratio() {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = dir.path().join("token_factors.json");

        assert_eq!(factor(&on_disk, "deepseek-v4.1-flash"), None);
        record(&on_disk, "deepseek-v4.1-flash", 10_000, 17_000);

        let learned = factor(&on_disk, "deepseek-v4.1-flash").expect("it learned");
        assert!((learned - 1.7).abs() < 1e-9, "{learned}");
        assert_eq!(
            corrected(10_000, Some(learned)),
            17_000,
            "the correction is what the provider would have counted"
        );
    }

    /// A ratio belongs to one model: another model's vocabulary is another
    /// bias, and borrowing one would be a new guess in a measured font.
    #[test]
    fn one_model_teaches_nothing_about_another() {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = dir.path().join("token_factors.json");
        record(&on_disk, "deepseek-v4.1-flash", 10_000, 17_000);
        assert_eq!(factor(&on_disk, "glm-5.3-flash"), None);
        assert_eq!(corrected(9_000, None), 9_000);
    }

    /// Two reports weigh by their size, not by their count: the long turn is
    /// the one that says how this model splits a long prompt.
    #[test]
    fn the_sum_decides_not_the_number_of_turns() {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = dir.path().join("token_factors.json");
        record(&on_disk, "qwen4-35b", 10_000, 17_000);
        record(&on_disk, "qwen4-35b", 100_000, 100_000);
        let learned = factor(&on_disk, "qwen4-35b").unwrap();
        // 117_000 / 110_000, not (1.7 + 1.0) / 2.
        assert!((learned - 117_000.0 / 110_000.0).abs() < 1e-9, "{learned}");
    }

    /// A short prompt is noise: the role markers and the four fixed tokens
    /// around it are most of the figure.
    #[test]
    fn a_prompt_too_short_to_say_anything_teaches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = dir.path().join("token_factors.json");
        record(&on_disk, "qwen4-35b", 40, 90);
        assert_eq!(factor(&on_disk, "qwen4-35b"), None);
        // A provider that reported zero tokens reported nothing.
        record(&on_disk, "qwen4-35b", 10_000, 0);
        assert_eq!(factor(&on_disk, "qwen4-35b"), None);
    }

    /// A truncated stream that reports a fraction is not a bias. The clamp is
    /// what keeps one bad call from publishing a wrong figure in every
    /// `/status` of the session.
    #[test]
    fn a_ratio_outside_reason_is_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = dir.path().join("token_factors.json");
        record(&on_disk, "wild", 10_000, 40_000);
        assert_eq!(factor(&on_disk, "wild"), Some(MAX_FACTOR));
        record(&on_disk, "tiny", 10_000, 1_000);
        assert_eq!(factor(&on_disk, "tiny"), Some(MIN_FACTOR));
    }

    /// Old evidence is forgotten by halving once the book is full, so a model
    /// whose tokenizer changed does not keep yesterday's bias forever.
    #[test]
    fn a_full_book_forgets_the_oldest_turns() {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = dir.path().join("token_factors.json");
        for _ in 0..MAX_SAMPLES {
            record(&on_disk, "qwen4-35b", 10_000, 20_000);
        }
        assert_eq!(factor(&on_disk, "qwen4-35b"), Some(2.0));
        // Twenty more honest turns at 1.0: the twenty old double-counts are
        // halved once and then outweighed.
        for _ in 0..MAX_SAMPLES {
            record(&on_disk, "qwen4-35b", 10_000, 10_000);
        }
        let learned = factor(&on_disk, "qwen4-35b").unwrap();
        assert!(learned < 1.4, "the old bias must fade: {learned}");
    }

    /// A file somebody edited by hand, or a half-written one, is no factor at
    /// all — never a panic on the `/status` path.
    #[test]
    fn a_broken_file_is_no_factor() {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = dir.path().join("token_factors.json");
        std::fs::write(&on_disk, "{not json").unwrap();
        assert_eq!(factor(&on_disk, "qwen4-35b"), None);
        // And writing again repairs it instead of refusing forever.
        record(&on_disk, "qwen4-35b", 10_000, 17_000);
        assert!(factor(&on_disk, "qwen4-35b").is_some());
    }
}
