//! The spending ledger: one entry per model call (spec:
//! `design-notes/diseno/2026-10-03-libro-de-gastos-v1.md`, which develops
//! `2026-09-27-control-de-gasto.md`).
//!
//! Three rules shape it:
//!
//! * **Entries, not totals.** Every call is a line with its own id; totals by
//!   day, provider, model or session are derived when read. Merging two ledgers
//!   (a TUI's and a server's) is a union by id, so a call is never counted twice.
//! * **A price is stamped at write time.** If a provider changes its rates next
//!   month, last month's lines keep what they cost then.
//! * **Unknown is not zero.** A call whose model has no price carries no cost and
//!   is counted separately; a total never quietly drops it into a `0.00`.
//!
//! Nothing is written until a program calls [`activate`]. Tests and library
//! users that never do pay nothing and touch no disk.

use crate::cache_diag::CacheNote;
use crate::cost::{CostPrecision, ModelCost, TokenUsage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// Where a cost figure comes from, best first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostSource {
    /// The provider said what the call cost.
    Provider,
    /// Real token counts (cache split included) times a known price.
    Computed,
    /// Priced, but a maximum: the provider did not say how much was cached.
    Estimated,
    /// Priced, and close, but not a maximum: this model charges more to write
    /// the cache than to read fresh input, so a write-heavy turn could bill a
    /// little above the figure. Kept apart from `Estimated` because the notice
    /// beside the total says which one it is (decision of 11-12, 17.3).
    Approximate,
    /// The model has no known price.
    #[default]
    Unknown,
}

/// What was bought.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modality {
    /// A call to a language model.
    #[default]
    Llm,
    Image,
    Video,
    /// Minutes of audio heard (dictation, voice-to-voice). The billed unit is
    /// the minute, not the token: `units` counts minutes of audio and `unit`
    /// says `minute`. The design of 07-12 (§3.2) asked for it, because a voice
    /// bill in tokens would be invisible.
    Audio,
}

impl Modality {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Llm => "llm",
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub id: String,
    /// RFC 3339, UTC.
    pub ts: String,
    /// `tui`, `web`, `coder`, …
    pub surface: String,
    pub session_id: String,
    #[serde(default)]
    pub subagent: bool,
    /// The conversation a sub-agent was launched from, when the writer knows
    /// it. A sub-agent's calls carry its own session id, so without this a
    /// reader that has no access to the launching machine's session files (the
    /// server, for a TUI's sub-agents) cannot tell whose money it was. Absent
    /// on ordinary calls and on old lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<String>,
    /// The account that paid: the person whose session made the call. `None`
    /// on lines written before this field existed, and on work the bare server
    /// did on its own; both count as the administrator's, which is what keeps
    /// an older book readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    pub provider: String,
    pub model: String,
    /// Language model call, image or video. Older lines have none: they are LLM.
    #[serde(default)]
    pub modality: Modality,
    /// For image and video: how many billing units were charged (images,
    /// seconds…) and what the unit is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Who actually served the call, when the provider says (an OpenRouter
    /// upstream, for instance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Total prompt tokens, cached ones included.
    pub input_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub cost_source: CostSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<CacheNote>,
    /// What the provider itself answered about this call's cache, when it was
    /// asked and answered (`prompt_cache_diagnostics`, GPT-5.6 and later).
    ///
    /// `cache` above is our side of the wire: whether the prefix we sent was
    /// the same one the previous call sent. This is the other half, and the
    /// only half that can say *why* — `tools_changed` or `model_changed` name
    /// the cause, `comparison_response_not_found` says the response could not
    /// be compared at all, and `cache_hit` with a small
    /// `comparison_reusable_tokens` says the cut is the provider's own cache
    /// point. Absent on providers that do not diagnose, and on old lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_diagnostics: Option<crate::cache_diag::ProviderCacheDiagnostics>,
}

impl LedgerEntry {
    /// Share of the prompt served from cache, when the provider said.
    pub fn hit_rate(&self) -> Option<f64> {
        let cached = self.cached_input_tokens?;
        (self.input_tokens > 0).then(|| cached as f64 / self.input_tokens as f64)
    }
}

/// Price one call against a known rate card. Pure; [`price_call`] adds the lookup.
pub fn price_with(cost: Option<ModelCost>, usage: &TokenUsage) -> (Option<f64>, CostSource) {
    let Some(cost) = cost else {
        return (None, CostSource::Unknown);
    };
    let estimate = cost.estimate(usage);
    let source = match estimate.precision {
        CostPrecision::Exact => CostSource::Computed,
        CostPrecision::UpperBound => CostSource::Estimated,
        CostPrecision::Approximate => CostSource::Approximate,
    };
    (Some(estimate.usd), source)
}

type PriceKey = (String, String, String);
type PriceMemo = std::collections::HashMap<PriceKey, Option<ModelCost>>;
static PRICES: std::sync::OnceLock<std::sync::Mutex<PriceMemo>> = std::sync::OnceLock::new();

/// Which models.dev catalogue those prices were looked up in.
static PRICE_STAMP: std::sync::OnceLock<
    std::sync::Mutex<Option<(std::path::PathBuf, Option<(u64, std::time::SystemTime)>)>>,
> = std::sync::OnceLock::new();

/// The remembered prices, forgotten whole when the catalogue they came from
/// changes.
///
/// models.dev's cache is rewritten under a running process — the model picker's
/// own refresh writes it, and so does another surface sharing the same home.
/// A price remembered from the catalogue before that rewrite is an answer about
/// a file nobody reads any more: the picker went on showing «—» for a model the
/// book priced every new call against, because the book asks under the folder it
/// bills and got a fresh lookup while the picker's key kept the old answer
/// (10-12). One `stat` per lookup, the same one `entries_shared` already pays.
fn prices() -> Option<std::sync::MutexGuard<'static, PriceMemo>> {
    let stamp = crate::models_dev::cache_stamp();
    let mut seen = PRICE_STAMP
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let memo = PRICES.get_or_init(Default::default);
    let mut memo = memo.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if *seen != stamp {
        memo.clear();
        *seen = stamp;
    }
    Some(memo)
}

/// Forget remembered prices (after the price book changes).
pub fn forget_prices() {
    if let Some(memo) = PRICES.get() {
        if let Ok(mut memo) = memo.lock() {
            memo.clear();
        }
    }
    if let Some(seen) = PRICE_STAMP.get() {
        if let Ok(mut seen) = seen.lock() {
            *seen = crate::models_dev::cache_stamp();
        }
    }
}

/// What a remembered price belongs to. A project may pin its own price for a
/// model (`<project>/.blazer/providers.json`), so the folder that asked is part
/// of the key: one process carries several projects, and the first one to ask
/// must not decide what the others pay.
fn price_key(anchor: Option<&Path>, provider: &str, model: &str) -> PriceKey {
    (
        anchor
            .map(|dir| dir.display().to_string())
            .unwrap_or_default(),
        provider.to_string(),
        model.to_string(),
    )
}

/// Price a call by looking `(provider, model)` up. The lookup parses a large
/// catalogue, so it is remembered per pair for the life of the process.
pub fn price_call(provider: &str, model: &str, usage: &TokenUsage) -> (Option<f64>, CostSource) {
    price_call_in(None, provider, model, usage)
}

/// [`price_call`] with the folder the call came from: the project's own
/// providers (and their prices) are read from there.
pub fn price_call_in(
    anchor: Option<&Path>,
    provider: &str,
    model: &str,
    usage: &TokenUsage,
) -> (Option<f64>, CostSource) {
    price_with(model_cost_in(anchor, provider, model), usage)
}

/// The hand-written override for one model, read from providers.json. The
/// ledger consults this before the price book and the catalogue, so a price
/// typed in the UI (or `plan: true`) takes effect immediately.
fn provider_overrides(
    provider: &str,
) -> std::collections::BTreeMap<String, crate::llm::ModelOverride> {
    let Some(path) = crate::llm::writable_providers_path() else {
        return Default::default();
    };
    crate::providers_store::load_at(&path)
        .into_iter()
        .find(|entry| entry.id == provider)
        .map(|entry| entry.model_overrides)
        .unwrap_or_default()
}

