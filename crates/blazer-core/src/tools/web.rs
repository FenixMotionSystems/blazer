use serde_json::Value;
use std::net::IpAddr;

use futures::future::BoxFuture;

const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const MAX_BATCHED_QUERIES: usize = 5;
/// A highlight is a snippet for deciding whether a page is worth fetching, and
/// `web_fetch` is what reads it. Exa returns them at whatever length it likes —
/// measured at 1.6k to 3.8k characters of raw page text apiece, one of them a
/// schema.org JSON-LD blob — so three searches buried a 4k-token conversation
/// under 93k tokens of page dumps. Budgeted here, at the point they enter the
/// context.
const MAX_HIGHLIGHT_CHARS: usize = 700;
/// How many hits get a snippet. The rest stay listed with title and URL — they
/// are what the model picks from, and hiding them would narrow the search
/// without saying so — but they do not each pay a snippet's worth of context.
const HIGHLIGHTED_HITS: usize = 8;
const DEFAULT_FILTER_MIN_RESULTS: usize = 8;
const DEFAULT_FILTER_KEEP: usize = 8;
const MAX_BATCHED_URLS: usize = 4;
const AUTO_TO_FILE_CHARS: usize = 8_000;
const TO_FILE_HEAD_LINES: usize = 40;
const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
const HONEST_UA: &str = "Blazer/0.1";

/// Returns `true` for IPs that must be blocked in SSRF-protected mode:
/// loopback, private (RFC 1918 + ULA), link-local, and unspecified.
fn is_blocked_host_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()           // 127.0.0.0/8
                || v4.is_private()     // 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16
                || v4.is_link_local()  // 169.254.0.0/16
                || v4.is_unspecified() // 0.0.0.0
        }
        IpAddr::V6(v6) => {
            v6.to_ipv4_mapped().is_some_and(|v4| is_blocked_host_ip(IpAddr::V4(v4)))
                || v6.is_loopback()           // ::1
                || v6.is_unicast_link_local()  // fe80::/10
                || v6.is_unspecified() // ::
                || v6.is_unique_local() // fc00::/7 (ULA)
        }
    }
}

/// The guard's switch. On unless an operator says `BLAZER_BLOCK_PRIVATE_FETCH=0`
/// (or `false`) on purpose: a fetch that can reach loopback, the LAN or the
/// cloud metadata service is an SSRF hole, and a missing variable must not be
/// the thing that opens it.
fn ssrf_blocking_from(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(str::trim),
        Some(value) if value == "0" || value.eq_ignore_ascii_case("false")
    )
}

fn ssrf_protection_enabled() -> bool {
    ssrf_blocking_from(std::env::var("BLAZER_BLOCK_PRIVATE_FETCH").ok().as_deref())
}

/// Check whether a URL targets a blocked host (SSRF guard).
/// Active by default; `BLAZER_BLOCK_PRIVATE_FETCH=0` turns it off.
fn check_ssrf(url: &reqwest::Url) -> anyhow::Result<()> {
    check_ssrf_with(url, ssrf_protection_enabled())
}

fn check_ssrf_with(url: &reqwest::Url, blocking: bool) -> anyhow::Result<()> {
    if blocking {
        let host = url
            .host_str()
            .ok_or_else(|| anyhow::anyhow!("URL has no host"))?;
        // Fast-path: reject obvious loopback hostnames
        if host == "localhost" || host == "0.0.0.0" || host == "[::1]" || host == "::1" {
            return Err(anyhow::anyhow!(
                "SSRF blocked: '{}' resolves to a private/loopback address",
                host
            ));
        }
        use std::net::ToSocketAddrs;
        let addrs = format!("{}:0", host)
            .to_socket_addrs()
            .map_err(|e| anyhow::anyhow!("DNS resolution failed for '{}': {}", host, e))?;
        for addr in addrs {
            if is_blocked_host_ip(addr.ip()) {
                return Err(anyhow::anyhow!(
                    "SSRF blocked: '{}' resolves to {} which is a private/loopback/link-local address",
                    host,
                    addr.ip()
                ));
            }
        }
    }
    Ok(())
}

// Removed from this history: it came from another project and was rewritten later.

fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_lowercase();
    let start = lower.find("<title>")?;
    let end_rel = lower[start + 7..].find("</title>")?;
    let content_start = start + 7;
    let content_end = content_start + end_rel;
    // These byte offsets are into `lower`. to_lowercase() can change a string's byte
    // length (e.g. 'İ' U+0130 → "i̇"), so with such a char before/in the title they
    // may not align to `html` — a raw slice could land mid-char and panic on a real
    // web page. Prefer the original-case slice when it lines up; fall back to the
    // boundary-safe lowercased slice otherwise.
    let content = html
        .get(content_start..content_end)
        .unwrap_or(&lower[content_start..content_end]);
    Some(content.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Cap fetched page content at `max_chars`, cutting where it means something.
///
/// This is prose on its way into the model's context, so a raw
/// `chars().take(n)` ending mid-word reads as a broken fetch rather than a
/// shortened one. The budget stays in characters — the byte offset of the
/// character cap is what the boundary search is given.
pub fn truncate_chars(value: String, max_chars: usize) -> String {
    if max_chars == 0 || value.chars().count() <= max_chars {
        return value;
    }
    let cap_bytes = value
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(value.len());
    format!(
        "{}…",
        blazer_common::text::truncate_on_boundary(&value, cap_bytes).trim_end()
    )
}

fn fetch_accept_header(format: &str) -> &'static str {
    match format {
        "markdown" => {
            "text/markdown;q=1.0, text/x-markdown;q=0.9, text/plain;q=0.8, text/html;q=0.7, */*;q=0.1"
        }
        "text" => "text/plain;q=1.0, text/markdown;q=0.9, text/html;q=0.8, */*;q=0.1",
        "html" => "text/html;q=1.0, application/xhtml+xml;q=0.9, text/plain;q=0.8, text/markdown;q=0.7, */*;q=0.1",
        _ => "text/html,application/xhtml+xml,text/markdown,text/plain,application/json;q=0.9,*/*;q=0.5",
    }
}

async fn send_fetch_request(
    client: &reqwest::Client,
    url: &reqwest::Url,
    format: &str,
    user_agent: &str,
) -> anyhow::Result<reqwest::Response> {
    Ok(client
        .get(url.clone())
        .header(reqwest::header::USER_AGENT, user_agent)
        .header(reqwest::header::ACCEPT, fetch_accept_header(format))
        .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
        .send()
        .await?)
}

// =============================================================================
// Search providers
// =============================================================================

/// A search backend we know how to talk to.
///
/// The point of the enum is the waterfall: these are all free-tier accounts
/// with small monthly allowances, so the useful capacity is the SUM of them,
/// reached by falling through as each one runs dry — not by picking a winner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SearchProvider {
    Exa,
    Parallel,
    Tavily,
}

impl SearchProvider {
    pub fn id(self) -> &'static str {
        match self {
            SearchProvider::Exa => "exa",
            SearchProvider::Parallel => "parallel",
            SearchProvider::Tavily => "tavily",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "exa" => Some(SearchProvider::Exa),
            "parallel" => Some(SearchProvider::Parallel),
            "tavily" => Some(SearchProvider::Tavily),
            _ => None,
        }
    }

    /// The tiers this provider sells, cheapest first. Empty means it has no
    /// tier to choose — Exa picks neural or keyword by itself.
    pub fn tiers(self) -> &'static [&'static str] {
        match self {
            SearchProvider::Parallel => &["turbo", "base", "advanced"],
            SearchProvider::Tavily => &["basic", "advanced"],
            SearchProvider::Exa => &[],
        }
    }

    /// When an exhausted allowance comes back. Tavily and Parallel reset on a
    /// calendar month; a single retry window for everyone would be wrong for
    /// whichever provider it was not written for.
    pub fn quota_window(self) -> QuotaWindow {
        match self {
            SearchProvider::Exa | SearchProvider::Parallel | SearchProvider::Tavily => {
                QuotaWindow::Monthly
            }
        }
    }
}

/// How long an exhausted provider stays out of the rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaWindow {
    Daily,
    Monthly,
}

impl QuotaWindow {
    /// How long to wait before asking this provider again.
    ///
    /// Deliberately a backoff and not a date. Nobody publishes whether the
    /// month rolls over on the 1st or on the account's anniversary, so a
    /// computed "next month" would be a guess that locks out a working
    /// allowance for weeks. Backing off a few hours stops the hammering — the
    /// actual goal — and costs at most a handful of failed requests a day,
    /// which consume no allowance because there is none left to consume.
    pub fn retry_after(self) -> std::time::Duration {
        match self {
            QuotaWindow::Daily => std::time::Duration::from_secs(60 * 60),
            QuotaWindow::Monthly => std::time::Duration::from_secs(6 * 60 * 60),
        }
    }
}

/// Providers known to be out of allowance, and when to ask again.
///
/// Process-wide on purpose: a free tier belongs to the account, not to one
/// agent. Keeping this per-executor would have every concurrent session
/// rediscover the same exhaustion, one wasted request each.
///
/// In memory only. Persisting it would save exactly one failed request per
/// restart per provider, which is not worth threading a path through the
/// process — and the loss is self-correcting either way.
static EXHAUSTED_UNTIL: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<SearchProvider, std::time::Instant>>,
> = std::sync::OnceLock::new();

fn exhausted_map(
) -> &'static std::sync::Mutex<std::collections::HashMap<SearchProvider, std::time::Instant>> {
    EXHAUSTED_UNTIL.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Take this provider out of the chain until its backoff elapses.
pub fn mark_exhausted(provider: SearchProvider) {
    let until = std::time::Instant::now() + provider.quota_window().retry_after();
    exhausted_map().lock().unwrap().insert(provider, until);
}

