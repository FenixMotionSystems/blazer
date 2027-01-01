//! Prices a provider itself told us, kept on disk (`~/.blazer/prices.json`).
//!
//! models.dev knows most providers but not the specialised ones that appear
//! every week, and a catalogue price can be stale. `/probe` asks the provider
//! (a LiteLLM price table, say) and writes the answer here; `cost_for_model`
//! looks here **before** the catalogue, so what the ledger stamps on a call is
//! what the provider says it charges.
//!
//! Shape: `{ "<provider>": { "<model>": { input, output, cache_read, cache_write } } }`,
//! dollars per million tokens, like models.dev.

use crate::cost::ModelCost;
use crate::tx;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PriceBook {
    providers: BTreeMap<String, BTreeMap<String, ModelCost>>,
}

/// `vendor/Model-Name` → `model-name`: the same tolerance the catalogue lookup
/// applies, because providers disagree about prefixes and case.
fn bare(id: &str) -> String {
    id.trim().rsplit('/').next().unwrap_or(id).to_lowercase()
}

impl PriceBook {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        // Write beside, then rename: a crash mid-write must not leave a torn
        // price file that silently zeroes every later lookup.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(tmp, path)
    }

    pub fn set(&mut self, provider: &str, model: &str, cost: ModelCost) {
        self.providers
            .entry(provider.trim().to_lowercase())
            .or_default()
            .insert(model.trim().to_string(), cost);
    }

    pub fn get(&self, provider: &str, model: &str) -> Option<ModelCost> {
        let models = self.providers.get(&provider.trim().to_lowercase())?;
        if let Some(cost) = models.get(model.trim()) {
            return Some(*cost);
        }
        let wanted = bare(model);
        models
            .iter()
            .find_map(|(known, cost)| (bare(known) == wanted).then_some(*cost))
    }

    pub fn len(&self) -> usize {
        self.providers.values().map(BTreeMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Forget everything recorded for one provider (`/probe olvidar`).
    pub fn forget(&mut self, provider: &str) -> usize {
        self.providers
            .remove(&provider.trim().to_lowercase())
            .map_or(0, |models| models.len())
    }
}

/// `$BLAZER_PRICE_BOOK`, else `~/.blazer/prices.json`.
pub fn default_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("BLAZER_PRICE_BOOK") {
        if !path.trim().is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    Some(crate::machine_guard::blazer_dir().join("prices.json"))
}

/// The recorded price of `(provider, model)`, reading the default file.
pub fn lookup(provider: &str, model: &str) -> Option<ModelCost> {
    PriceBook::load(&default_path()?).get(provider, model)
}

// ── Keeping the book current ────────────────────────────────────────────────
//
// A price is not forever: MiMo-V2.6-Pro went from $0.43 to $3.50 and the book
// only changed when somebody pressed «Refrescar» or ran `/probe`, so the ledger
// counted eight times too little and nobody knew. The server (and the TUI in
// direct mode) now re-read each provider's own table from time to time.
//
// Polite by construction: one GET per provider, only when its last read is
// older than the interval, a random head start so a fleet does not arrive at
// once, and after a failure (404, error, nothing useful) no new attempt for a
// day. The when-was-it-read bookkeeping lives beside the book
// (`prices.seen.json`) so the book's own format stays what older versions read.

/// Hours between reads when nothing says otherwise. 0 turns the reading off.
pub const DEFAULT_REFRESH_HOURS: u64 = 6;
/// After a failed read, leave the provider alone this long.
pub const RETRY_AFTER_FAILURE_SECS: u64 = 24 * 3600;

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A random delay in `0..=max_secs`, so servers do not all ask at once.
pub fn jitter_secs(max_secs: u64) -> u64 {
    if max_secs == 0 {
        0
    } else {
        rand::random::<u64>() % (max_secs + 1)
    }
}

/// A model whose published price is no longer the one in the book.
#[derive(Clone, Debug, PartialEq)]
pub struct PriceChange {
    pub provider: String,
    pub model: String,
    pub old: ModelCost,
    pub new: ModelCost,
}

impl PriceChange {
    /// «PrimaLabs / MiMo-V2.6-Pro: $0.43/$0.87 → $3.50/$7.00 por millón»
    pub fn describe(&self) -> String {
        tx!(
            "{} / {}: ${:.2}/${:.2} → ${:.2}/${:.2} per million (input/output)",
            "{} / {}: ${:.2}/${:.2} → ${:.2}/${:.2} por millón (entrada/salida)",
            self.provider,
            self.model,
            self.old.input,
            self.old.output,
            self.new.input,
            self.new.output
        )
    }
}

fn differs(a: f64, b: f64) -> bool {
    (a - b).abs() > 1e-9_f64.max(a.abs().max(b.abs()) * 0.001)
}

impl PriceBook {
    /// File what a provider published and return which of the models already in
    /// the book now cost something different. New models are not «changes».
    /// Old ledger entries are untouched: they were stamped with the price of
    /// their day.
    pub fn merge_published<'a>(
        &mut self,
        provider: &str,
        table: impl IntoIterator<Item = (&'a str, ModelCost)>,
    ) -> Vec<PriceChange> {
        let mut changes = Vec::new();
        for (model, new) in table {
            if let Some(old) = self.get(provider, model) {
                if differs(old.input, new.input)
                    || differs(old.output, new.output)
                    || old
                        .cache_read
                        .zip(new.cache_read)
                        .is_some_and(|(a, b)| differs(a, b))
                {
                    changes.push(PriceChange {
                        provider: provider.to_string(),
                        model: model.to_string(),
                        old,
                        new,
                    });
                }
            }
            self.set(provider, model, new);
        }
        changes
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct ProviderStamp {
    /// Unix seconds of the last successful read.
    #[serde(default)]
    read_at: Option<u64>,
    /// Unix seconds of the last failed one.
    #[serde(default)]
    failed_at: Option<u64>,
    /// When each model's price was last read.
    #[serde(default)]
    models: BTreeMap<String, u64>,
}

/// When each provider's (and each model's) price was last read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReadStamps {
    providers: BTreeMap<String, ProviderStamp>,
}

impl ReadStamps {
    /// `prices.json` → `prices.seen.json`.
    pub fn path_for(book: &Path) -> PathBuf {
        book.with_extension("seen.json")
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(tmp, path)
    }

    /// Is it time to ask this provider again? Not within a day of a failure,
    /// not within `every_secs` of a good read.
    pub fn due(&self, provider: &str, now: u64, every_secs: u64) -> bool {
        let Some(stamp) = self.providers.get(&provider.trim().to_lowercase()) else {
            return true;
        };
        if stamp
            .failed_at
            .is_some_and(|t| now.saturating_sub(t) < RETRY_AFTER_FAILURE_SECS)
        {
            return false;
        }
        stamp
            .read_at
            .is_none_or(|t| now.saturating_sub(t) >= every_secs)
    }

    pub fn mark_read<'a>(
        &mut self,
        provider: &str,
        models: impl IntoIterator<Item = &'a str>,
        now: u64,
    ) {
        let stamp = self
            .providers
            .entry(provider.trim().to_lowercase())
            .or_default();
        stamp.read_at = Some(now);
        stamp.failed_at = None;
        for model in models {
            stamp.models.insert(model.to_string(), now);
        }
    }

    pub fn mark_failed(&mut self, provider: &str, now: u64) {
        self.providers
            .entry(provider.trim().to_lowercase())
            .or_default()
            .failed_at = Some(now);
    }

    pub fn model_read_at(&self, provider: &str, model: &str) -> Option<u64> {
        self.providers
            .get(&provider.trim().to_lowercase())?
            .models
            .get(model)
            .copied()
    }
}

/// What one polite read of a provider's table came to.
#[derive(Debug)]
pub enum PriceRefresh {
    /// Not due (read recently, or failed within the day): no request was made.
    NotDue,
    /// The provider answered nothing useful; it will be left alone for a day.
    Failed(String),
    /// Read and filed. `published` is everything the table said (windows and
    /// flags too); `changes` the models whose price moved.
    Read {
        published: BTreeMap<String, crate::probe::PublishedModel>,
        changes: Vec<PriceChange>,
    },
}

/// One GET at `/v1/model/info` if this provider is due, filed into the book at
/// `book_path` with its read time. Never panics, never retries.
pub async fn refresh_provider_prices(
    book_path: &Path,
    provider_id: &str,
    base_url: &str,
    api_key: &str,
    every_secs: u64,
    now: u64,
) -> PriceRefresh {
    let stamps_path = ReadStamps::path_for(book_path);
    let mut stamps = ReadStamps::load(&stamps_path);
    if !stamps.due(provider_id, now, every_secs) {
        return PriceRefresh::NotDue;
    }
    let outcome = crate::probe::fetch_litellm_details(base_url, Some(api_key)).await;
    let result = match outcome {
        Err(error) => {
            stamps.mark_failed(provider_id, now);
            PriceRefresh::Failed(error)
        }
        Ok(published) => {
            let mut book = PriceBook::load(book_path);
            let priced: Vec<(&str, ModelCost)> = published
                .iter()
                .filter_map(|(name, info)| info.cost.map(|c| (name.as_str(), c)))
                .collect();
            let changes = book.merge_published(provider_id, priced.iter().copied());
            if let Err(error) = book.save(book_path) {
                tracing::warn!("could not save the price book: {error}");
            }
            stamps.mark_read(provider_id, priced.iter().map(|(m, _)| *m), now);
            PriceRefresh::Read { published, changes }
        }
    };
    if let Err(error) = stamps.save(&stamps_path) {
        tracing::warn!("could not save the price read times: {error}");
    }
    for change in match &result {
        PriceRefresh::Read { changes, .. } => changes.as_slice(),
        _ => &[],
    } {
        tracing::warn!("price changed: {}", change.describe());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const COST: ModelCost = ModelCost {
        input: 0.435,
        output: 0.87,
        cache_read: Some(0.0036),
        cache_write: None,
    };

    #[test]
    fn a_recorded_price_is_found_whatever_the_prefix_or_case() {
        let mut book = PriceBook::default();
        book.set("PrimaLabs", "MiMo-V2.6-Pro", COST);
        assert_eq!(book.get("primalabs", "MiMo-V2.6-Pro"), Some(COST));
        assert_eq!(
            book.get("primalabs", "primalabs-ai/mimo-v2.6-pro"),
            Some(COST)
        );
        assert_eq!(book.get("primalabs", "other"), None);
        assert_eq!(
            book.get("someone-else", "MiMo-V2.6-Pro"),
            None,
            "prices never leak across providers"
        );
    }

    #[test]
    fn it_survives_a_round_trip_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("prices.json");
        let mut book = PriceBook::default();
        book.set("prima", "m", COST);
        book.save(&path).unwrap();
        assert_eq!(PriceBook::load(&path), book);
        assert_eq!(PriceBook::load(&path).len(), 1);
    }

    #[test]
    fn a_missing_or_corrupt_file_is_an_empty_book() {
        let dir = tempfile::tempdir().unwrap();
        assert!(PriceBook::load(&dir.path().join("none.json")).is_empty());
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "{ not json").unwrap();
        assert!(PriceBook::load(&bad).is_empty());
    }

    #[test]
    fn forgetting_a_provider_removes_only_its_prices() {
        let mut book = PriceBook::default();
        book.set("a", "m", COST);
        book.set("b", "m", COST);
        assert_eq!(book.forget("A"), 1);
        assert_eq!(book.get("a", "m"), None);
        assert_eq!(book.get("b", "m"), Some(COST));
    }

    fn dearer() -> ModelCost {
        ModelCost {
            input: 3.5,
            output: 7.0,
            cache_read: None,
            cache_write: None,
        }
    }

    #[test]
    fn a_changed_price_is_reported_and_a_new_or_same_one_is_not() {
        let mut book = PriceBook::default();
        book.set("prima", "MiMo-V2.6-Pro", COST);
        book.set("prima", "steady", COST);
        let table = [
            ("MiMo-V2.6-Pro", dearer()),
            ("steady", COST),
            ("brand-new", COST),
        ];
        let changes = book.merge_published("prima", table);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].model, "MiMo-V2.6-Pro");
        assert_eq!(changes[0].old, COST);
        assert_eq!(book.get("prima", "MiMo-V2.6-Pro"), Some(dearer()));
        assert_eq!(book.get("prima", "brand-new"), Some(COST));
    }

    #[test]
    fn a_provider_is_asked_again_only_when_due_and_not_within_a_day_of_a_failure() {
        let mut stamps = ReadStamps::default();
        let six = 6 * 3600;
        assert!(stamps.due("p", 1_000, six), "never read: due");
        stamps.mark_read("p", ["m"], 1_000);
        assert!(!stamps.due("p", 1_000 + six - 1, six));
        assert!(stamps.due("p", 1_000 + six, six));
        assert_eq!(stamps.model_read_at("p", "m"), Some(1_000));
        stamps.mark_failed("p", 50_000);
        assert!(
            !stamps.due("p", 50_000 + six + 1, six),
            "failed: leave it alone"
        );
        assert!(stamps.due("p", 50_000 + RETRY_AFTER_FAILURE_SECS, six));
        assert!(stamps.due("other", 50_000, six), "per provider");
    }

    #[test]
    fn jitter_stays_inside_its_bound() {
        assert_eq!(jitter_secs(0), 0);
        for _ in 0..200 {
            assert!(jitter_secs(10) <= 10);
        }
    }

    async fn serve(
        status_line: &'static str,
        body: &'static str,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let reply = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(reply.as_bytes()).await;
            }
        });
        (format!("http://{addr}/v1"), hits)
    }

    #[tokio::test]
    async fn a_refresh_files_the_price_stamps_the_read_and_reports_the_change() {
        let (base, hits) = serve(
            "200 OK",
            r#"{"data":[{"model_name":"MiMo-V2.6-Pro","model_info":{"input_cost_per_token":3.5e-6,"output_cost_per_token":7e-6,"max_input_tokens":262144}}]}"#,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prices.json");
        let mut book = PriceBook::default();
        book.set("prima", "MiMo-V2.6-Pro", COST);
        book.save(&path).unwrap();

        let six = 6 * 3600;
        let first = refresh_provider_prices(&path, "prima", &base, "k", six, 10_000).await;
        let PriceRefresh::Read { published, changes } = first else {
            panic!("expected a read")
        };
        assert_eq!(published["MiMo-V2.6-Pro"].context_size, Some(262_144));
        assert_eq!(changes.len(), 1);
        assert!(
            (PriceBook::load(&path)
                .get("prima", "MiMo-V2.6-Pro")
                .unwrap()
                .input
                - 3.5)
                .abs()
                < 1e-9
        );
        assert_eq!(
            ReadStamps::load(&ReadStamps::path_for(&path)).model_read_at("prima", "MiMo-V2.6-Pro"),
            Some(10_000)
        );

        // Asked again an hour later: no request at all.
        let again = refresh_provider_prices(&path, "prima", &base, "k", six, 10_000 + 3600).await;
        assert!(matches!(again, PriceRefresh::NotDue));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_404_is_not_insisted_on_until_the_next_day() {
        let (base, hits) = serve("404 Not Found", "{}").await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prices.json");
        let six = 6 * 3600;
        let first = refresh_provider_prices(&path, "nope", &base, "k", six, 1_000).await;
        assert!(matches!(first, PriceRefresh::Failed(_)));
        let later = refresh_provider_prices(&path, "nope", &base, "k", six, 1_000 + 2 * six).await;
        assert!(matches!(later, PriceRefresh::NotDue));
        let next_day = refresh_provider_prices(
            &path,
            "nope",
            &base,
            "k",
            six,
            1_000 + RETRY_AFTER_FAILURE_SECS,
        )
        .await;
        assert!(matches!(next_day, PriceRefresh::Failed(_)));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(PriceBook::load(&path).is_empty());
    }

    #[test]
    fn a_price_change_is_described_in_the_persons_language() {
        let change = PriceChange {
            provider: "PrimaLabs".into(),
            model: "MiMo-V2.6-Pro".into(),
            old: COST,
            new: dearer(),
        };
        let spanish = change.describe();
        assert!(spanish.starts_with("PrimaLabs / MiMo-V2.6-Pro: $"), "{spanish}");
        assert!(spanish.ends_with("por millón (entrada/salida)"), "{spanish}");
        let english = crate::lang::with_spanish(false, || change.describe());
        assert!(
            english.starts_with("PrimaLabs / MiMo-V2.6-Pro: $"),
            "{english}"
        );
        assert!(
            english.ends_with("per million (input/output)"),
            "{english}"
        );
    }
}