fn override_for<'a>(
    overrides: &'a std::collections::BTreeMap<String, crate::llm::ModelOverride>,
    model: &str,
) -> Option<&'a crate::llm::ModelOverride> {
    if let Some(value) = overrides.get(model) {
        return Some(value);
    }
    overrides.iter().find_map(|(known, value)| {
        known
            .rsplit_once('/')
            .map(|(_, suffix)| suffix == model)
            .or_else(|| {
                model
                    .rsplit_once('/')
                    .map(|(_, suffix)| suffix == known.as_str())
            })
            .unwrap_or(false)
            .then_some(value)
    })
}

/// `Some(Some(cost))` = a complete manual rate card; `Some(None)` = covered by
/// a plan, deliberately unpriced; `None` = this override says nothing about
/// price, so the ordinary lookup continues.
fn cost_from_override(over: &crate::llm::ModelOverride) -> Option<Option<ModelCost>> {
    if over.plan == Some(true) {
        return Some(None);
    }
    let cost = over.cost.as_ref()?;
    Some(Some(ModelCost {
        input: cost.input?,
        output: cost.output?,
        cache_read: cost.cache_read,
        cache_write: cost.cache_write,
    }))
}

/// [`model_cost`] for every model of one provider, reading the catalogue once
/// for the ones not looked up yet. What the model picker lists.
pub fn model_costs(
    provider: &str,
    models: &[String],
) -> std::collections::BTreeMap<String, ModelCost> {
    let overrides = provider_overrides(provider);
    let mut out = std::collections::BTreeMap::new();
    let mut wanted: Vec<String> = Vec::new();
    for model in models {
        if let Some(over) = override_for(&overrides, model) {
            match cost_from_override(over) {
                Some(Some(cost)) => {
                    out.insert(model.clone(), cost);
                    continue;
                }
                Some(None) => continue, // plan: no per-token price
                None => {}
            }
        }
        wanted.push(model.clone());
    }

    let missing: Vec<String> = {
        let Some(memo) = prices() else {
            return out;
        };
        wanted
            .iter()
            .filter(|model| !memo.contains_key(&price_key(None, provider, model)))
            .cloned()
            .collect()
    };
    if !missing.is_empty() {
        // No folder: this lists a provider's models for a screen, not the
        // price of one project's call.
        let found = crate::cost::costs_for_models(None, provider, &missing);
        if let Some(mut memo) = prices() {
            for model in missing {
                let cost = found.get(&model).copied();
                memo.insert(price_key(None, provider, &model), cost);
            }
        }
    }
    if let Some(memo) = prices() {
        for model in wanted {
            let cost = memo
                .get(&price_key(None, provider, &model))
                .copied()
                .flatten();
            if let Some(cost) = cost {
                out.insert(model, cost);
            }
        }
    }
    out
}

/// The price `(provider, model)` is charged at, looked up once per pair for as
/// long as the catalogue it came from stays the same (the lookup parses a large
/// catalogue). The model picker shows this same figure, so what it lists is what
/// the ledger bills. A hand-written price or `plan: true` wins over both the
/// price book and the catalogue.
pub fn model_cost(provider: &str, model: &str) -> Option<ModelCost> {
    model_cost_in(None, provider, model)
}

/// [`model_cost`] with the folder the call came from. A project may pin its own
/// providers and their prices; the answer is remembered per folder, so a
/// project's pinned price never prices another project's call.
pub fn model_cost_in(anchor: Option<&Path>, provider: &str, model: &str) -> Option<ModelCost> {
    let overrides = provider_overrides(provider);
    if let Some(over) = override_for(&overrides, model) {
        match cost_from_override(over) {
            Some(cost) => return cost,
            None => {}
        }
    }
    let key = price_key(anchor, provider, model);
    let cached = prices().and_then(|memo| memo.get(&key).copied());
    let cost = match cached {
        Some(cost) => cost,
        None => {
            let cost = crate::cost::cost_for_model(anchor, provider, model);
            if let Some(mut memo) = prices() {
                memo.insert(key, cost);
            }
            cost
        }
    };
    cost
}

// ── storage ──────────────────────────────────────────────────────────────────

/// The default directory: `$BLAZER_LEDGER_DIR`, else `~/.blazer/ledger`.
pub fn default_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("BLAZER_LEDGER_DIR") {
        if !dir.trim().is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    Some(crate::machine_guard::blazer_dir().join("ledger"))
}

/// Where a `blazer-server` keeps its book. Same rules as [`default_dir`]: the
/// server is the one book every surface's spend ends up in, so it must be on
/// without anyone remembering to configure it.
pub fn server_dir() -> Option<PathBuf> {
    default_dir()
}

/// Whether the spending ledger should be on in this process. Off only when
/// `BLAZER_LEDGER` says so; anything else (unset, `on`, `1`) leaves it on.
///
/// Tests and library use never call this: they simply never activate a ledger,
/// which is the rule that keeps a test out of `~/.blazer`.
pub fn ledger_enabled() -> bool {
    !matches!(
        std::env::var("BLAZER_LEDGER")
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref(),
        Ok("off") | Ok("0") | Ok("false") | Ok("no")
    )
}

#[derive(Clone, Debug)]
pub struct Ledger {
    dir: PathBuf,
}

impl Ledger {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file_for(&self, ts: &str) -> PathBuf {
        // `2026-10-03T…` → `2026-10.jsonl`; anything malformed goes to a
        // catch-all rather than being lost.
        let month = ts
            .get(..7)
            .filter(|m| m.as_bytes().get(4) == Some(&b'-'))
            .unwrap_or("undated");
        self.dir.join(format!("{month}.jsonl"))
    }

    /// Append one entry as one line. A single `write` in append mode, so two
    /// processes writing the same month do not interleave inside a line.
    pub fn append(&self, entry: &LedgerEntry) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut line = serde_json::to_string(entry)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        line.push('\n');
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.file_for(&entry.ts))?;
        file.write_all(line.as_bytes())
    }

    /// Append the entries of `batch` whose id is not in the book yet, and say
    /// how many were new. This is what an upload from another machine lands
    /// on: the sender may retry a batch it never saw answered, and the union is
    /// by id, so a second copy of a call is not a second call.
    ///
    /// One `read_all` for the whole batch rather than one lookup per entry: the
    /// book is small (a line per model call) but a retried batch can be large.
    pub fn append_new(&self, batch: &[LedgerEntry]) -> std::io::Result<usize> {
        if batch.is_empty() {
            return Ok(0);
        }
        let known: std::collections::HashSet<String> =
            self.read_all().into_iter().map(|entry| entry.id).collect();
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut written = 0;
        for entry in batch {
            if known.contains(&entry.id) || !seen.insert(entry.id.as_str()) {
                continue;
            }
            self.append(entry)?;
            written += 1;
        }
        Ok(written)
    }

    /// Everything on disk, oldest first, each id once. Lines that do not parse
    /// are skipped: a half-written line must not hide the rest of the ledger.
    pub fn read_all(&self) -> Vec<LedgerEntry> {
        let Ok(dir) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
            .collect();
        files.sort();
        read_files(&files)
    }

    /// One month only (`2026-10`): what a screen that shows "this month" needs,
    /// without parsing years of history.
    pub fn read_month(&self, month: &str) -> Vec<LedgerEntry> {
        read_files(&[self.dir.join(format!("{month}.jsonl"))])
    }
}

/// A month file already parsed, valid while the file is the same size and was
/// last written at the same moment. A header that wants "what has this session
/// cost" every second would otherwise parse the whole month every second.
type MonthStamp = (u64, Option<std::time::SystemTime>);
static MONTH_CACHE: std::sync::Mutex<
    Option<BTreeMap<PathBuf, (MonthStamp, std::sync::Arc<Vec<LedgerEntry>>)>>,
> = std::sync::Mutex::new(None);

impl Ledger {
    /// [`Ledger::read_month`], but reusing the last parse when the file has not
    /// changed since.
    pub fn read_month_cached(&self, month: &str) -> std::sync::Arc<Vec<LedgerEntry>> {
        let path = self.dir.join(format!("{month}.jsonl"));
        let stamp: MonthStamp = match std::fs::metadata(&path) {
            Ok(meta) => (meta.len(), meta.modified().ok()),
            Err(_) => return std::sync::Arc::new(Vec::new()),
        };
        let mut guard = MONTH_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let cache = guard.get_or_insert_with(BTreeMap::new);
        if let Some((seen, entries)) = cache.get(&path) {
            if *seen == stamp {
                return entries.clone();
            }
        }
        let entries = std::sync::Arc::new(read_files(std::slice::from_ref(&path)));
        cache.insert(path, (stamp, entries.clone()));
        entries
    }