/// True while the provider is still inside its backoff.
pub fn is_exhausted(provider: SearchProvider) -> bool {
    let mut map = exhausted_map().lock().unwrap();
    match map.get(&provider) {
        Some(until) if *until > std::time::Instant::now() => true,
        // The window elapsed: forget it rather than leave a stale entry that
        // would be re-read on every search.
        Some(_) => {
            map.remove(&provider);
            false
        }
        None => false,
    }
}

/// Mark with an explicit deadline. Tests only: the expiry path cannot be
/// exercised by waiting six hours.
#[cfg(test)]
fn mark_exhausted_until(provider: SearchProvider, until: std::time::Instant) {
    exhausted_map().lock().unwrap().insert(provider, until);
}

#[cfg(test)]
mod exhaustion_tests {
    use super::*;

    // The map is process-wide and the suite runs in parallel, so these take a
    // lock rather than relying on each test happening to claim a different
    // provider — that only held while nobody added a fourth test.
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn exclusive() -> std::sync::MutexGuard<'static, ()> {
        let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        exhausted_map().lock().unwrap().clear();
        guard
    }

    #[test]
    fn a_spent_provider_leaves_the_chain_without_taking_the_others() {
        let _guard = exclusive();
        mark_exhausted(SearchProvider::Tavily);
        assert!(is_exhausted(SearchProvider::Tavily));
        assert!(
            !is_exhausted(SearchProvider::Exa),
            "one spent allowance must not disable the rest of the chain"
        );
    }

    #[test]
    fn a_lapsed_backoff_returns_the_provider_and_forgets_the_entry() {
        let _guard = exclusive();
        let past = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .expect("a second ago");
        mark_exhausted_until(SearchProvider::Parallel, past);
        assert!(!is_exhausted(SearchProvider::Parallel));
        assert!(
            !exhausted_map()
                .lock()
                .unwrap()
                .contains_key(&SearchProvider::Parallel),
            "a lapsed entry is dropped, not re-read on every search"
        );
    }

    #[tokio::test]
    async fn everything_spent_says_so_instead_of_blaming_the_last_error() {
        // Two ways to end with nothing, and they call for different actions:
        // wait for the allowances to reset, or go fix something. Reaching this
        // needs no network — every provider is skipped before a request.
        let _guard = exclusive();
        let keys = SearchKeys::new()
            .with(SearchProvider::Parallel, "p")
            .with(SearchProvider::Exa, "e")
            .with(SearchProvider::Tavily, "t");
        for provider in [
            SearchProvider::Parallel,
            SearchProvider::Exa,
            SearchProvider::Tavily,
        ] {
            mark_exhausted(provider);
        }
        let error = web_search(&serde_json::json!({"query": "q"}), &keys, None, None)
            .await
            .expect_err("nothing left to ask");
        let message = error.to_string();
        assert!(
            message.contains("allowance"),
            "should name the allowance, not a stale HTTP error: {message}"
        );
        exhausted_map().lock().unwrap().clear();
    }

    #[test]
    fn the_monthly_backoff_is_hours_not_weeks() {
        // Locking a provider out until a guessed reset date would cost weeks of
        // a working allowance whenever the guess is wrong.
        let wait = QuotaWindow::Monthly.retry_after();
        assert!(wait <= std::time::Duration::from_secs(24 * 60 * 60));
        assert!(wait >= std::time::Duration::from_secs(60 * 60));
    }
}

/// The providers we hold a key for, in the order the waterfall tries them.
///
/// Order is the caller's, not ours: which allowance to spend first is a policy
/// question (biggest free tier? cheapest? best results?) and belongs in config,
/// not in a match arm here.
#[derive(Debug, Clone, Default)]
pub struct SearchKeys {
    entries: Vec<(SearchProvider, String, Option<String>)>,
}

impl SearchKeys {
    pub fn new() -> Self {
        Self::default()
    }

    /// Blank keys are dropped rather than stored: an empty string in a config
    /// file means "not set", and a provider we cannot authenticate against is
    /// not a fallback, it is a guaranteed failure one step down the chain.
    /// A second key for a provider already present replaces the first.
    pub fn with(self, provider: SearchProvider, key: &str) -> Self {
        self.with_tier(provider, key, None)
    }

    /// Same, naming which tier to buy.
    ///
    /// The tier is money, not taste: Parallel's `turbo` is $1 per thousand and
    /// `advanced` is $5, so on a $5/month allowance that word is the difference
    /// between five thousand searches and one thousand. `None` takes the
    /// provider's cheapest sensible default rather than its best, because these
    /// are free-tier accounts and running out is the failure that matters.
    pub fn with_tier(mut self, provider: SearchProvider, key: &str, tier: Option<&str>) -> Self {
        let key = key.trim();
        if key.is_empty() {
            return self;
        }
        let tier = tier
            .map(str::trim)
            .filter(|tier| !tier.is_empty())
            .map(str::to_string);
        self.entries.retain(|(known, _, _)| *known != provider);
        self.entries.push((provider, key.to_string(), tier));
        self
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The chain, in order.
    pub fn chain(&self) -> impl Iterator<Item = (SearchProvider, &str, Option<&str>)> {
        self.entries
            .iter()
            .map(|(provider, key, tier)| (*provider, key.as_str(), tier.as_deref()))
    }

    pub fn key_for(&self, provider: SearchProvider) -> Option<&str> {
        self.entries
            .iter()
            .find(|(known, _, _)| *known == provider)
            .map(|(_, key, _)| key.as_str())
    }
}

#[cfg(test)]
mod search_keys_tests {
    use super::*;

    #[test]
    fn the_chain_keeps_the_order_it_was_given() {
        // Which allowance to spend first is policy — biggest free tier, or
        // cheapest, or best results — so the type must not reorder it.
        let keys = SearchKeys::new()
            .with(SearchProvider::Parallel, "p")
            .with(SearchProvider::Exa, "e")
            .with(SearchProvider::Tavily, "t");
        let order: Vec<_> = keys.chain().map(|(p, _, _)| p.id()).collect();
        assert_eq!(order, vec!["parallel", "exa", "tavily"]);
    }

    #[test]
    fn a_blank_key_is_not_a_provider() {
        // An empty string in a config file means "not set". Keeping it would
        // put a guaranteed 401 in the middle of the chain.
        let keys = SearchKeys::new()
            .with(SearchProvider::Exa, "   ")
            .with(SearchProvider::Parallel, "p");
        assert_eq!(keys.chain().count(), 1);
        assert_eq!(keys.key_for(SearchProvider::Exa), None);
    }

    #[test]
    fn the_later_key_for_a_provider_wins() {
        // The stored runtime key overrides the one from the config file, and
        // that precedence is expressed by adding it second.
        let keys = SearchKeys::new()
            .with(SearchProvider::Exa, "from-config")
            .with(SearchProvider::Exa, "from-store");
        assert_eq!(keys.key_for(SearchProvider::Exa), Some("from-store"));
        assert_eq!(keys.chain().count(), 1);
    }

    #[test]
    fn a_tier_travels_with_the_provider_that_charges_for_it() {
        // The tier is money: Parallel's turbo is $1 per thousand and advanced
        // is $5, so on a fixed monthly allowance it decides how many searches
        // exist at all. It belongs beside the key, not in a global setting that
        // would apply one provider's vocabulary to another.
        let keys = SearchKeys::new()
            .with_tier(SearchProvider::Parallel, "p", Some("advanced"))
            .with(SearchProvider::Tavily, "t");
        let tiers: Vec<_> = keys.chain().map(|(p, _, tier)| (p.id(), tier)).collect();
        assert_eq!(
            tiers,
            vec![("parallel", Some("advanced")), ("tavily", None)],
            "an unset tier stays unset so the adapter can pick its cheap default"
        );
    }

    #[test]
    fn a_blank_tier_is_the_same_as_not_saying() {
        let keys = SearchKeys::new().with_tier(SearchProvider::Parallel, "p", Some("  "));
        assert_eq!(keys.chain().next().unwrap().2, None);
    }

    #[test]
    fn an_unknown_provider_name_is_rejected_not_guessed() {
        assert_eq!(
            SearchProvider::parse("Parallel"),
            Some(SearchProvider::Parallel)
        );
        assert_eq!(
            SearchProvider::parse(" tavily "),
            Some(SearchProvider::Tavily)
        );
        assert_eq!(SearchProvider::parse("brave"), None);
    }
}

/// What a failed search means for the rest of the chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFailure {
    /// The month's allowance is gone. Stop asking until the window resets.
    Exhausted,
    /// A hiccup, a bad key, a bad day. Fall through now, ask again next time.
    Transient,
}

/// Run every query against one provider and return its merged hits.
///
/// Each provider gets the whole batch rather than one query at a time, so the
/// ones that accept an array (Parallel) can answer in a single round trip while
/// the ones that do not (Exa, Tavily) loop internally.
async fn search_one_provider(
    provider: SearchProvider,
    api_key: &str,
    tier: Option<&str>,
    queries: &[String],
    max_results: usize,
    goal: Option<&str>,
    batched: bool,
) -> std::result::Result<Vec<WebSearchHit>, SearchError> {
    let mut merged: Vec<WebSearchHit> = Vec::new();
    match provider {
        SearchProvider::Exa => {
            for query in queries {
                let hits = search_exa_rest_hits(query, max_results, api_key).await?;
                extend_merged(batched, &mut merged, hits);
            }
        }
        SearchProvider::Parallel => {
            let hits = search_parallel_hits(queries, max_results, goal, tier, api_key).await?;
            extend_merged(batched, &mut merged, hits);
        }
        SearchProvider::Tavily => {
            for query in queries {
                let hits = search_tavily_hits(query, max_results, tier, api_key).await?;
                extend_merged(batched, &mut merged, hits);
            }
        }
    }
    Ok(merged)
}

/// A search that failed, carrying what that means for the rest of the chain.
#[derive(Debug)]
pub struct SearchError {
    pub failure: SearchFailure,
    pub message: String,
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SearchError {}

impl From<reqwest::Error> for SearchError {
    /// A network error says nothing about the allowance: DNS, TLS and timeouts
    /// are all reasons to try again, never reasons to write a provider off.
    fn from(error: reqwest::Error) -> Self {
        SearchError {
            failure: SearchFailure::Transient,
            message: error.to_string(),
        }
    }
}

/// Turn a non-2xx response into an error that knows whether the allowance is
/// gone. Shared so every provider reads its own refusal the same way.
async fn search_error_from(provider: SearchProvider, response: reqwest::Response) -> SearchError {
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    SearchError {
        failure: classify_search_failure(status, &body),
        message: format!(
            "{} search returned HTTP {}: {}",
            provider.id(),
            status,
            body
        ),
    }
}

/// Read a failed response and decide whether this provider is done for the
/// month or just having a moment.
///
/// The status code is contract; the body text is not. `402 Payment Required`
/// means one thing forever, but nothing stops Tavily changing
/// `"insufficient credits"` to `"credit balance depleted"` without notice — so
/// the body is a strong hint layered on the code, never the sole evidence.
///
/// When it is genuinely unclear, the answer is `Transient`, and the asymmetry
/// is the whole reason: calling a working provider exhausted costs a month of
/// its free allowance, while calling an exhausted one transient costs one
/// failed request that fails again and falls through. Cheap mistake, expensive
/// mistake — lean towards the cheap one.
pub fn classify_search_failure(status: u16, body: &str) -> SearchFailure {
    // Unambiguous: the account cannot pay for this call.
    if status == 402 {
        return SearchFailure::Exhausted;
    }
    // A rejected key is not an empty wallet. Marking it exhausted would ignore
    // the provider for a month after the user pastes a working key.
    if status == 401 || status == 403 {
        return SearchFailure::Transient;
    }
    if status == 429 {
        let body = body.to_ascii_lowercase();
        // "Too many per second" and "none left this month" share a status code.
        let paced = ["rate limit", "too many requests", "per second", "slow down"]
            .iter()
            .any(|needle| body.contains(needle));
        if paced {
            return SearchFailure::Transient;
        }
        let spent = [
            "quota",
            "credit",
            "insufficient",
            "monthly",
            "allowance",
            "usage limit",
            "plan limit",
        ]
        .iter()
        .any(|needle| body.contains(needle));
        if spent {
            return SearchFailure::Exhausted;
        }
    }
    SearchFailure::Transient
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    #[test]
    fn payment_required_is_the_one_unambiguous_answer() {
        assert_eq!(
            classify_search_failure(402, ""),
            SearchFailure::Exhausted,
            "402 needs no body to be understood"
        );
    }

    #[test]
    fn a_rejected_key_is_not_an_empty_wallet() {
        // Marking this exhausted would keep ignoring the provider for a month
        // after the user pastes a working key.
        assert_eq!(
            classify_search_failure(401, "invalid api key"),
            SearchFailure::Transient
        );
        assert_eq!(
            classify_search_failure(403, "forbidden"),
            SearchFailure::Transient
        );
    }

    #[test]
    fn a_429_is_read_by_what_it_says() {
        assert_eq!(
            classify_search_failure(429, "Rate limit exceeded, retry in 1s"),
            SearchFailure::Transient,
            "going too fast is not running out"
        );
        assert_eq!(
            classify_search_failure(429, "Monthly quota exceeded"),
            SearchFailure::Exhausted
        );
        assert_eq!(
            classify_search_failure(429, "insufficient credits remaining"),
            SearchFailure::Exhausted
        );
    }

    #[test]
    fn an_unreadable_429_is_treated_as_the_cheap_mistake() {
        // The expensive mistake is losing a month of a working allowance. The
        // cheap one is a single request that fails again and falls through.
        assert_eq!(classify_search_failure(429, "{}"), SearchFailure::Transient);
        assert_eq!(
            classify_search_failure(500, "upstream boom"),
            SearchFailure::Transient
        );
        assert_eq!(classify_search_failure(503, ""), SearchFailure::Transient);
    }

    #[test]
    fn the_body_is_read_whatever_case_it_arrives_in() {
        assert_eq!(
            classify_search_failure(429, "MONTHLY QUOTA EXCEEDED"),
            SearchFailure::Exhausted
        );
    }
}

// =============================================================================
// Tavily REST API
// =============================================================================

#[derive(serde::Deserialize)]
struct TavilySearchResponse {
    #[serde(default)]
    results: Vec<TavilySearchResult>,
}

#[derive(serde::Deserialize)]
struct TavilySearchResult {
    url: String,
    #[serde(default)]
    title: Option<String>,
    /// Tavily's snippet. One string, not a list — the only provider here whose
    /// excerpt is singular, and it carries no publication date at all.
    #[serde(default)]
    content: Option<String>,
}

fn tavily_hits_from(response: TavilySearchResponse) -> Vec<WebSearchHit> {
    response
        .results
        .into_iter()
        .map(|result| WebSearchHit {
            title: title_or_host(result.title, &result.url),
            url: result.url,
            // Tavily returns no date. Inventing one from the fetch time would
            // be worse than admitting we do not know.
            published: None,
            highlights: result
                .content
                .map(|content| content.trim().to_string())
                .filter(|content| !content.is_empty())
                .into_iter()
                .collect(),
        })
        .collect()
}

/// One query per request, like Exa.
///
/// `search_depth` stays "basic" deliberately: on Tavily's free allowance a
/// basic search costs one credit and an advanced one costs two, so the default
/// is the difference between 1,000 searches a month and 500. This is the last
/// link of a free-tier chain — reach is worth more here than depth.
async fn search_tavily_hits(
    query: &str,
    max_results: usize,
    tier: Option<&str>,
    api_key: &str,
) -> std::result::Result<Vec<WebSearchHit>, SearchError> {
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "query": query,
        "search_depth": tier.unwrap_or("basic"),
        "max_results": max_results,
    });

    let response = client
        .post("https://api.tavily.com/search")
        .bearer_auth(api_key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await?;

    if !response.status().is_success() {
        return Err(search_error_from(SearchProvider::Tavily, response).await);
    }

    Ok(tavily_hits_from(response.json().await?))
}

#[cfg(test)]
mod tavily_tests {
    use super::*;

    #[test]
    fn the_single_content_string_becomes_the_one_excerpt() {
        let json = r#"{"results":[
            {"url":"https://ti.com/lit/ds/lm5045.pdf",
             "title":"LM5045 data sheet",
             "content":"  Full-bridge PWM controller with integrated drivers  ",
             "score":0.94}
        ]}"#;
        let hits = tavily_hits_from(serde_json::from_str(json).unwrap());
        assert_eq!(
            hits[0].highlights,
            vec!["Full-bridge PWM controller with integrated drivers"]
        );
        assert_eq!(
            hits[0].published, None,
            "Tavily sends no date, and a guessed one would read as fact"
        );
    }

    #[test]
    fn an_empty_content_leaves_no_excerpt_rather_than_a_blank_one() {
        let json = r#"{"results":[{"url":"https://x.dev/a","title":"A","content":"   "}]}"#;
        let hits = tavily_hits_from(serde_json::from_str(json).unwrap());
        assert!(hits[0].highlights.is_empty());
    }
}

// =============================================================================
// Parallel REST API
// =============================================================================

#[derive(serde::Deserialize)]
struct ParallelSearchResponse {
    #[serde(default)]
    results: Vec<ParallelSearchResult>,
}

#[derive(serde::Deserialize)]
struct ParallelSearchResult {
    url: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    publish_date: Option<String>,
    #[serde(default)]
    excerpts: Option<Vec<String>>,
}

/// A readable stand-in when a result arrives without a title: the host, which
/// at least tells the model whose page it is. Shared so every provider degrades
/// the same way instead of one showing "(No title)" and another an empty line.
fn title_or_host(title: Option<String>, url: &str) -> String {
    title
        .map(|title| title.trim().to_string())
        .filter(|title| !title.is_empty() && title != "(No title)")
        .unwrap_or_else(|| {
            url.split("://")
                .nth(1)
                .unwrap_or(url)
                .split('/')
                .next()
                .unwrap_or("(No title)")
                .to_string()
        })
}

fn parallel_hits_from(response: ParallelSearchResponse) -> Vec<WebSearchHit> {
    response
        .results
        .into_iter()
        .map(|result| WebSearchHit {
            title: title_or_host(result.title, &result.url),
            url: result.url,
            published: result
                .publish_date
                .map(|date| date.trim().to_string())
                .filter(|date| !date.is_empty()),
            highlights: result
                .excerpts
                .unwrap_or_default()
                .into_iter()
                .map(|excerpt| excerpt.trim().to_string())
                .filter(|excerpt| !excerpt.is_empty())
                .collect(),
        })
        .collect()
}

/// The request body for Parallel's `/v1/search`. Since the move from beta to
/// GA `max_results` lives under `advanced_settings`; sent at the top level it
/// is a 422, and every search fell through to the next provider.
fn parallel_search_body(
    queries: &[String],
    max_results: usize,
    goal: Option<&str>,
    tier: Option<&str>,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "search_queries": queries,
        "mode": tier.unwrap_or("advanced"),
        "advanced_settings": { "max_results": max_results },
    });
    if let Some(goal) = goal {
        body["objective"] = serde_json::json!(goal);
    }
    body
}