    /// Everything from `start_day` (`2026-10-01`) up to now, oldest first,
    /// reading only the month files that can hold it. The cutoff compares the
    /// timestamp's UTC date; screens that use a local zone should read a wide
    /// enough range and filter with [`entries_in_local_period`], or pass the
    /// UTC second their window opens at (`2026-11-30T23:00:00`).
    pub fn read_since(&self, start_day: &str) -> Vec<LedgerEntry> {
        if start_day == "0000-00-00" {
            return self.read_all();
        }
        let mut out: Vec<LedgerEntry> = Vec::new();
        let mut months = months_from(start_day);
        for current in [
            chrono::Utc::now().format("%Y-%m").to_string(),
            chrono::Local::now().format("%Y-%m").to_string(),
        ] {
            if !months.contains(&current) {
                months.push(current);
            }
        }
        months.sort();
        months.dedup();
        for month in months {
            // Filtered before the copy: a month can hold thousands of calls and
            // the window may want the last few.
            out.extend(
                self.read_month_cached(&month)
                    .iter()
                    .filter(|e| is_since(&e.ts, start_day))
                    .cloned(),
            );
        }
        out.sort_by(|a, b| a.ts.cmp(&b.ts));
        out
    }
}

/// Whether a ledger timestamp is at or after `start`, a UTC day or a UTC
/// second written the way the ledger writes them.
pub fn is_since(ts: &str, start: &str) -> bool {
    ts.get(..start.len()).is_some_and(|at| at >= start)
}

/// `2026-08-17` → `["2026-08", "2026-09", "2026-10"]` (as of today).
pub fn months_from(start_day: &str) -> Vec<String> {
    let Some((year, month)) = start_day.get(..7).and_then(|m| {
        Some((
            m.get(..4)?.parse::<i32>().ok()?,
            m.get(5..7)?.parse::<u32>().ok()?,
        ))
    }) else {
        return Vec::new();
    };
    let today = chrono::Local::now().date_naive();
    let (mut y, mut m) = (year, month);
    let mut out = Vec::new();
    while (y, m)
        <= (
            chrono::Datelike::year(&today),
            chrono::Datelike::month(&today),
        )
        && out.len() < 600
    {
        out.push(format!("{y:04}-{m:02}"));
        if m == 12 {
            y += 1;
            m = 1;
        } else {
            m += 1;
        }
    }
    out
}

/// A span of time a screen can ask about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Today,
    /// The last seven days, today included.
    Week,
    /// This calendar month.
    Month,
    /// This calendar quarter.
    Quarter,
    Year,
    All,
}

impl Period {
    pub const ALL: [Period; 6] = [
        Self::Today,
        Self::Week,
        Self::Month,
        Self::Quarter,
        Self::Year,
        Self::All,
    ];

    /// The first UTC day a reader should request so no call in this local
    /// period is lost to the server's UTC cutoff. One day of margin covers
    /// every real UTC offset; `All` needs no cutoff.
    pub fn read_start_day(self, today: chrono::NaiveDate) -> String {
        let start = self.start_day(today);
        if self == Self::All {
            return start;
        }
        chrono::NaiveDate::parse_from_str(&start, "%Y-%m-%d")
            .map(|day| day - chrono::Duration::days(1))
            .unwrap_or(today)
            .format("%Y-%m-%d")
            .to_string()
    }

    /// The first day (`YYYY-MM-DD`) the period covers, as of `today`.
    pub fn start_day(self, today: chrono::NaiveDate) -> String {
        use chrono::Datelike;
        let start = match self {
            Self::Today => today,
            Self::Week => today - chrono::Duration::days(6),
            Self::Month => today.with_day(1).unwrap_or(today),
            Self::Quarter => {
                let first_month = (today.month0() / 3) * 3 + 1;
                chrono::NaiveDate::from_ymd_opt(today.year(), first_month, 1).unwrap_or(today)
            }
            Self::Year => chrono::NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today),
            Self::All => return "0000-00-00".to_string(),
        };
        start.format("%Y-%m-%d").to_string()
    }
}

impl Ledger {
    /// The entries of `period`, as of `today`. `All` reads every file.
    pub fn read_period(&self, period: Period, today: chrono::NaiveDate) -> Vec<LedgerEntry> {
        if period == Period::All {
            return self.read_all();
        }
        self.read_since(&period.start_day(today))
    }

    /// How many month files the ledger holds and how many bytes they take: what
    /// a "clear old months" question must show before anyone confirms it.
    pub fn disk_usage(&self) -> (usize, u64) {
        let Ok(dir) = std::fs::read_dir(&self.dir) else {
            return (0, 0);
        };
        let mut files = 0;
        let mut bytes = 0;
        for entry in dir.flatten() {
            if entry.path().extension().and_then(|e| e.to_str()) == Some("jsonl") {
                files += 1;
                bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
        (files, bytes)
    }
}

fn read_files(files: &[PathBuf]) -> Vec<LedgerEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(entry) = serde_json::from_str::<LedgerEntry>(line) {
                if seen.insert(entry.id.clone()) {
                    entries.push(entry);
                }
            }
        }
    }
    entries.sort_by(|a, b| a.ts.cmp(&b.ts));
    entries
}

static ACTIVE: RwLock<Option<Ledger>> = RwLock::new(None);

/// Serializes tests that switch the process-wide ledger on and off. The switch
/// is one global, so two tests merging their own locks still write into each
/// other's directory (and one's `deactivate` silently stops the other).
///
/// Always present, not `#[cfg(test)]`: the tests that need it live in other
/// crates, which cannot see this crate's test-only items.
pub fn activation_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::const_new(()))
}

/// Turn the ledger on for this process.
pub fn activate(dir: impl Into<PathBuf>) {
    if let Ok(mut active) = ACTIVE.write() {
        *active = Some(Ledger::new(dir));
    }
}

pub fn deactivate() {
    if let Ok(mut active) = ACTIVE.write() {
        *active = None;
    }
}

/// The active ledger, if any.
pub fn active() -> Option<Ledger> {
    ACTIVE.read().ok().and_then(|a| a.clone())
}

/// Write an entry to the active ledger; does nothing when none is active.
/// Failure is logged, never raised: the ledger must not stop a conversation.
pub fn record(entry: &LedgerEntry) {
    if let Some(ledger) = active() {
        if let Err(error) = ledger.append(entry) {
            tracing::warn!(target: "blazer::ledger", %error, "could not write a ledger entry");
        }
    }
}

// ── reading it back ──────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupBy {
    Day,
    Provider,
    Model,
    Session,
    Endpoint,
    Modality,
    /// Which zone of the book a call belongs to: `tui`, `web`, `mcp`, `cli`…
    /// One line per surface, so a person can tell their own typing from the
    /// agents the MCP launched while they were away.
    Surface,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub key: String,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Cached tokens over the calls that reported a split.
    pub cached_tokens: u64,
    /// Prompt tokens of just those calls, so `cached / reported` is honest.
    pub input_with_split: u64,
    pub cache_write_tokens: u64,
    /// Sum of the costs that are known.
    pub cost_usd: f64,
    /// Calls with no price: the real total is higher than `cost_usd`.
    pub unpriced_calls: u64,
    /// Calls included in a subscription plan: no per-token price, and not a
    /// hole — the plan already paid for them.
    pub subscription_calls: u64,
    /// Calls whose figure is a maximum rather than the bill.
    pub estimated_calls: u64,
    /// Calls whose figure is close but not a maximum: this model charges more
    /// to write the cache than to read fresh input (17.3).
    pub approximate_calls: u64,
    pub latency_ms_total: u64,
    pub latency_calls: u64,
    /// Minutes of audio heard (`Modality::Audio`). Kept beside the tokens
    /// because they are not the same thing and adding them would be a lie.
    pub minutes: f64,
}

impl Row {
    pub fn hit_rate(&self) -> Option<f64> {
        (self.input_with_split > 0)
            .then(|| self.cached_tokens as f64 / self.input_with_split as f64)
    }

    /// Average generation speed is not derivable from a call alone; this is
    /// the plain mean latency.
    pub fn mean_latency_ms(&self) -> Option<u64> {
        (self.latency_calls > 0).then(|| self.latency_ms_total / self.latency_calls)
    }
}