/// One call for every query, which is Parallel's own shape — Exa needs one
/// round trip per query, so the batched path pays N of them.
///
/// `objective` is the same `goal` the filter pass uses. Parallel ranks against
/// it server-side, so on this provider the goal is doing work before the
/// results ever reach us, rather than only after.
async fn search_parallel_hits(
    queries: &[String],
    max_results: usize,
    goal: Option<&str>,
    tier: Option<&str>,
    api_key: &str,
) -> std::result::Result<Vec<WebSearchHit>, SearchError> {
    let client = reqwest::Client::new();
    // `advanced` unless told otherwise: it tops the Artificial Analysis search
    // index, and a thousand searches a month is more than this user spends.
    // `turbo` is a fifth of the price for a few points of accuracy and is one
    // setting away when the month gets tight.
    let body = parallel_search_body(queries, max_results, goal, tier);

    let response = client
        .post("https://api.parallel.ai/v1/search")
        .header("x-api-key", api_key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await?;

    if !response.status().is_success() {
        return Err(search_error_from(SearchProvider::Parallel, response).await);
    }

    Ok(parallel_hits_from(response.json().await?))
}

#[cfg(test)]
mod parallel_tests {
    use super::*;

    #[test]
    fn the_result_count_goes_where_the_ga_api_reads_it() {
        let body = parallel_search_body(&["ucc28251".to_string()], 5, Some("datasheet"), None);
        assert_eq!(body["advanced_settings"]["max_results"], 5);
        assert!(
            body.get("max_results").is_none(),
            "top level is a 422 since GA"
        );
        assert_eq!(body["objective"], "datasheet");
        assert_eq!(body["mode"], "advanced");
    }

    #[test]
    fn a_result_maps_onto_the_shape_every_provider_shares() {
        let json = r#"{"results":[
            {"url":"https://ti.com/lit/ds/ucc28251.pdf",
             "title":"UCC28251 data sheet",
             "publish_date":"2026-02-11",
             "excerpts":["Phase shifted full bridge","  ","Soft start"]}
        ]}"#;
        let hits = parallel_hits_from(serde_json::from_str(json).unwrap());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "UCC28251 data sheet");
        assert_eq!(hits[0].published.as_deref(), Some("2026-02-11"));
        assert_eq!(
            hits[0].highlights,
            vec!["Phase shifted full bridge", "Soft start"],
            "a whitespace-only excerpt is not an excerpt"
        );
    }

    #[test]
    fn a_result_without_a_title_falls_back_to_the_host() {
        // Same degradation Exa already had. Whoever reads the list should be
        // able to tell whose page it is even when the title is missing.
        let json = r#"{"results":[{"url":"https://renesas.com/en/products/isl68137"}]}"#;
        let hits = parallel_hits_from(serde_json::from_str(json).unwrap());
        assert_eq!(hits[0].title, "renesas.com");
        assert!(hits[0].highlights.is_empty());
        assert_eq!(hits[0].published, None);
    }

    #[test]
    fn an_empty_answer_is_not_an_error() {
        // Nothing found and something broke are different outcomes; only the
        // second should reach the model as a failure.
        let hits = parallel_hits_from(serde_json::from_str(r#"{"results":[]}"#).unwrap());
        assert!(hits.is_empty());
    }
}

// =============================================================================
// Exa REST API helpers
// =============================================================================

#[derive(serde::Deserialize, Debug)]
struct ExaSearchResponse {
    results: Vec<ExaSearchResult>,
}

#[derive(serde::Deserialize, Debug)]
struct ExaSearchResult {
    title: Option<String>,
    url: String,
    published_date: Option<String>,
    highlights: Option<Vec<String>>,
}

/// Dedicated prompt for the `web_filter` workload (Zone A filter pass).
/// Version-controlled with the code; Phase 3 may surface it as a skill.
pub const SEARCH_FILTER_PROMPT: &str =
    include_str!("../../../../prompts/research/search_filter.md");

/// One search hit, normalized for merging and (optionally) the filter pass.
#[derive(Debug, Clone)]
pub struct WebSearchHit {
    pub title: String,
    pub url: String,
    pub published: Option<String>,
    pub highlights: Vec<String>,
}

/// One entry of the filter pass answer: which merged hit to keep, and why.
#[derive(Debug, Clone)]
pub struct FilteredHit {
    pub index: usize,
    pub note: String,
}

/// Zone A filter-pass settings (config `[tools.web]`). When `enabled` and the
/// merged result set exceeds `min_results`, a helper call to the `web_filter`
/// workload picks the top `keep` hits. No callable filter → deterministic
/// truncation, never a hard failure.
#[derive(Debug, Clone)]
pub struct WebSearchFilterConfig {
    pub enabled: bool,
    pub min_results: usize,
    pub keep: usize,
}

impl Default for WebSearchFilterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            min_results: DEFAULT_FILTER_MIN_RESULTS,
            keep: DEFAULT_FILTER_KEEP,
        }
    }
}

/// Helper-model hook used by the filter pass. Implemented by the host
/// (blazer-server resolves the `web_filter` workload). `filter` receives the
/// caller's goal, the merged results, and the top-k target; it returns the
/// indices to keep with a one-line relevance note each, in ranking order.
pub trait WebSearchFilterCall: Send + Sync {
    fn filter<'a>(
        &'a self,
        goal: Option<&'a str>,
        results: &'a [WebSearchHit],
        keep: usize,
    ) -> BoxFuture<'a, anyhow::Result<Vec<FilteredHit>>>;
}

async fn search_exa_rest_hits(
    query: &str,
    max_results: usize,
    api_key: &str,
) -> std::result::Result<Vec<WebSearchHit>, SearchError> {
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "query": query,
        "type": "auto",
        "num_results": max_results,
        "contents": {
            "highlights": true
        }
    });

    let response = client
        .post("https://api.exa.ai/search")
        .header("x-api-key", api_key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await?;

    if !response.status().is_success() {
        return Err(search_error_from(SearchProvider::Exa, response).await);
    }

    let json: ExaSearchResponse = response.json().await?;
    Ok(json
        .results
        .into_iter()
        .map(|result| WebSearchHit {
            title: title_or_host(result.title, &result.url),
            url: result.url,
            published: result
                .published_date
                .map(|date| date.trim().to_string())
                .filter(|date| !date.is_empty()),
            highlights: result
                .highlights
                .unwrap_or_default()
                .into_iter()
                .map(|highlight| highlight.trim().to_string())
                .filter(|highlight| !highlight.is_empty())
                .collect(),
        })
        .collect())
}

#[cfg(test)]
mod highlight_budget_tests {
    use super::*;

    fn hit_with(highlight: &str) -> (WebSearchHit, Option<String>) {
        (
            WebSearchHit {
                title: "T".into(),
                url: "https://u".into(),
                published: None,
                highlights: vec![highlight.to_string()],
            },
            None,
        )
    }

    #[test]
    fn a_highlight_is_a_snippet_not_the_whole_page() {
        // Measured on 2026-08-18 from a live session: three web_search calls
        // put 373 KB — about 93k tokens — into a conversation whose actual
        // messages were 4k. Individual highlights ran 1.6k to 3.8k characters
        // of raw page text, one of them a schema.org JSON-LD blob. The MI50
        // spent seven minutes reading it before writing a word.
        //
        // A highlight exists to decide whether the page is worth fetching. The
        // fetch tool is what reads it.
        let long = "dato ".repeat(4000);
        let rendered =
            render_search_output(SearchProvider::Exa, &["q".to_string()], &[hit_with(&long)]);
        assert!(
            rendered.chars().count() < 1_200,
            "one hit should not cost thousands of tokens: {} chars",
            rendered.chars().count()
        );
        assert!(rendered.contains('…'), "and it should say it was shortened");
    }

    #[test]
    fn only_the_top_hits_carry_snippets_the_rest_are_still_listed() {
        // Both halves matter. The bulk of a search result is the snippets, so
        // 24 hits with two apiece is tens of thousands of tokens — but the
        // titles and URLs are what the model picks from, and dropping them to
        // save room would silently narrow the search the user can see.
        //
        // So: everything stays listed, the snippets are rationed.
        let long = "dato ".repeat(200);
        let hits: Vec<_> = (0..24).map(|_| hit_with(&long)).collect();
        let rendered = render_search_output(SearchProvider::Exa, &["q".to_string()], &hits);
        assert_eq!(
            rendered.matches("URL: https://u").count(),
            24,
            "every hit is still there to choose from"
        );
        // Each rendered snippet is truncated and so ends in an ellipsis:
        // counting those counts hits-with-a-snippet, not substrings inside one.
        assert_eq!(
            rendered.matches('…').count(),
            HIGHLIGHTED_HITS,
            "only the top hits pay for a snippet"
        );
    }

    #[test]
    fn a_short_highlight_is_left_exactly_as_it_came() {
        let rendered = render_search_output(
            SearchProvider::Exa,
            &["q".to_string()],
            &[hit_with("corto y útil")],
        );
        assert!(rendered.contains("corto y útil"));
        assert!(!rendered.contains('…'));
    }
}

/// Render merged hits into the web_search output. `notes[i]` is the filter
/// pass's relevance line for hit `i`, if any.
fn render_search_output(
    provider: SearchProvider,
    queries: &[String],
    hits: &[(WebSearchHit, Option<String>)],
) -> String {
    let mut output = String::new();
    output.push_str(&format!("# WebSearch\n- Provider: {}\n", provider.id()));
    for query in queries {
        output.push_str(&format!("- Query: {}\n", query));
    }
    output.push('\n');

    if hits.is_empty() {
        if queries.len() > 1 {
            output
                .push_str("No search results found. Try broader queries, or fewer distinct ones.");
        } else {
            output.push_str("No search results found.");
        }
        return output;
    }

    for (index, (hit, note)) in hits.iter().enumerate() {
        output.push_str(&format!(
            "{}. {}\n   URL: {}\n",
            index + 1,
            hit.title,
            hit.url
        ));
        if let Some(published) = &hit.published {
            output.push_str(&format!("   Published: {}\n", published));
        }
        if index < HIGHLIGHTED_HITS {
            for highlight in hit.highlights.iter().take(2) {
                let highlight = truncate_chars(highlight.clone(), MAX_HIGHLIGHT_CHARS);
                output.push_str(&format!("   {}\n", highlight));
            }
        }
        if let Some(note) = note {
            output.push_str(&format!("   Relevance: {}\n", note));
        }
        output.push('\n');
    }

    output
}

/// Deterministic fallback: keep the first `keep` hits, no notes.
fn truncate_filter_pass(hits: &[WebSearchHit], keep: usize) -> Vec<FilteredHit> {
    hits.iter()
        .take(keep)
        .enumerate()
        .map(|(index, _)| FilteredHit {
            index,
            note: String::new(),
        })
        .collect()
}

/// Zone A filter pass: helper call to the `web_filter` workload when
/// configured, deterministic truncation otherwise. Never hard-fails.
async fn apply_filter_pass(
    goal: Option<&str>,
    hits: &[WebSearchHit],
    config: &WebSearchFilterConfig,
    call: Option<&dyn WebSearchFilterCall>,
) -> Vec<(WebSearchHit, Option<String>)> {
    let chosen = match call {
        Some(call) => match call.filter(goal, hits, config.keep).await {
            Ok(kept) if !kept.is_empty() => kept,
            Ok(empty) => {
                tracing::warn!("web_filter returned no results; falling back to truncation");
                let _ = empty;
                truncate_filter_pass(hits, config.keep)
            }
            Err(error) => {
                tracing::warn!(
                    "web_filter helper call failed; falling back to truncation: {}",
                    error
                );
                truncate_filter_pass(hits, config.keep)
            }
        },
        None => truncate_filter_pass(hits, config.keep),
    };

    chosen
        .into_iter()
        .filter(|kept| kept.index < hits.len())
        .map(|kept| {
            (
                hits[kept.index].clone(),
                Some(kept.note).filter(|n| !n.is_empty()),
            )
        })
        .collect()
}

/// Extend `merged` with `incoming` hits. On the batched path, results are
/// deduped by URL (first occurrence wins); the legacy single-query path keeps
/// hits verbatim so its output stays byte-identical.
fn extend_merged(batched: bool, merged: &mut Vec<WebSearchHit>, incoming: Vec<WebSearchHit>) {
    for hit in incoming {
        if batched && merged.iter().any(|kept| kept.url == hit.url) {
            continue;
        }
        merged.push(hit);
    }
}

/// Parse the query/queries arguments of a web_search call.
///
/// Accepts legacy `query` (single string), new batched `queries` (≤
/// MAX_BATCHED_QUERIES), or both merged. Blank entries are rejected — rigid
/// budgets, coaching errors.
fn parse_search_queries(args: &Value) -> anyhow::Result<Vec<String>> {
    let mut queries: Vec<String> = Vec::new();

    if let Some(query) = args
        .get("query")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        queries.push(query.to_string());
    }

    if let Some(batch) = args.get("queries").and_then(|value| value.as_array()) {
        if batch.len() > MAX_BATCHED_QUERIES {
            return Err(anyhow::anyhow!(
                "web_search accepts at most {} queries per call (got {}); split the batch",
                MAX_BATCHED_QUERIES,
                batch.len()
            ));
        }
        for value in batch {
            match value.as_str().map(str::trim).filter(|v| !v.is_empty()) {
                Some(query) => queries.push(query.to_string()),
                None => {
                    return Err(anyhow::anyhow!(
                        "web_search 'queries' must be non-empty strings"
                    ))
                }
            }
        }
    }

    if queries.is_empty() {
        return Err(anyhow::anyhow!("Missing 'query' argument"));
    }
    Ok(queries)
}

#[derive(serde::Deserialize, Debug)]
struct ExaContentsResponse {
    results: Vec<ExaContentResult>,
}

#[derive(serde::Deserialize, Debug)]
struct ExaContentResult {
    url: String,
    title: Option<String>,
    text: Option<String>,
}

async fn fetch_exa_contents(
    url: &str,
    api_key: &str,
) -> anyhow::Result<(String, Option<String>, String)> {
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "urls": [url],
        "text": { "maxCharacters": 10000 }
    });

    let response = client
        .post("https://api.exa.ai/contents")
        .header("x-api-key", api_key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow::anyhow!(
            "Exa contents returned HTTP {}: {}",
            status.as_u16(),
            body
        ));
    }

    let json: ExaContentsResponse = response.json().await?;

    for result in &json.results {
        if let Some(text) = &result.text {
            let title = result
                .title
                .as_deref()
                .unwrap_or(result.url.as_str())
                .trim();
            let title = (!title.is_empty() && title != result.url).then(|| title.to_string());
            return Ok((result.url.clone(), title, text.trim().to_string()));
        }
    }

    Err(anyhow::anyhow!(
        "Exa contents returned no text for the requested URL"
    ))
}

// =============================================================================
// Public API
// =============================================================================

/// Where fetched page text goes (config `[tools.web] fetch_mode`).
///
/// - `Context`: legacy — content returned in the tool result (default).
/// - `Auto`: to-file when the rendered page exceeds ~8K chars.
/// - `File`: always to-file, returning path + head lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebFetchMode {
    Context,
    Auto,
    File,
}

impl WebFetchMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "context" => Some(Self::Context),
            "auto" => Some(Self::Auto),
            "file" => Some(Self::File),
            _ => None,
        }
    }
}

/// To-file write target for web_fetch, supplied by the host. Direct mode
/// (TUI) writes `{uuid}-slug.md` under `~/.blazer/tmp/web_fetch/` (covered by
/// the existing 7-day tmp sweep); the server resolves session-relative dirs
/// (`web_cache/`, research run `pages/`) itself.
pub struct WebFetchToFile<'a> {
    pub dir: &'a std::path::Path,
    /// Optional explicit base name (e.g. the research run's `NNN-slug`);
    /// `None` → `{uuid}-slug.md`.
    pub file_name: Option<&'a str>,
}

/// One fetched page, normalized across providers (Exa vs direct HTTP).
pub struct FetchedPage {
    pub url: String,
    pub title: Option<String>,
    /// None on the Exa path; Exa output has no Content-Type line.
    pub content_type: Option<String>,
    pub rendered: String,
}

fn parse_outbound_url(raw: &str) -> anyhow::Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(raw)
        .map_err(|error| anyhow::anyhow!("Invalid URL '{}': {}", raw, error))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(anyhow::anyhow!(
            "Unsupported URL scheme '{}'. Use http:// or https://",
            scheme
        ));
    }
    Ok(parsed)
}

/// Parse the url/urls arguments of a web_fetch call: legacy `url` (single
/// string) or batched `urls` (≤ MAX_BATCHED_URLS), or both merged.
pub fn parse_fetch_urls(args: &Value) -> anyhow::Result<Vec<reqwest::Url>> {
    let mut raw: Vec<&str> = Vec::new();

    if let Some(url) = args
        .get("url")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        raw.push(url);
    }

    if let Some(urls) = args.get("urls").and_then(|value| value.as_array()) {
        if urls.len() > MAX_BATCHED_URLS {
            return Err(anyhow::anyhow!(
                "web_fetch accepts at most {} URLs per call (got {}); split the batch",
                MAX_BATCHED_URLS,
                urls.len()
            ));
        }
        for value in urls {
            match value.as_str().map(str::trim).filter(|v| !v.is_empty()) {
                Some(url) => raw.push(url),
                None => {
                    return Err(anyhow::anyhow!(
                        "web_fetch 'urls' must be non-empty strings"
                    ))
                }
            }
        }
    }

    if raw.is_empty() {
        return Err(anyhow::anyhow!("Missing 'url' argument"));
    }

    raw.into_iter()
        .map(|url| {
            let parsed = parse_outbound_url(url)?;
            check_ssrf(&parsed)?;
            Ok(parsed)
        })
        .collect()
}

/// Fetch one page: Exa contents when keyed, else direct HTTP + HTML→text.
pub async fn fetch_page(
    args: &Value,
    url: &reqwest::Url,
    exa_key: Option<&str>,
) -> anyhow::Result<FetchedPage> {
    let url_str = url.to_string();

    // If Exa key available, use Exa contents API for clean extraction
    if let Some(key) = exa_key {
        match fetch_exa_contents(&url_str, key).await {
            Ok((page_url, title, text)) => {
                return Ok(FetchedPage {
                    url: page_url,
                    title,
                    content_type: None,
                    rendered: text,
                });
            }
            Err(e) => {
                // Fall through to direct fetch if Exa fails
                tracing::warn!(
                    "Exa contents fetch failed, falling back to direct fetch: {}",
                    e
                );
            }
        }
    }

    // Direct fetch fallback (existing logic)
    let format = args
        .get("format")
        .and_then(|value| value.as_str())
        .unwrap_or("markdown");
    let timeout_ms = args
        .get("timeout_ms")
        .or_else(|| args.get("timeout"))
        .and_then(|value| value.as_u64())
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(1_000, MAX_TIMEOUT_MS);

    let mut builder =
        reqwest::Client::builder().timeout(std::time::Duration::from_millis(timeout_ms));
    if ssrf_protection_enabled() {
        // reqwest follows redirects by default. Check every destination before
        // following it; otherwise a public URL can redirect into the Docker
        // network despite the initial URL passing check_ssrf.
        builder = builder.redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || check_ssrf(attempt.url()).is_err() {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }));
    }
    let client = builder.build()?;

    let initial = send_fetch_request(&client, url, format, BROWSER_UA).await?;
    let response = if initial.status() == reqwest::StatusCode::FORBIDDEN
        && initial
            .headers()
            .get("cf-mitigated")
            .and_then(|value| value.to_str().ok())
            == Some("challenge")
    {
        send_fetch_request(&client, url, format, HONEST_UA).await?
    } else {
        initial
    };

    let status = response.status();
    if !status.is_success() {
        return Err(anyhow::anyhow!(
            "web_fetch failed with HTTP {} for {}",
            status.as_u16(),
            url
        ));
    }

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();

    if let Some(content_length) = response
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
    {
        if content_length > MAX_RESPONSE_BYTES {
            return Err(anyhow::anyhow!(
                "web_fetch response too large ({} bytes, limit {} bytes)",
                content_length,
                MAX_RESPONSE_BYTES
            ));
        }
    }

    // Stream the body with a hard cap so a server that omits/lies about
    // Content-Length (or uses chunked encoding) can't force us to buffer an
    // arbitrarily large response into memory before the size check — that would
    // be an OOM DoS, and web_fetch also runs server-side. Caps RAM at
    // MAX_RESPONSE_BYTES + one chunk.
    use futures::StreamExt;
    let mut stream = response.bytes_stream();
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(anyhow::anyhow!(
                "web_fetch response too large (limit {} bytes)",
                MAX_RESPONSE_BYTES
            ));
        }
        bytes.extend_from_slice(&chunk);
    }

    let text = String::from_utf8_lossy(&bytes).to_string();
    let title = extract_title(&text)
        .map(|title| title.trim().to_string())
        .filter(|title| !title.is_empty());

    let rendered = if content_type.contains("text/html") {
        match format {
            "html" => text.clone(),
            "text" | "markdown" => strip_html(&text),
            other => {
                return Err(anyhow::anyhow!(
                    "Unsupported format '{}'. Use text, markdown, or html.",
                    other
                ))
            }
        }
    } else {
        text.clone()
    };

    Ok(FetchedPage {
        url: url_str,
        title,
        content_type: Some(content_type),
        rendered,
    })
}