/// The calendar day a ledger timestamp has in `zone`. Ledger timestamps are
/// RFC 3339 UTC; their first ten characters are not necessarily the day the
/// person sees near midnight. Applying the zone per timestamp honours DST.
pub fn local_day<Tz: chrono::TimeZone>(ts: &str, zone: &Tz) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    chrono::DateTime::parse_from_rfc3339(ts)
        .ok()
        .map(|at| at.with_timezone(zone).format("%Y-%m-%d").to_string())
}

/// Keep the entries whose calendar day in `zone` belongs to `period` as of
/// `now`. Callers read a slightly wider UTC range first, because the server
/// and the reader may be on different sides of midnight.
pub fn entries_in_period_in_zone<Tz: chrono::TimeZone>(
    entries: &[LedgerEntry],
    period: Period,
    now: chrono::DateTime<Tz>,
    zone: &Tz,
) -> Vec<LedgerEntry>
where
    Tz::Offset: std::fmt::Display,
{
    if period == Period::All {
        return entries.to_vec();
    }
    let start = period.start_day(now.date_naive());
    let end = now.date_naive().format("%Y-%m-%d").to_string();
    entries
        .iter()
        .filter(|entry| {
            local_day(&entry.ts, zone)
                .is_some_and(|day| day.as_str() >= start.as_str() && day.as_str() <= end.as_str())
        })
        .cloned()
        .collect()
}

/// [`entries_in_period_in_zone`] in this machine's local zone.
pub fn entries_in_local_period(
    entries: &[LedgerEntry],
    period: Period,
    now: chrono::DateTime<chrono::Local>,
) -> Vec<LedgerEntry> {
    entries_in_period_in_zone(entries, period, now, &chrono::Local)
}

/// How a line with no stamped price reads on a screen. Only `Unknown` is a
/// hole in the total: a local endpoint costs nothing per token, a subscription
/// plan bills nothing per call, and an OpenRouter `:free` variant is zero by
/// the provider's own id — known facts, not missing prices (encargo 269).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnpricedKind {
    /// Provider `local`: the call ran on this machine.
    Local,
    /// Provider `chatgpt`: included in the subscription.
    Subscription,
    /// Model id ending in `:free`: zero by the provider's own statement.
    FreeVariant,
    /// Nobody knows what the call cost: a real hole in the total.
    Unknown,
}

/// Read a priceless line: which of the four kinds it is. Only meant for lines
/// whose `cost_usd` is `None`; a stamped price is never reclassified.
///
/// The provider ids are the ones the loop itself books (`local` is
/// `MODEL_AGNOSTIC_PROVIDER_ID`, `chatgpt` the subscription's), so a provider
/// merely named like one of them stays a hole rather than borrowing a
/// classification nobody gave it.
pub fn unpriced_kind(provider: &str, model: &str) -> UnpricedKind {
    let provider = provider.trim();
    if provider.eq_ignore_ascii_case("local") {
        return UnpricedKind::Local;
    }
    if provider.eq_ignore_ascii_case("chatgpt") {
        return UnpricedKind::Subscription;
    }
    if model.trim().to_ascii_lowercase().ends_with(":free") {
        return UnpricedKind::FreeVariant;
    }
    UnpricedKind::Unknown
}

/// The distinct `provider/model` pairs of `entries` whose missing price is a
/// real hole, sorted. Known zeros (local, subscription, `:free`) are not
/// holes and are left out.
pub fn unpriced_pairs<'a>(entries: impl IntoIterator<Item = &'a LedgerEntry>) -> Vec<String> {
    entries
        .into_iter()
        .filter(|entry| {
            entry.cost_usd.is_none()
                && unpriced_kind(&entry.provider, &entry.model) == UnpricedKind::Unknown
        })
        .map(|entry| format!("{}/{}", entry.provider, entry.model))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn key_of(entry: &LedgerEntry, group: GroupBy) -> String {
    match group {
        GroupBy::Day => entry.ts.get(..10).unwrap_or("undated").to_string(),
        GroupBy::Provider => entry.provider.clone(),
        GroupBy::Model => format!("{}/{}", entry.provider, entry.model),
        GroupBy::Session => entry.session_id.clone(),
        GroupBy::Endpoint => entry.endpoint.clone().unwrap_or_else(|| "—".into()),
        GroupBy::Modality => entry.modality.as_str().to_string(),
        GroupBy::Surface => entry.surface.clone(),
    }
}

/// Group and total. Rows come back sorted by key.
pub fn summarize(entries: &[LedgerEntry], group: GroupBy) -> Vec<Row> {
    summarize_with_day(entries, group, |entry| {
        entry.ts.get(..10).unwrap_or("undated").to_string()
    })
}

/// [`summarize`] with days computed in this machine's local zone.
pub fn summarize_in_local_zone(entries: &[LedgerEntry], group: GroupBy) -> Vec<Row> {
    summarize_with_day(entries, group, |entry| {
        local_day(&entry.ts, &chrono::Local).unwrap_or_else(|| "undated".to_string())
    })
}

fn summarize_with_day(
    entries: &[LedgerEntry],
    group: GroupBy,
    day: impl Fn(&LedgerEntry) -> String,
) -> Vec<Row> {
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    for entry in entries {
        let key = if group == GroupBy::Day {
            day(entry)
        } else {
            key_of(entry, group)
        };
        let row = rows.entry(key.clone()).or_insert_with(|| Row {
            key,
            ..Row::default()
        });
        row.calls += 1;
        row.input_tokens += entry.input_tokens;
        row.output_tokens += entry.output_tokens;
        if let Some(cached) = entry.cached_input_tokens {
            row.cached_tokens += cached.min(entry.input_tokens);
            row.input_with_split += entry.input_tokens;
        }
        row.cache_write_tokens += entry.cache_write_tokens.unwrap_or(0);
        match entry.cost_usd {
            Some(usd) => row.cost_usd += usd,
            None => match unpriced_kind(&entry.provider, &entry.model) {
                // A hole: the real total is higher than the figure.
                UnpricedKind::Unknown => row.unpriced_calls += 1,
                UnpricedKind::Subscription => row.subscription_calls += 1,
                // Local and `:free` are known zeros: they add nothing to the
                // sum and are not holes, so the figure stays exact for them.
                UnpricedKind::Local | UnpricedKind::FreeVariant => {}
            },
        }
        if entry.cost_source == CostSource::Estimated {
            row.estimated_calls += 1;
        }
        if entry.cost_source == CostSource::Approximate {
            row.approximate_calls += 1;
        }
        if let Some(ms) = entry.latency_ms {
            row.latency_ms_total += ms;
            row.latency_calls += 1;
        }
        if entry.modality == Modality::Audio {
            row.minutes += entry.units.unwrap_or(0.0);
        }
    }
    rows.into_values().collect()
}

/// One row summing everything.
pub fn total(entries: &[LedgerEntry]) -> Row {
    let mut all =
        summarize(entries, GroupBy::Provider)
            .into_iter()
            .fold(Row::default(), |mut acc, row| {
                acc.calls += row.calls;
                acc.input_tokens += row.input_tokens;
                acc.output_tokens += row.output_tokens;
                acc.cached_tokens += row.cached_tokens;
                acc.input_with_split += row.input_with_split;
                acc.cache_write_tokens += row.cache_write_tokens;
                acc.cost_usd += row.cost_usd;
                acc.unpriced_calls += row.unpriced_calls;
                acc.subscription_calls += row.subscription_calls;
                acc.estimated_calls += row.estimated_calls;
                acc.approximate_calls += row.approximate_calls;
                acc.latency_ms_total += row.latency_ms_total;
                acc.latency_calls += row.latency_calls;
                acc.minutes += row.minutes;
                acc
            });
    all.key = "total".into();
    all
}

/// Entries whose timestamp starts with `prefix` (`2026-10` for a month,
/// `2026-10-03` for a day).
pub fn in_period<'a>(entries: &'a [LedgerEntry], prefix: &str) -> Vec<&'a LedgerEntry> {
    entries
        .iter()
        .filter(|e| e.ts.starts_with(prefix))
        .collect()
}

fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Every entry as CSV, one line per call. An unknown cost is an empty cell.
pub fn to_csv(entries: &[LedgerEntry]) -> String {
    let mut out = String::from(
        "time,surface,session,subagent,provider,model,modality,units,unit,endpoint,input_tokens,cached_tokens,cache_write_tokens,output_tokens,latency_ms,cost_usd,cost_source,cache_note,id\n",
    );
    for e in entries {
        let source = serde_json::to_value(e.cost_source)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let note = e
            .cache
            .as_ref()
            .map(crate::cache_diag::describe)
            .unwrap_or_default();
        let cells = [
            e.ts.clone(),
            e.surface.clone(),
            e.session_id.clone(),
            e.subagent.to_string(),
            e.provider.clone(),
            e.model.clone(),
            e.modality.as_str().to_string(),
            e.units.map(|v| v.to_string()).unwrap_or_default(),
            e.unit.clone().unwrap_or_default(),
            e.endpoint.clone().unwrap_or_default(),
            e.input_tokens.to_string(),
            e.cached_input_tokens
                .map(|v| v.to_string())
                .unwrap_or_default(),
            e.cache_write_tokens
                .map(|v| v.to_string())
                .unwrap_or_default(),
            e.output_tokens.to_string(),
            e.latency_ms.map(|v| v.to_string()).unwrap_or_default(),
            e.cost_usd.map(|v| format!("{v:.6}")).unwrap_or_default(),
            source,
            note,
            e.id.clone(),
        ];
        out.push_str(
            &cells
                .iter()
                .map(|c| csv_field(c))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The remembered price was keyed by `(provider, model)` while the lookup
    /// read the process's folder: the first session to ask decided what every
    /// other session in that process paid. A project that pins its own price
    /// for a model must not be able to price another project's calls.
    #[test]
    fn a_remembered_price_belongs_to_the_project_that_asked() {
        let pinned = tempfile::tempdir().unwrap();
        let plain = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(pinned.path().join(".blazer")).unwrap();
        std::fs::write(
            pinned.path().join(".blazer").join("providers.json"),
            r#"{"providers": [{"id": "prueba", "baseUrl": "http://127.0.0.1:1/v1", "model_costs": {
                "modelo-x": {"input": 3.0, "output": 9.0}
            }}]}"#,
        )
        .unwrap();
        forget_prices();

        let entry = crate::llm::resolve_direct_provider(Some(pinned.path()), "prueba")
            .expect("the project's own provider file");
        assert_eq!(
            entry.model_costs.get("modelo-x").map(|cost| cost.input),
            Some(3.0),
            "the pinned price should be readable"
        );
        let with_its_own_price = model_cost_in(Some(pinned.path()), "prueba", "modelo-x");
        assert_eq!(with_its_own_price.map(|c| c.input), Some(3.0));

        let other_project = model_cost_in(Some(plain.path()), "prueba", "modelo-x");
        assert!(
            other_project.is_none(),
            "a project without its own price got the other project's: {other_project:?}"
        );
        forget_prices();
    }

    /// One row per zone of the book: the host's agents (`mcp`, `cli`) used to
    /// arrive as `tui` and add up with the person's own calls.
    #[test]
    fn grouping_by_surface_keeps_the_hosts_spend_apart_from_the_tuis() {
        let mut host = entry(
            "h1",
            "2026-10-03T10:00:00Z",
            "prima",
            "m",
            1000,
            None,
            100,
            Some(0.02),
        );
        host.surface = "mcp".into();
        let mut cli = entry(
            "c1",
            "2026-10-03T11:00:00Z",
            "prima",
            "m",
            1000,
            None,
            100,
            Some(0.03),
        );
        cli.surface = "cli".into();
        let mine = entry(
            "t1",
            "2026-10-03T12:00:00Z",
            "prima",
            "m",
            1000,
            None,
            100,
            Some(0.05),
        );

        let rows = summarize(&[host, cli, mine], GroupBy::Surface);
        let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys, vec!["cli", "mcp", "tui"], "one row per zone");
        let mcp = rows.iter().find(|row| row.key == "mcp").unwrap();
        assert_eq!(mcp.calls, 1);
        assert!((mcp.cost_usd - 0.02).abs() < 1e-9);
        let tui = rows.iter().find(|row| row.key == "tui").unwrap();
        assert!((tui.cost_usd - 0.05).abs() < 1e-9, "not the host's money");
    }

    fn entry(
        id: &str,
        ts: &str,
        provider: &str,
        model: &str,
        input: u64,
        cached: Option<u64>,
        output: u64,
        cost: Option<f64>,
    ) -> LedgerEntry {
        LedgerEntry {
            user: None,
            id: id.into(),
            ts: ts.into(),
            surface: "tui".into(),
            session_id: "s1".into(),
            subagent: false,
            parent_session: None,
            provider: provider.into(),
            model: model.into(),
            modality: Modality::Llm,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: input,
            cached_input_tokens: cached,
            cache_write_tokens: None,
            output_tokens: output,
            latency_ms: Some(1000),
            cost_usd: cost,
            cost_source: if cost.is_some() {
                CostSource::Computed
            } else {
                CostSource::Unknown
            },
            cache: None,
            cache_diagnostics: None,
        }
    }

    #[test]
    fn periods_start_where_a_person_expects() {
        let day = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let today = day(2026, 11, 18);
        assert_eq!(Period::Today.start_day(today), "2026-11-18");
        assert_eq!(
            Period::Week.start_day(today),
            "2026-11-12",
            "seven days, today included"
        );
        assert_eq!(Period::Month.start_day(today), "2026-11-01");
        assert_eq!(
            Period::Quarter.start_day(today),
            "2026-10-01",
            "Q4 starts in October"
        );
        assert_eq!(Period::Year.start_day(today), "2026-01-01");
        assert_eq!(Period::Quarter.start_day(day(2026, 2, 3)), "2026-01-01");
        assert_eq!(Period::Today.read_start_day(today), "2026-11-17");
        assert_eq!(Period::Month.read_start_day(today), "2026-10-31");
        assert_eq!(Period::All.read_start_day(today), "0000-00-00");
    }

    #[test]
    fn read_since_all_sentinel_reads_the_whole_ledger() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        ledger
            .append(&entry(
                "old",
                "2020-01-01T00:00:00Z",
                "p",
                "m",
                1,
                None,
                1,
                Some(0.01),
            ))
            .unwrap();
        let entries = ledger.read_since("0000-00-00");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "old");
    }

    #[test]
    fn read_since_always_includes_the_current_local_month() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        let current = chrono::Local::now();
        let ts = current
            .with_timezone(&chrono::Utc)
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        ledger
            .append(&entry("current", &ts, "p", "m", 1, None, 1, Some(0.01)))
            .unwrap();
        let start = (current.date_naive() - chrono::Duration::days(1))
            .format("%Y-%m-%d")
            .to_string();
        let entries = ledger.read_since(&start);
        assert!(entries.iter().any(|entry| entry.id == "current"));
        assert!(entries.windows(2).all(|pair| pair[0].ts <= pair[1].ts));
    }

    #[test]
    fn a_week_reaches_back_into_the_previous_month() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        let today = chrono::Utc::now().date_naive();
        let yesterday = today - chrono::Duration::days(1);
        let long_ago = today - chrono::Duration::days(40);
        for (id, day) in [("a", today), ("b", yesterday), ("c", long_ago)] {
            ledger
                .append(&entry(
                    id,
                    &format!("{}T10:00:00Z", day.format("%Y-%m-%d")),
                    "p",
                    "m",
                    10,
                    None,
                    1,
                    Some(0.5),
                ))
                .unwrap();
        }
        let week = ledger.read_period(Period::Week, today);
        let ids: Vec<&str> = week.iter().map(|e| e.id.as_str()).collect();
        assert!(
            ids.contains(&"a") && ids.contains(&"b") && !ids.contains(&"c"),
            "{ids:?}"
        );
        assert_eq!(ledger.read_period(Period::All, today).len(), 3);
    }

    #[test]
    fn the_cached_month_follows_the_file() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        ledger
            .append(&entry(
                "a",
                "2026-10-03T10:00:00Z",
                "p",
                "m",
                10,
                None,
                1,
                Some(0.5),
            ))
            .unwrap();
        assert_eq!(ledger.read_month_cached("2026-10").len(), 1);
        ledger
            .append(&entry(
                "b",
                "2026-10-03T10:05:00Z",
                "p",
                "m",
                10,
                None,
                1,
                Some(0.5),
            ))
            .unwrap();
        assert_eq!(
            ledger.read_month_cached("2026-10").len(),
            2,
            "a bigger file is read again"
        );
    }

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn what_is_appended_comes_back_in_time_order() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        ledger
            .append(&entry(
                "b",
                "2026-10-03T12:00:00Z",
                "p",
                "m",
                10,
                None,
                1,
                None,
            ))
            .unwrap();
        ledger
            .append(&entry(
                "a",
                "2026-10-03T11:00:00Z",
                "p",
                "m",
                10,
                None,
                1,
                None,
            ))
            .unwrap();
        let ids: Vec<_> = ledger.read_all().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, vec!["a", "b"]);
    }

    #[test]
    fn each_month_gets_its_own_file() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        ledger
            .append(&entry(
                "a",
                "2026-09-30T23:59:00Z",
                "p",
                "m",
                1,
                None,
                1,
                None,
            ))
            .unwrap();
        ledger
            .append(&entry(
                "b",
                "2026-10-01T00:01:00Z",
                "p",
                "m",
                1,
                None,
                1,
                None,
            ))
            .unwrap();
        assert!(dir.path().join("2026-09.jsonl").exists());
        assert!(dir.path().join("2026-10.jsonl").exists());
    }

    #[test]
    fn the_same_call_written_twice_counts_once() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        let e = entry("same", "2026-10-03T12:00:00Z", "p", "m", 10, None, 1, None);
        ledger.append(&e).unwrap();
        ledger.append(&e).unwrap();
        assert_eq!(ledger.read_all().len(), 1);
    }

    #[test]
    fn a_torn_line_does_not_hide_the_rest() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        ledger
            .append(&entry(
                "a",
                "2026-10-03T12:00:00Z",
                "p",
                "m",
                1,
                None,
                1,
                None,
            ))
            .unwrap();
        let path = dir.path().join("2026-10.jsonl");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{\"id\":\"half\",\"ts\":\n");
        std::fs::write(&path, text).unwrap();
        ledger
            .append(&entry(
                "c",
                "2026-10-03T13:00:00Z",
                "p",
                "m",
                1,
                None,
                1,
                None,
            ))
            .unwrap();
        let ids: Vec<_> = ledger.read_all().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, vec!["a", "c"]);
    }

    #[test]
    fn one_month_can_be_read_without_the_others() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        ledger
            .append(&entry(
                "a",
                "2026-09-30T23:59:00Z",
                "p",
                "m",
                1,
                None,
                1,
                None,
            ))
            .unwrap();
        ledger
            .append(&entry(
                "b",
                "2026-10-01T00:01:00Z",
                "p",
                "m",
                1,
                None,
                1,
                None,
            ))
            .unwrap();
        let ids: Vec<_> = ledger
            .read_month("2026-10")
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(ids, vec!["b"]);
        assert!(ledger.read_month("2025-01").is_empty());
    }

    #[test]
    fn an_empty_or_missing_directory_is_just_an_empty_ledger() {
        let dir = tmp();
        assert!(Ledger::new(dir.path().join("nope")).read_all().is_empty());
    }

    #[test]
    fn totals_keep_unknown_cost_apart_from_zero() {
        let entries = vec![
            entry(
                "1",
                "2026-10-03T10:00:00Z",
                "prima",
                "mimo",
                1000,
                Some(900),
                100,
                Some(0.002),
            ),
            entry(
                "2",
                "2026-10-03T11:00:00Z",
                "prima",
                "mimo",
                1000,
                Some(0),
                100,
                Some(0.010),
            ),
            entry(
                "3",
                "2026-10-03T12:00:00Z",
                "local",
                "ornith",
                500,
                None,
                50,
                None,
            ),
        ];
        let rows = summarize(&entries, GroupBy::Provider);
        let prima = rows.iter().find(|r| r.key == "prima").unwrap();
        assert_eq!(prima.calls, 2);
        assert!((prima.cost_usd - 0.012).abs() < 1e-9);
        assert_eq!(prima.unpriced_calls, 0);
        assert_eq!(prima.hit_rate(), Some(0.45));
        let local = rows.iter().find(|r| r.key == "local").unwrap();
        // Encargo 269, point 4: a call on the `local` provider is a known
        // zero, not a hole — it never made the total a floor. The hole this
        // test guards is the `prima` kind, asserted above.
        assert_eq!(local.unpriced_calls, 0);
        assert_eq!(local.subscription_calls, 0);
        assert_eq!(local.cost_usd, 0.0);
        assert_eq!(local.hit_rate(), None, "no split reported means no rate");
    }

    /// The book keeps the two kinds of «not the bill» apart (decision of
    /// 11-12, 17.3): a ceiling and a figure a cache-write-heavy turn could
    /// outrun. `estimated_calls` counts the ceiling, `approximate_calls` the
    /// other, and the notice above the total names whichever is there.
    #[test]
    fn a_figure_that_is_not_a_ceiling_is_counted_apart() {
        // Writing the cache costs more than reading fresh input, so a blind
        // estimate is close but not a bound.
        let dear_writes = ModelCost {
            input: 1.0,
            output: 2.0,
            cache_read: Some(0.1),
            cache_write: Some(2.0),
        };
        let (usd, source) = price_with(Some(dear_writes), &TokenUsage::from_totals(1_000_000, 0));
        assert!(usd.is_some_and(|usd| usd > 0.0));
        assert_eq!(source, CostSource::Approximate);

        let mut approximate = entry(
            "1",
            "2026-10-03T10:00:00Z",
            "prima",
            "mimo",
            1000,
            None,
            100,
            Some(0.002),
        );
        approximate.cost_source = source;
        let mut ceiling = entry(
            "2",
            "2026-10-03T11:00:00Z",
            "prima",
            "mimo",
            1000,
            None,
            100,
            Some(0.010),
        );
        ceiling.cost_source = CostSource::Estimated;

        let total = total(&[approximate, ceiling]);
        assert_eq!(total.approximate_calls, 1, "the one that is not a bound");
        assert_eq!(total.estimated_calls, 1, "and the one that is");
    }

    #[test]
    fn the_hit_rate_only_counts_calls_that_reported_a_split() {
        let entries = vec![
            entry(
                "1",
                "2026-10-03T10:00:00Z",
                "p",
                "m",
                1000,
                Some(1000),
                1,
                Some(0.0),
            ),
            entry(
                "2",
                "2026-10-03T10:01:00Z",
                "p",
                "m",
                9000,
                None,
                1,
                Some(0.0),
            ),
        ];
        assert_eq!(total(&entries).hit_rate(), Some(1.0));
    }

    #[test]
    fn grouping_by_day_and_by_model() {
        let entries = vec![
            entry("1", "2026-10-02T23:00:00Z", "p", "a", 1, None, 1, Some(1.0)),
            entry("2", "2026-10-03T01:00:00Z", "p", "b", 1, None, 1, Some(2.0)),
            entry("3", "2026-10-03T02:00:00Z", "p", "b", 1, None, 1, Some(3.0)),
        ];
        let days = summarize(&entries, GroupBy::Day);
        assert_eq!(
            days.iter()
                .map(|r| (r.key.as_str(), r.calls))
                .collect::<Vec<_>>(),
            vec![("2026-10-02", 1), ("2026-10-03", 2)]
        );
        let models = summarize(&entries, GroupBy::Model);
        assert_eq!(
            models.iter().find(|r| r.key == "p/b").unwrap().cost_usd,
            5.0
        );
    }

    /// A timestamp belongs to the day it has in the reader's offset, not
    /// necessarily to the UTC date its string starts with.
    #[test]
    fn local_day_uses_the_readers_utc_offset() {
        let offset = chrono::FixedOffset::east_opt(3600).unwrap();
        assert_eq!(
            local_day("2026-11-03T23:30:00Z", &offset).as_deref(),
            Some("2026-11-04")
        );
        assert_eq!(
            local_day("2026-11-03T22:59:00Z", &offset).as_deref(),
            Some("2026-11-03")
        );
        assert_eq!(local_day("not-a-timestamp", &offset), None);
    }

    #[test]
    fn local_period_and_day_grouping_use_the_supplied_zone() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        let entries = vec![
            entry("before", "2026-11-03T22:59:00Z", "p", "m", 1, None, 1, Some(0.01)),
            entry("today", "2026-11-03T23:30:00Z", "p", "m", 1, None, 1, Some(0.02)),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-04T00:45:00+01:00")
            .unwrap()
            .with_timezone(&zone);
        let selected = entries_in_period_in_zone(&entries, Period::Today, now, &zone);
        let ids: Vec<&str> = selected.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["today"]);
        let days = summarize_with_day(&selected, GroupBy::Day, |entry| {
            local_day(&entry.ts, &zone).unwrap_or_else(|| "undated".to_string())
        });
        assert_eq!(days[0].key, "2026-11-04");
    }

    #[test]
    fn local_period_excludes_the_future_and_all_keeps_everything() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        let entries = vec![
            entry("today", "2026-11-03T23:30:00Z", "p", "m", 1, None, 1, Some(0.01)),
            entry("future", "2026-11-05T00:30:00Z", "p", "m", 1, None, 1, Some(0.02)),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-04T00:45:00+01:00")
            .unwrap()
            .with_timezone(&zone);
        let selected = entries_in_period_in_zone(&entries, Period::Today, now, &zone);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, "today");
        assert_eq!(
            entries_in_period_in_zone(&entries, Period::All, now, &zone).len(),
            2
        );
    }

    #[test]
    fn a_local_month_can_start_in_the_previous_utc_month() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        let entries = vec![
            entry("november", "2026-11-30T22:00:00Z", "p", "m", 1, None, 1, Some(0.01)),
            entry("december", "2026-11-30T23:30:00Z", "p", "m", 1, None, 1, Some(0.02)),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-01T00:30:00+01:00")
            .unwrap()
            .with_timezone(&zone);
        let selected = entries_in_period_in_zone(&entries, Period::Month, now, &zone);
        let ids: Vec<&str> = selected.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["december"]);
        assert_eq!(Period::Month.read_start_day(now.date_naive()), "2026-11-30");
    }

    #[test]
    fn negative_offsets_also_keep_their_local_today() {
        let zone = chrono::FixedOffset::west_opt(8 * 3600).unwrap();
        let entries = vec![
            entry("utc-today-local-yesterday", "2026-11-04T07:30:00Z", "p", "m", 1, None, 1, Some(0.01)),
            entry("local-today", "2026-11-04T08:30:00Z", "p", "m", 1, None, 1, Some(0.02)),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-04T00:45:00-08:00")
            .unwrap()
            .with_timezone(&zone);
        let selected = entries_in_period_in_zone(&entries, Period::Today, now, &zone);
        let ids: Vec<&str> = selected.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["local-today"]);
        assert_eq!(Period::Today.read_start_day(now.date_naive()), "2026-11-03");
    }

    /// Encargo 269, point 4: a priceless line is not automatically a hole.
    #[test]
    fn a_priceless_line_is_classified_before_it_is_counted_as_a_hole() {
        assert_eq!(unpriced_kind("local", "qwen3-coder"), UnpricedKind::Local);
        assert_eq!(unpriced_kind(" Local ", "m"), UnpricedKind::Local);
        assert_eq!(
            unpriced_kind("chatgpt", "gpt-5.2-codex"),
            UnpricedKind::Subscription
        );
        assert_eq!(
            unpriced_kind("openrouter", "muse-ember-1.1:free"),
            UnpricedKind::FreeVariant
        );
        assert_eq!(
            unpriced_kind("openrouter", "MUSE-EMBER:Free"),
            UnpricedKind::FreeVariant,
            "the suffix is read case-insensitively"
        );
        assert_eq!(unpriced_kind("prima", "mimo"), UnpricedKind::Unknown);
        assert_eq!(
            unpriced_kind("local-llm", "m"),
            UnpricedKind::Unknown,
            "a provider merely named like the local one is not it"
        );
        assert_eq!(
            unpriced_kind("chatgpt-api", "m"),
            UnpricedKind::Unknown,
            "the paid API is not the subscription"
        );
    }

    /// Encargo 269, point 4: local and `:free` calls are known zeros, and
    /// subscription calls are their own count — none of them a hole.
    #[test]
    fn known_zeros_and_subscription_calls_are_not_counted_as_holes() {
        let entries = vec![
            entry("priced", "2026-10-03T10:00:00Z", "prima", "mimo", 1, None, 1, Some(0.01)),
            entry("local", "2026-10-03T10:01:00Z", "local", "qwen3", 1, None, 1, None),
            entry("free", "2026-10-03T10:02:00Z", "openrouter", "m:free", 1, None, 1, None),
            entry(
                "plan",
                "2026-10-03T10:03:00Z",
                "chatgpt",
                "gpt-5.2-codex",
                1,
                None,
                1,
                None,
            ),
            entry(
                "hole",
                "2026-10-03T10:04:00Z",
                "prima",
                "sin-precio",
                1,
                None,
                1,
                None,
            ),
        ];
        let total = total(&entries);
        assert_eq!(total.calls, 5);
        assert!((total.cost_usd - 0.01).abs() < 1e-9);
        assert_eq!(total.unpriced_calls, 1, "only the real hole: {total:?}");
        assert_eq!(total.subscription_calls, 1, "{total:?}");
        let rows = summarize(&entries, GroupBy::Model);
        let local = rows.iter().find(|r| r.key == "local/qwen3").unwrap();
        assert_eq!(local.unpriced_calls, 0, "local is a known zero, not a hole");
        assert_eq!(local.subscription_calls, 0);
        let free = rows.iter().find(|r| r.key == "openrouter/m:free").unwrap();
        assert_eq!(free.unpriced_calls, 0, "a :free variant is a known zero");
        let plan = rows
            .iter()
            .find(|r| r.key == "chatgpt/gpt-5.2-codex")
            .unwrap();
        assert_eq!(plan.unpriced_calls, 0);
        assert_eq!(plan.subscription_calls, 1);
    }

    /// Encargo 269, point 5: the screen can name the pairs that are real holes.
    #[test]
    fn unpriced_pairs_names_the_holes_and_not_the_known_zeros() {
        let entries = vec![
            entry("a", "2026-10-03T10:00:00Z", "prima", "sin-precio", 1, None, 1, None),
            entry("b", "2026-10-03T10:01:00Z", "prima", "sin-precio", 1, None, 1, None),
            entry(
                "c",
                "2026-10-03T10:02:00Z",
                "mistral-1",
                "mistral-5-flash",
                1,
                None,
                1,
                None,
            ),
            entry("d", "2026-10-03T10:03:00Z", "local", "qwen3", 1, None, 1, None),
            entry(
                "e",
                "2026-10-03T10:04:00Z",
                "chatgpt",
                "gpt-5.2-codex",
                1,
                None,
                1,
                None,
            ),
            entry("f", "2026-10-03T10:05:00Z", "openrouter", "m:free", 1, None, 1, None),
            entry("g", "2026-10-03T10:06:00Z", "prima", "mimo", 1, None, 1, Some(0.01)),
        ];
        assert_eq!(
            unpriced_pairs(entries.iter()),
            vec![
                "mistral-1/mistral-5-flash".to_string(),
                "prima/sin-precio".to_string()
            ],
            "distinct, sorted, and only the real holes"
        );
    }

    #[test]
    fn periods_are_selected_by_prefix() {
        let entries = vec![
            entry("1", "2026-09-30T23:00:00Z", "p", "m", 1, None, 1, None),
            entry("2", "2026-10-03T01:00:00Z", "p", "m", 1, None, 1, None),
        ];
        assert_eq!(in_period(&entries, "2026-10").len(), 1);
        assert_eq!(in_period(&entries, "2026-10-03").len(), 1);
    }

    #[test]
    fn csv_escapes_and_leaves_unknown_cells_empty() {
        let mut e = entry(
            "id1",
            "2026-10-03T10:00:00Z",
            "p",
            "weird,model\"x",
            10,
            None,
            2,
            None,
        );
        e.latency_ms = None;
        let csv = to_csv(&[e]);
        let line = csv.lines().nth(1).unwrap();
        assert!(line.contains("\"weird,model\"\"x\""), "{line}");
        assert!(line.contains(",unknown,"), "{line}");
        assert!(csv
            .lines()
            .next()
            .unwrap()
            .starts_with("time,surface,session"));
    }

    #[test]
    fn an_old_line_without_the_newer_fields_still_reads() {
        let old = r#"{"id":"x","ts":"2026-10-03T10:00:00Z","surface":"tui","session_id":"s","provider":"p","model":"m","input_tokens":5,"output_tokens":1}"#;
        let e: LedgerEntry = serde_json::from_str(old).unwrap();
        assert_eq!(e.cost_source, CostSource::Unknown);
        assert_eq!(e.cached_input_tokens, None);
        assert!(!e.subagent);
        assert_eq!(e.parent_session, None);
    }

    /// A sub-agent's call carries its own session; the conversation it was
    /// launched from travels with it, because the other end of a sync is a
    /// server that has none of this machine's session files.
    #[test]
    fn a_subagents_parent_session_is_written_and_read_back() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        let mut child = entry(
            "child",
            "2026-10-03T10:00:00Z",
            "p",
            "m",
            10,
            None,
            1,
            Some(0.5),
        );
        child.subagent = true;
        child.session_id = "sub-1".into();
        child.parent_session = Some("parent-1".into());
        ledger.append(&child).unwrap();

        let read = ledger.read_all();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].parent_session.as_deref(), Some("parent-1"));

        let line = std::fs::read_to_string(dir.path().join("2026-10.jsonl")).unwrap();
        assert!(
            line.contains("\"parent_session\":\"parent-1\""),
            "the parent must be in the line itself, not inferred later: {line}"
        );
    }

    /// Uploading the same batch twice — a retry after a timeout the server had
    /// already answered — must leave each call in the book once.
    #[test]
    fn a_batch_of_entries_counts_each_call_once_even_if_sent_twice() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        let batch = vec![
            entry(
                "a",
                "2026-10-03T10:00:00Z",
                "p",
                "m",
                10,
                None,
                1,
                Some(0.5),
            ),
            entry(
                "b",
                "2026-10-03T10:01:00Z",
                "p",
                "m",
                10,
                None,
                1,
                Some(0.5),
            ),
        ];
        assert_eq!(ledger.append_new(&batch).unwrap(), 2, "both are new");
        assert_eq!(
            ledger.append_new(&batch).unwrap(),
            0,
            "the second upload adds nothing"
        );
        assert_eq!(ledger.read_all().len(), 2);

        // A batch that mixes new and known calls adds only the new ones.
        let mut third = entry(
            "c",
            "2026-10-03T10:02:00Z",
            "p",
            "m",
            10,
            None,
            1,
            Some(0.5),
        );
        third.session_id = "otra".into();
        let mixed = vec![
            entry(
                "b",
                "2026-10-03T10:01:00Z",
                "p",
                "m",
                10,
                None,
                1,
                Some(0.5),
            ),
            third,
        ];
        assert_eq!(ledger.append_new(&mixed).unwrap(), 1);
        let ids: Vec<String> = ledger.read_all().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, vec!["a", "b", "c"]);
    }

    /// A batch is written into as few month files as it belongs to, and the
    /// count it answers is what the uploader reports as accepted.
    #[test]
    fn a_batch_spanning_two_months_lands_in_both_files() {
        let dir = tmp();
        let ledger = Ledger::new(dir.path());
        let batch = vec![
            entry("sep", "2026-09-30T23:00:00Z", "p", "m", 1, None, 1, None),
            entry("oct", "2026-10-01T01:00:00Z", "p", "m", 1, None, 1, None),
        ];
        assert_eq!(ledger.append_new(&batch).unwrap(), 2);
        assert_eq!(ledger.read_month("2026-09").len(), 1);
        assert_eq!(ledger.read_month("2026-10").len(), 1);
    }

    // ---- pricing ------------------------------------------------------

    const RATES: ModelCost = ModelCost {
        input: 0.435,
        output: 0.87,
        cache_read: Some(0.0036),
        cache_write: Some(0.435),
    };

    #[test]
    fn a_known_split_prices_exactly() {
        let usage = TokenUsage {
            input: 27_391,
            output: 200,
            cached_input: Some(26_816),
            cache_write_input: Some(512),
        };
        let (usd, source) = price_with(Some(RATES), &usage);
        assert_eq!(source, CostSource::Computed);
        // 63 fresh × 0.435 + 26816 cached × 0.0036 + 512 written × 0.435
        // + 200 out × 0.87, per million = $0.000520663.
        assert!((usd.unwrap() - 0.000_520_663).abs() < 1e-9, "{usd:?}");
    }

    #[test]
    fn a_missing_split_is_a_maximum_not_the_bill() {
        let usage = TokenUsage {
            input: 27_391,
            output: 200,
            cached_input: None,
            cache_write_input: None,
        };
        let (usd, source) = price_with(Some(RATES), &usage);
        assert_eq!(source, CostSource::Estimated);
        assert!(usd.unwrap() > 0.01);
    }

    #[test]
    fn no_price_means_no_cost_at_all() {
        let (usd, source) = price_with(
            None,
            &TokenUsage {
                input: 5,
                output: 1,
                cached_input: None,
                cache_write_input: None,
            },
        );
        assert_eq!((usd, source), (None, CostSource::Unknown));
    }

    #[test]
    fn recording_with_nothing_active_writes_nothing() {
        deactivate();
        let dir = tmp();
        record(&entry(
            "x",
            "2026-10-03T10:00:00Z",
            "p",
            "m",
            1,
            None,
            1,
            None,
        ));
        assert!(Ledger::new(dir.path()).read_all().is_empty());
        assert!(active().is_none());
    }

    #[test]
    fn images_and_video_are_told_apart_and_summed_separately() {
        let mut image = entry(
            "img",
            "2026-10-03T10:00:00Z",
            "fal",
            "muse",
            0,
            None,
            0,
            Some(0.011),
        );
        image.modality = Modality::Image;
        image.units = Some(1.0);
        image.unit = Some("image".into());
        let llm = entry(
            "llm",
            "2026-10-03T10:01:00Z",
            "prima",
            "mimo",
            1000,
            None,
            10,
            Some(0.002),
        );
        let rows = summarize(&[image.clone(), llm], GroupBy::Modality);
        let by = |k: &str| rows.iter().find(|r| r.key == k).unwrap().cost_usd;
        assert!((by("image") - 0.011).abs() < 1e-9);
        assert!((by("llm") - 0.002).abs() < 1e-9);
        let csv = to_csv(&[image]);
        assert!(csv.lines().next().unwrap().contains("modality,units,unit"));
        assert!(
            csv.lines().nth(1).unwrap().contains(",image,1,image,"),
            "{csv}"
        );
    }

    /// Voice is billed in minutes and kept apart from the tokens: a row that
    /// sums audio minutes must not add them to an input-token count.
    #[test]
    fn audio_minutes_are_summed_in_their_own_column() {
        let mut voice = entry(
            "v1",
            "2026-10-03T10:00:00Z",
            "mistral",
            "voxtral-mini-transcribe-3",
            0,
            None,
            0,
            Some(0.00525),
        );
        voice.modality = Modality::Audio;
        voice.units = Some(1.5);
        voice.unit = Some("minute".into());
        let llm = entry(
            "l1",
            "2026-10-03T10:01:00Z",
            "prima",
            "mimo",
            1000,
            None,
            10,
            Some(0.002),
        );
        let rows = summarize(&[voice.clone(), llm.clone()], GroupBy::Provider);
        let voice_row = rows.iter().find(|row| row.key == "mistral").unwrap();
        assert!((voice_row.minutes - 1.5).abs() < 1e-9);
        assert_eq!(voice_row.input_tokens, 0);
        let total = total(&[voice, llm]);
        assert!((total.minutes - 1.5).abs() < 1e-9, "the total keeps them too");
        assert_eq!(total.input_tokens, 1000, "and the tokens are untouched");
    }

    #[test]
    fn a_line_from_before_modalities_existed_is_an_llm_call() {
        let old = r#"{"id":"x","ts":"2026-10-03T10:00:00Z","surface":"tui","session_id":"s","provider":"p","model":"m","input_tokens":5,"output_tokens":1}"#;
        let e: LedgerEntry = serde_json::from_str(old).unwrap();
        assert_eq!(e.modality, Modality::Llm);
        assert_eq!(e.units, None);
    }

    /// The ledger is on unless someone says otherwise: a server that quietly
    /// kept no book is how a whole surface's spend went unrecorded.
    #[test]
    fn the_ledger_is_on_unless_the_process_says_off() {
        // Read through the same helper the server uses, with the variable the
        // helper reads. Restored afterwards: this is the process environment.
        let previous = std::env::var("BLAZER_LEDGER").ok();
        std::env::remove_var("BLAZER_LEDGER");
        assert!(ledger_enabled(), "unset means on");
        for on in ["on", "1", "true", "yes", ""] {
            std::env::set_var("BLAZER_LEDGER", on);
            assert!(ledger_enabled(), "{on:?} is not an opt-out");
        }
        for off in ["off", "OFF", "0", "false", "no", " off "] {
            std::env::set_var("BLAZER_LEDGER", off);
            assert!(!ledger_enabled(), "{off:?} turns it off");
        }
        match previous {
            Some(value) => std::env::set_var("BLAZER_LEDGER", value),
            None => std::env::remove_var("BLAZER_LEDGER"),
        }
    }
}