/// Legacy context-mode output — byte-identical to the pre-Zone-A format when
/// no `goal` is supplied (the Exa path truncates the whole block; the direct
/// path truncates the rendered text only).
pub fn render_context_output(page: &FetchedPage, max_chars: usize, goal: Option<&str>) -> String {
    if page.content_type.is_none() {
        let mut output = String::new();
        output.push_str("# WebFetch\n");
        output.push_str(&format!("- URL: {}\n", page.url));
        if let Some(title) = &page.title {
            output.push_str(&format!("- Title: {}\n", title));
        }
        if let Some(goal) = goal {
            output.push_str(&format!("- Goal: {}\n", goal));
        }
        output.push_str("\n");
        output.push_str(&page.rendered);
        return truncate_chars(output, max_chars);
    }

    let rendered = truncate_chars(page.rendered.clone(), max_chars);
    let mut output = String::new();
    output.push_str("# WebFetch\n");
    output.push_str(&format!("- URL: {}\n", page.url));
    output.push_str(&format!(
        "- Content-Type: {}\n",
        page.content_type.as_deref().unwrap_or("")
    ));
    if let Some(title) = &page.title {
        output.push_str(&format!("- Title: {}\n", title));
    }
    if let Some(goal) = goal {
        output.push_str(&format!("- Goal: {}\n", goal));
    }
    output.push_str("\n");
    output.push_str(&rendered);
    output
}

pub fn sanitize_slug(input: &str) -> String {
    let mut out: String = input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    out.trim_matches('-').to_string()
}

/// File-name slug from the URL's last path segment (extension stripped),
/// capped at 40 chars — collision safety comes from the uuid prefix.
pub fn slug_from_url(url: &str) -> String {
    let segment = url
        .rsplit('/')
        .find(|s| !s.is_empty())
        .and_then(|s| s.split(['#', '?']).next())
        .unwrap_or("");
    let segment = segment.rsplit('.').nth(1).unwrap_or(segment);
    let mut slug = sanitize_slug(segment);
    if slug.is_empty() {
        slug = "page".to_string();
    }
    slug.chars().take(40).collect()
}

/// Save a fetched page to `dir` as markdown (title/URL/goal header + text).
/// Collision-safe: uuid names by default; an explicit name that already
/// exists gets a short uuid suffix instead of being overwritten.
pub fn save_page_to_file(
    dir: &std::path::Path,
    file_name: Option<&str>,
    page: &FetchedPage,
    goal: Option<&str>,
) -> anyhow::Result<std::path::PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = match file_name {
        Some(name) if !name.trim().is_empty() => {
            let name = sanitize_slug(name.trim());
            let candidate = dir.join(format!("{name}.md"));
            if candidate.exists() {
                let suffix = &uuid::Uuid::new_v4().to_string()[..8];
                dir.join(format!("{name}-{suffix}.md"))
            } else {
                candidate
            }
        }
        _ => dir.join(format!(
            "{}-{}.md",
            uuid::Uuid::new_v4(),
            slug_from_url(&page.url)
        )),
    };

    let mut content = String::new();
    if let Some(title) = &page.title {
        content.push_str(&format!("# {}\n", title));
    }
    content.push_str(&format!("URL: {}\n", page.url));
    if let Some(goal) = goal {
        content.push_str(&format!("Goal: {}\n", goal));
    }
    content.push('\n');
    content.push_str(&page.rendered);
    std::fs::write(&path, content)?;
    Ok(path)
}

/// To-file mode result: path + char count + the first ~40 lines.
pub fn render_to_file_summary(
    page: &FetchedPage,
    path: &std::path::Path,
    chars: usize,
    goal: Option<&str>,
) -> String {
    let lines: Vec<&str> = page.rendered.lines().collect();
    let mut output = String::new();
    output.push_str("# WebFetch\n");
    output.push_str(&format!("- URL: {}\n", page.url));
    output.push_str(&format!("- Saved: {} ({} chars)\n", path.display(), chars));
    if let Some(title) = &page.title {
        output.push_str(&format!("- Title: {}\n", title));
    }
    if let Some(goal) = goal {
        output.push_str(&format!("- Goal: {}\n", goal));
    }
    output.push('\n');
    let head = lines
        .iter()
        .take(TO_FILE_HEAD_LINES)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    output.push_str(&head);
    if lines.len() > TO_FILE_HEAD_LINES {
        output.push_str(&format!(
            "\n... [{} more lines] — full page saved to {}; read it with read_file (line ranges) or grep.",
            lines.len() - TO_FILE_HEAD_LINES,
            path.display()
        ));
    }
    output
}

pub async fn web_fetch(
    args: &Value,
    exa_key: Option<&str>,
    mode: &WebFetchMode,
    to_file: Option<WebFetchToFile<'_>>,
) -> anyhow::Result<String> {
    let urls = parse_fetch_urls(args)?;
    let max_chars = args
        .get("max_chars")
        .and_then(|value| value.as_u64())
        .map(|value| value as usize)
        .unwrap_or(10_000)
        .clamp(512, 100_000);
    let explicit_max_chars = args.get("max_chars").is_some();
    let goal = args
        .get("goal")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let mut outputs: Vec<String> = Vec::new();
    for url in &urls {
        let mut page = fetch_page(args, url, exa_key).await?;

        let spill = match mode {
            WebFetchMode::Context => false,
            WebFetchMode::File => true,
            WebFetchMode::Auto => page.rendered.chars().count() > AUTO_TO_FILE_CHARS,
        };

        if spill {
            if let Some(target) = &to_file {
                // Explicit max_chars caps what lands on disk; otherwise the
                // full rendered page is saved (the context stays small).
                if explicit_max_chars {
                    page.rendered = truncate_chars(page.rendered, max_chars);
                }
                let path = save_page_to_file(target.dir, target.file_name, &page, goal)?;
                outputs.push(render_to_file_summary(
                    &page,
                    &path,
                    page.rendered.chars().count(),
                    goal,
                ));
                continue;
            }
            // No write target resolvable — fall back to context rendering,
            // never hard-fail.
        }

        outputs.push(render_context_output(&page, max_chars, goal));
    }

    Ok(outputs.join("\n---\n"))
}

/// Told when the chain moves on, so a surface can say so to the person
/// watching. Deliberately not an error and not part of the tool output: the
/// human wants to know their Parallel allowance just died, and the model wants
/// its search results — telling the model would spend context on a fact it
/// cannot act on, and might invite it to retry a search that already
/// succeeded.
pub type SearchNotice<'a> = &'a (dyn Fn(String) + Send + Sync);

pub async fn web_search(
    args: &Value,
    keys: &SearchKeys,
    filter: Option<(&WebSearchFilterConfig, Option<&dyn WebSearchFilterCall>)>,
    notify: Option<SearchNotice<'_>>,
) -> anyhow::Result<String> {
    let queries = parse_search_queries(args)?;
    let batched = queries.len() > 1;

    let max_results = args
        .get("max_results")
        .or_else(|| args.get("limit"))
        .and_then(|value| value.as_u64())
        .map(|value| value as usize)
        .unwrap_or(5)
        .clamp(1, 10);

    let goal = args
        .get("goal")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty());

    if keys.is_empty() {
        return Err(anyhow::anyhow!(
            "WebSearch needs a search provider key — add one under [tools] in config"
        ));
    }

    // Run each query, merge in order. Dedupe by URL only on the batched path —
    // the legacy single-query path stays byte-identical.
    let mut merged: Vec<WebSearchHit> = Vec::new();
    // The waterfall. These are free tiers with small monthly allowances, so the
    // usable capacity is the sum of them: spend one until it says no, then move
    // down. A provider inside its backoff is skipped without a request.
    let mut provider = None;
    let mut last_error: Option<SearchError> = None;
    for (candidate, api_key, tier) in keys.chain() {
        if is_exhausted(candidate) {
            continue;
        }
        match search_one_provider(
            candidate,
            api_key,
            tier,
            &queries,
            max_results,
            goal.as_deref(),
            batched,
        )
        .await
        {
            Ok(hits) => {
                merged = hits;
                provider = Some(candidate);
                break;
            }
            Err(error) => {
                if error.failure == SearchFailure::Exhausted {
                    tracing::warn!(
                        provider = candidate.id(),
                        "search allowance spent; falling through to the next provider"
                    );
                    mark_exhausted(candidate);
                    if let Some(notify) = notify {
                        notify(format!(
                            "Búsqueda web: {} agotó su cupo gratuito. Cambiando de proveedor.",
                            candidate.id()
                        ));
                    }
                } else {
                    tracing::warn!(
                        provider = candidate.id(),
                        error = %error,
                        "search failed; trying the next provider"
                    );
                    if let Some(notify) = notify {
                        notify(format!(
                            "Búsqueda web: {} falló ({}). Probando el siguiente proveedor.",
                            candidate.id(),
                            error
                        ));
                    }
                }
                last_error = Some(error);
            }
        }
    }

    let Some(provider) = provider else {
        // Two different endings, and the model should be able to tell them
        // apart: everything is spent until the allowances reset, versus
        // everything is broken right now.
        return Err(match last_error {
            Some(error) => anyhow::anyhow!("every search provider failed. Last: {error}"),
            None => anyhow::anyhow!(
                "every search provider has spent its allowance; they are retried automatically once it resets"
            ),
        });
    };

    // Zone A filter pass: helper call when enabled and the merged set is big
    // enough; deterministic truncation otherwise. Never hard-fails.
    let chosen: Vec<(WebSearchHit, Option<String>)> = match filter {
        Some((config, call))
            if config.enabled && merged.len() > config.min_results && !merged.is_empty() =>
        {
            apply_filter_pass(goal.as_deref(), &merged, config, call).await
        }
        _ => merged.into_iter().map(|hit| (hit, None)).collect(),
    };

    Ok(render_search_output(provider, &queries, &chosen))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bug: extract_title located <title>…</title> on `html.to_lowercase()` but sliced
    // the ORIGINAL `html` with those byte offsets. to_lowercase() can change byte
    // length ('İ' U+0130 → "i̇"), so a length-changing char before/in the title made
    // the raw slice land mid-char and panic on real web pages.
    #[test]
    fn extract_title_no_panic_when_lowercase_changes_byte_length() {
        let html = "İ<title>áéíóú</title>";
        let got = extract_title(html);
        assert!(got.is_some(), "should extract without panicking: {got:?}");
        assert!(got.unwrap().contains('á'));
    }

    #[test]
    fn extract_title_common_case_preserves_original_case() {
        let html = "<html><head><title>Hola Mundo</title></head></html>";
        assert_eq!(extract_title(html).as_deref(), Some("Hola Mundo"));
    }

    #[test]
    fn blocked_ip_loopback_v4() {
        assert!(is_blocked_host_ip("127.0.0.1".parse().unwrap()));
        assert!(is_blocked_host_ip("127.0.0.2".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_private_v4() {
        assert!(is_blocked_host_ip("10.0.0.1".parse().unwrap()));
        assert!(is_blocked_host_ip("172.16.0.1".parse().unwrap()));
        assert!(is_blocked_host_ip("192.168.1.1".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_link_local_v4() {
        assert!(is_blocked_host_ip("169.254.169.254".parse().unwrap()));
        assert!(is_blocked_host_ip("169.254.0.1".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_unspecified_v4() {
        assert!(is_blocked_host_ip("0.0.0.0".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_loopback_v6() {
        assert!(is_blocked_host_ip("::1".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_ula_v6() {
        assert!(is_blocked_host_ip("fd00::1".parse().unwrap()));
    }

    #[test]
    fn blocked_ipv4_mapped_ipv6_cannot_hide_a_private_address() {
        assert!(is_blocked_host_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(is_blocked_host_ip(
            "::ffff:169.254.169.254".parse().unwrap()
        ));
        assert!(is_blocked_host_ip("::ffff:10.0.0.1".parse().unwrap()));
        assert!(!is_blocked_host_ip("::ffff:8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn allowed_ip_public() {
        assert!(!is_blocked_host_ip("8.8.8.8".parse().unwrap()));
        assert!(!is_blocked_host_ip("1.1.1.1".parse().unwrap()));
        assert!(!is_blocked_host_ip("93.184.216.34".parse().unwrap()));
    }

    #[test]
    fn allowed_ip_public_v6() {
        assert!(!is_blocked_host_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    /// El bloqueo de direcciones internas viene ENCENDIDO: sin variable, o con
    /// cualquier valor que no sea un «no» explícito, `web_fetch` se niega a
    /// tocar loopback, rangos privados ni el servicio de metadatos. Apagarlo
    /// cuesta decirlo: `BLAZER_BLOCK_PRIVATE_FETCH=0`.
    #[test]
    fn private_fetch_blocking_is_on_by_default() {
        assert!(ssrf_blocking_from(None));
        assert!(!ssrf_blocking_from(Some("0")));
        assert!(!ssrf_blocking_from(Some("false")));
        assert!(!ssrf_blocking_from(Some("FALSE")));
        assert!(ssrf_blocking_from(Some("1")));
        assert!(ssrf_blocking_from(Some("true")));
        // Una errata no es un interruptor: solo las palabras explícitas apagan.
        assert!(ssrf_blocking_from(Some("")));
        assert!(ssrf_blocking_from(Some("yes")));
        assert!(ssrf_blocking_from(Some("off")));
    }

    #[test]
    fn the_guard_refuses_internal_hosts_by_default() {
        let blocking = ssrf_blocking_from(None);
        let loopback = reqwest::Url::parse("http://127.0.0.1:8080/x").unwrap();
        let private = reqwest::Url::parse("http://10.1.2.3/").unwrap();
        let metadata = reqwest::Url::parse("http://169.254.169.254/latest/meta-data").unwrap();
        for url in [&loopback, &private, &metadata] {
            let error = check_ssrf_with(url, blocking)
                .expect_err("an internal address must be refused by default");
            assert!(
                error.to_string().contains("SSRF blocked"),
                "{url}: {error}"
            );
        }
        // Por nombre también, antes de resolver.
        let named = reqwest::Url::parse("http://localhost/admin").unwrap();
        assert!(check_ssrf_with(&named, blocking).is_err());
        // Apagado a propósito: pasa.
        assert!(check_ssrf_with(&loopback, false).is_ok());
    }

    #[test]
    fn truncate_chars_leaves_short_values_untouched() {
        assert_eq!(truncate_chars("hello".to_string(), 10), "hello");
    }

    #[test]
    fn truncate_chars_caps_long_values_with_ellipsis() {
        let result = truncate_chars("abcdefghij".to_string(), 4);
        assert_eq!(result, "abcd…");
    }

    #[test]
    fn truncate_chars_zero_means_unlimited() {
        assert_eq!(truncate_chars("abcdefghij".to_string(), 0), "abcdefghij");
    }

    // ---- Zone A: batched queries + filter pass ----

    fn hit(title: &str, url: &str) -> WebSearchHit {
        WebSearchHit {
            title: title.to_string(),
            url: url.to_string(),
            published: None,
            highlights: Vec::new(),
        }
    }

    #[test]
    fn parse_search_queries_legacy_single_query() {
        let args = serde_json::json!({ "query": "rust async" });
        assert_eq!(parse_search_queries(&args).unwrap(), vec!["rust async"]);
    }

    #[test]
    fn parse_search_queries_batched() {
        let args = serde_json::json!({ "queries": ["a", "b", "c"] });
        assert_eq!(parse_search_queries(&args).unwrap(), vec!["a", "b", "c"]);
    }

    #[test]
    fn parse_search_queries_query_and_batch_merged() {
        let args = serde_json::json!({ "query": "first", "queries": ["second", "third"] });
        assert_eq!(
            parse_search_queries(&args).unwrap(),
            vec!["first", "second", "third"]
        );
    }

    #[test]
    fn parse_search_queries_trims_blank_singles() {
        let args = serde_json::json!({ "query": "   " });
        assert!(parse_search_queries(&args)
            .unwrap_err()
            .to_string()
            .contains("Missing 'query'"));
    }

    #[test]
    fn parse_search_queries_rejects_blank_batch_entries() {
        let args = serde_json::json!({ "queries": ["ok", "   "] });
        assert!(parse_search_queries(&args)
            .unwrap_err()
            .to_string()
            .contains("non-empty strings"));
    }

    #[test]
    fn parse_search_queries_rejects_more_than_five() {
        let args = serde_json::json!({ "queries": ["1", "2", "3", "4", "5", "6"] });
        assert!(parse_search_queries(&args)
            .unwrap_err()
            .to_string()
            .contains("at most 5"));
    }

    #[test]
    fn batched_merge_dedupes_by_url_first_occurrence_wins() {
        let mut merged = vec![hit("A", "https://a.com")];
        extend_merged(
            true,
            &mut merged,
            vec![hit("A dup", "https://a.com"), hit("B", "https://b.com")],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].title, "A");
        assert_eq!(merged[1].url, "https://b.com");
    }

    #[test]
    fn legacy_single_query_merge_keeps_duplicates() {
        let mut merged = vec![hit("A", "https://a.com")];
        extend_merged(false, &mut merged, vec![hit("A dup", "https://a.com")]);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn render_legacy_single_query_format() {
        let hits = vec![(
            WebSearchHit {
                title: "T".to_string(),
                url: "https://u".to_string(),
                published: None,
                highlights: Vec::new(),
            },
            None,
        )];
        assert_eq!(
            render_search_output(SearchProvider::Exa, &["q".to_string()], &hits),
            "# WebSearch\n- Provider: exa\n- Query: q\n\n1. T\n   URL: https://u\n\n"
        );
    }

    #[test]
    fn render_empty_single_query_keeps_coaching_string() {
        assert_eq!(
            render_search_output(SearchProvider::Exa, &["q".to_string()], &[]),
            "# WebSearch\n- Provider: exa\n- Query: q\n\nNo search results found."
        );
    }

    #[test]
    fn render_empty_batched_coaches_broader_query() {
        let out = render_search_output(
            SearchProvider::Exa,
            &["q1".to_string(), "q2".to_string()],
            &[],
        );
        assert!(out.contains("Try broader queries"), "{out}");
    }

    #[test]
    fn truncate_filter_pass_keeps_first_k() {
        let hits = vec![
            hit("1", "https://1"),
            hit("2", "https://2"),
            hit("3", "https://3"),
        ];
        let kept = truncate_filter_pass(&hits, 2);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].index, 0);
        assert_eq!(kept[1].index, 1);
        assert!(kept.iter().all(|k| k.note.is_empty()));
    }

    struct MockFilterCall {
        result: std::sync::Mutex<Option<anyhow::Result<Vec<FilteredHit>>>>,
    }

    impl WebSearchFilterCall for MockFilterCall {
        fn filter<'a>(
            &'a self,
            _goal: Option<&'a str>,
            _results: &'a [WebSearchHit],
            _keep: usize,
        ) -> BoxFuture<'a, anyhow::Result<Vec<FilteredHit>>> {
            Box::pin(async move {
                self.result
                    .lock()
                    .unwrap()
                    .take()
                    .expect("mock result already consumed")
            })
        }
    }

    #[tokio::test]
    async fn filter_pass_uses_helper_ranking_and_notes() {
        let hits = vec![hit("1", "https://1"), hit("2", "https://2")];
        let call = MockFilterCall {
            result: std::sync::Mutex::new(Some(Ok(vec![FilteredHit {
                index: 1,
                note: "most relevant".into(),
            }]))),
        };
        let config = WebSearchFilterConfig {
            enabled: true,
            min_results: 1,
            keep: 8,
        };
        let chosen = apply_filter_pass(Some("goal"), &hits, &config, Some(&call)).await;
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].0.url, "https://2");
        assert_eq!(chosen[0].1.as_deref(), Some("most relevant"));
    }

    #[tokio::test]
    async fn filter_pass_falls_back_to_truncation_without_call() {
        let hits = vec![hit("1", "https://1"), hit("2", "https://2")];
        let config = WebSearchFilterConfig {
            enabled: true,
            min_results: 1,
            keep: 1,
        };
        let chosen = apply_filter_pass(None, &hits, &config, None).await;
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].0.url, "https://1");
    }

    #[tokio::test]
    async fn filter_pass_falls_back_to_truncation_on_error() {
        let hits = vec![hit("1", "https://1"), hit("2", "https://2")];
        let call = MockFilterCall {
            result: std::sync::Mutex::new(Some(Err(anyhow::anyhow!("boom")))),
        };
        let config = WebSearchFilterConfig {
            enabled: true,
            min_results: 1,
            keep: 1,
        };
        let chosen = apply_filter_pass(None, &hits, &config, Some(&call)).await;
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].0.url, "https://1");
        assert!(chosen[0].1.is_none());
    }

    #[tokio::test]
    async fn filter_pass_falls_back_on_empty_helper_answer() {
        let hits = vec![hit("1", "https://1"), hit("2", "https://2")];
        let call = MockFilterCall {
            result: std::sync::Mutex::new(Some(Ok(vec![]))),
        };
        let config = WebSearchFilterConfig {
            enabled: true,
            min_results: 1,
            keep: 1,
        };
        let chosen = apply_filter_pass(None, &hits, &config, Some(&call)).await;
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].0.url, "https://1");
    }

    #[tokio::test]
    async fn filter_pass_ignores_out_of_bounds_indices() {
        let hits = vec![hit("1", "https://1")];
        let call = MockFilterCall {
            result: std::sync::Mutex::new(Some(Ok(vec![
                FilteredHit {
                    index: 42,
                    note: "bad".into(),
                },
                FilteredHit {
                    index: 0,
                    note: "ok".into(),
                },
            ]))),
        };
        let config = WebSearchFilterConfig {
            enabled: true,
            min_results: 0,
            keep: 8,
        };
        let chosen = apply_filter_pass(None, &hits, &config, Some(&call)).await;
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].0.url, "https://1");
        assert_eq!(chosen[0].1.as_deref(), Some("ok"));
    }

    // ---- Zone A: web_fetch modes + write locations ----

    fn page(url: &str, rendered: &str) -> FetchedPage {
        FetchedPage {
            url: url.to_string(),
            title: Some("Title".to_string()),
            content_type: Some("text/html".to_string()),
            rendered: rendered.to_string(),
        }
    }

    #[test]
    fn fetch_mode_parses_all_variants() {
        assert_eq!(WebFetchMode::parse("context"), Some(WebFetchMode::Context));
        assert_eq!(WebFetchMode::parse("auto"), Some(WebFetchMode::Auto));
        assert_eq!(WebFetchMode::parse("file"), Some(WebFetchMode::File));
        assert_eq!(WebFetchMode::parse("  FILE "), Some(WebFetchMode::File));
        assert_eq!(WebFetchMode::parse("bogus"), None);
    }

    #[test]
    fn parse_fetch_urls_legacy_single() {
        let args = serde_json::json!({ "url": "https://example.com/a" });
        let urls = parse_fetch_urls(&args).unwrap();
        assert_eq!(urls.len(), 1);
        assert_eq!(urls[0].as_str(), "https://example.com/a");
    }

    #[test]
    fn parse_fetch_urls_batched_and_merged() {
        let args = serde_json::json!({
            "url": "https://example.com/a",
            "urls": ["https://example.com/b", "https://example.com/c"]
        });
        let urls = parse_fetch_urls(&args).unwrap();
        assert_eq!(urls.len(), 3);
    }

    #[test]
    fn parse_fetch_urls_rejects_more_than_four() {
        let args = serde_json::json!({ "urls": ["1", "2", "3", "4", "5"] });
        assert!(parse_fetch_urls(&args)
            .unwrap_err()
            .to_string()
            .contains("at most 4"));
    }

    #[test]
    fn parse_fetch_urls_rejects_blank_entries() {
        let args = serde_json::json!({ "urls": ["https://example.com", "  "] });
        assert!(parse_fetch_urls(&args)
            .unwrap_err()
            .to_string()
            .contains("non-empty strings"));
    }

    #[test]
    fn parse_fetch_urls_rejects_non_http_scheme() {
        let args = serde_json::json!({ "url": "ftp://example.com/x" });
        assert!(parse_fetch_urls(&args)
            .unwrap_err()
            .to_string()
            .contains("Unsupported URL scheme"));
    }

    #[test]
    fn parse_fetch_urls_missing_keeps_legacy_error() {
        let args = serde_json::json!({});
        assert!(parse_fetch_urls(&args)
            .unwrap_err()
            .to_string()
            .contains("Missing 'url' argument"));
    }

    #[test]
    fn slug_from_url_strips_extension_and_query() {
        assert_eq!(
            slug_from_url("https://example.com/posts/hello-world.html?utm=x"),
            "hello-world"
        );
        assert_eq!(slug_from_url("https://example.com/rust"), "rust");
        assert_eq!(slug_from_url("https://example.com/"), "example");
        assert_eq!(
            slug_from_url("https://example.com/some/long-name"),
            "long-name"
        );
    }

    #[test]
    fn slug_from_url_sanitizes_unsafe_chars() {
        assert_eq!(slug_from_url("https://example.com/a%20b/c%2Fd"), "c-2Fd");
    }

    #[test]
    fn legacy_context_mode_exa_output_byte_identical() {
        let page = FetchedPage {
            url: "https://example.com/a".into(),
            title: Some("A Title".into()),
            content_type: None,
            rendered: "body text".into(),
        };
        assert_eq!(
            render_context_output(&page, 10_000, None),
            "# WebFetch\n- URL: https://example.com/a\n- Title: A Title\n\nbody text"
        );
    }

    #[test]
    fn legacy_context_mode_direct_output_byte_identical() {
        let page = FetchedPage {
            url: "https://example.com/a".into(),
            title: Some("A Title".into()),
            content_type: Some("text/html".into()),
            rendered: "body text".into(),
        };
        assert_eq!(
            render_context_output(&page, 10_000, None),
            "# WebFetch\n- URL: https://example.com/a\n- Content-Type: text/html\n- Title: A Title\n\nbody text"
        );
    }

    #[test]
    fn context_mode_adds_goal_line_only_when_present() {
        let page = page("https://example.com/a", "body");
        let out = render_context_output(&page, 10_000, Some("goal here"));
        assert!(out.contains("- Goal: goal here\n"));
        assert!(!render_context_output(&page, 10_000, None).contains("Goal:"));
    }

    #[test]
    fn save_page_to_file_uuid_name_and_head_summary() {
        let dir =
            std::env::temp_dir().join(format!("blazer-webfetch-test-{}", uuid::Uuid::new_v4()));
        let page = page(
            "https://example.com/docs/hello-world.html",
            "line1\nline2\nline3",
        );
        let path = save_page_to_file(&dir, None, &page, None).unwrap();
        assert!(path.starts_with(&dir));
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.ends_with("-hello-world.md"), "{name}");
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# Title\n"), "{saved}");
        assert!(saved.contains("URL: https://example.com/docs/hello-world.html\n"));
        assert!(saved.contains("line1\nline2\nline3"));

        let summary = render_to_file_summary(&page, &path, 17, None);
        assert!(summary.contains("- Saved: "));
        assert!(summary.contains("(17 chars)"));
        assert!(summary.contains("line1\nline2\nline3"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_page_to_file_explicit_name_and_collision_safety() {
        let dir =
            std::env::temp_dir().join(format!("blazer-webfetch-test-{}", uuid::Uuid::new_v4()));
        let page = page("https://example.com/x", "text");
        let first = save_page_to_file(&dir, Some("003-article"), &page, None).unwrap();
        assert_eq!(
            first.file_name().unwrap().to_str().unwrap(),
            "003-article.md"
        );
        // Same explicit name again → suffixed, not overwritten.
        let second = save_page_to_file(&dir, Some("003-article"), &page, None).unwrap();
        assert_ne!(first, second);
        assert!(second
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("003-article-"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn to_file_summary_caps_head_lines() {
        let rendered = (1..=100)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let page = page("https://example.com/big", &rendered);
        let path = std::path::PathBuf::from("/tmp/x.md");
        let summary = render_to_file_summary(&page, &path, rendered.chars().count(), None);
        assert!(summary.contains("line1\n"));
        assert!(!summary.contains("line100"));
        assert!(summary.contains("more lines]"), "{summary}");
    }

    #[test]
    fn auto_mode_threshold_is_8k_chars() {
        let small = page("https://example.com/s", "short");
        assert!(small.rendered.chars().count() <= AUTO_TO_FILE_CHARS);
        let big = page("https://example.com/b", &"x".repeat(AUTO_TO_FILE_CHARS + 1));
        assert!(big.rendered.chars().count() > AUTO_TO_FILE_CHARS);
    }
}
