//! `/probe`: ask the active provider what it says it charges, who serves the
//! model, and how fast a real call is (spec:
//! `design-notes/diseno/2026-10-03-libro-de-gastos-v1.md`).
//!
//! Nothing here knows a provider by name. A LiteLLM-style price table, an
//! OpenRouter endpoint list and a measured call work for whatever shows up next
//! week; what a provider does not publish is reported as unknown, never as 0.

use super::*;
use blazer_common::cost::{cost_for_model_using, ModelCost, TokenUsage};
use blazer_common::ledger;
use blazer_common::price_book::{self, PriceBook};
use blazer_common::probe::{self, EndpointInfo, Measured, Policy};

/// What a probe found. Every field is optional because every source can be
/// missing; the report says which.
#[derive(Clone, Debug, Default)]
pub(super) struct ProbeFindings {
    pub provider: String,
    pub model: String,
    /// The provider's own figure for this model.
    pub literal: Option<ModelCost>,
    /// What Blazer would have used without the probe (catalogue).
    pub catalog: Option<ModelCost>,
    pub saved: usize,
    pub endpoints: Vec<EndpointInfo>,
    pub measured: Option<Measured>,
    /// Why a source is missing, in the provider's terms.
    pub notes: Vec<String>,
}

pub(super) struct ProbeOutcome {
    session_id: String,
    findings: ProbeFindings,
}

/// Everything the background task needs, captured before it starts.
struct ProbeSpec {
    provider: String,
    model: String,
    base_url: String,
    api_key: Option<String>,
    extra_headers: Vec<(String, String)>,
    kind: blazer_common::llm::ProviderKind,
    endpoints_only: bool,
    catalog: Option<ModelCost>,
    book_path: Option<std::path::PathBuf>,
}

fn same_model(a: &str, b: &str) -> bool {
    let bare = |s: &str| s.rsplit('/').next().unwrap_or(s).to_lowercase();
    bare(a) == bare(b)
}

async fn run_probe(spec: ProbeSpec, lang: &unic_langid::LanguageIdentifier) -> ProbeFindings {
    let mut findings = ProbeFindings {
        provider: spec.provider.clone(),
        model: spec.model.clone(),
        catalog: spec.catalog,
        ..Default::default()
    };
    let key = spec.api_key.as_deref();
    let is_openrouter = spec.base_url.contains("openrouter.ai");

    if is_openrouter || spec.endpoints_only {
        let base = is_openrouter.then_some(spec.base_url.as_str());
        match probe::fetch_openrouter_endpoints(base, &spec.model, key).await {
            Ok(mut list) => {
                probe::rank(&mut list, Policy::Cheapest);
                findings.endpoints = list;
            }
            Err(error) => findings.notes.push(error),
        }
    } else {
        match probe::fetch_litellm_prices(&spec.base_url, key).await {
            Ok(table) => {
                findings.literal = table
                    .iter()
                    .find_map(|(name, cost)| same_model(name, &spec.model).then_some(*cost));
                if let Some(path) = spec.book_path.as_deref() {
                    let mut book = PriceBook::load(path);
                    for (name, cost) in &table {
                        book.set(&spec.provider, name, *cost);
                    }
                    match book.save(path) {
                        Ok(()) => {
                            findings.saved = table.len();
                            ledger::forget_prices();
                        }
                        Err(error) => findings.notes.push(
                            i18n::t(lang, "probe-note-price-book-failed", &[("error", &error)])
                                .into_owned(),
                        ),
                    }
                }
            }
            Err(error) => findings.notes.push(error),
        }
    }

    if !spec.endpoints_only {
        if spec.kind == blazer_common::llm::ProviderKind::OpenAiCompat {
            findings.measured = Some(
                probe::measure_chat(&spec.base_url, key, &spec.model, &spec.extra_headers).await,
            );
        } else {
            findings
                .notes
                .push(i18n::t_simple(lang, "probe-note-openai-only").into_owned());
        }
    }
    findings
}

fn price_text(cost: &ModelCost, lang: &unic_langid::LanguageIdentifier) -> String {
    let mut text = format!("{} / {}", plain(cost.input), plain(cost.output));
    if let Some(cache) = cost.cache_read {
        text.push_str(&format!(
            " · {}",
            i18n::t(lang, "probe-price-cache", &[("price", &plain(cache))])
        ));
    }
    text
}

fn plain(value: f64) -> String {
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// A label padded to a fixed column, always followed by at least one space:
/// "Precio del proveedor" is longer than the column it used to be squeezed into
/// and ran into its value.
fn label(text: &str) -> String {
    const WIDTH: usize = 22;
    let used = text.chars().count();
    format!("{text}{}", " ".repeat(WIDTH.saturating_sub(used).max(1)))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 0.01 * a.abs().max(b.abs()).max(1e-9)
}

impl App {
    /// The report, as plain text in a code block.
    pub(super) fn probe_message(&self, f: &ProbeFindings) -> String {
        let mut out = String::new();
        out.push_str(&i18n::t(
            &self.lang,
            "probe-title",
            &[("provider", &f.provider), ("model", &f.model)],
        ));
        out.push('\n');

        let unknown = tr!(self, "probe-unknown").to_string();
        if f.literal.is_some() || f.endpoints.is_empty() {
            let literal = f
                .literal
                .as_ref()
                .map(|cost| price_text(cost, &self.lang))
                .unwrap_or_else(|| unknown.clone());
            out.push_str(&format!(
                "{}{literal}",
                label(&tr!(self, "probe-label-literal"))
            ));
            if f.saved > 0 {
                out.push_str(&format!(
                    "   ({})",
                    i18n::t(&self.lang, "probe-saved", &[("n", &f.saved.to_string())])
                ));
            }
            out.push('\n');
            let catalog = f
                .catalog
                .as_ref()
                .map(|cost| price_text(cost, &self.lang))
                .unwrap_or_else(|| unknown.clone());
            let verdict = match (&f.literal, &f.catalog) {
                (Some(l), Some(c)) if close(l.input, c.input) && close(l.output, c.output) => {
                    format!("   ({})", tr!(self, "probe-same"))
                }
                (Some(_), Some(_)) => format!("   ⚠ ({})", tr!(self, "probe-differs")),
                _ => String::new(),
            };
            out.push_str(&format!(
                "{}{catalog}{verdict}\n",
                label(&tr!(self, "probe-label-catalog"))
            ));
        }

        if let Some(m) = &f.measured {
            if let Some(error) = &m.error {
                out.push_str(&format!(
                    "{}✗ {error}\n",
                    label(&tr!(self, "probe-label-measured"))
                ));
            } else {
                let ttft = m
                    .first_token_ms
                    .map(|ms| format!("{ms} ms"))
                    .unwrap_or_else(|| "—".into());
                let speed = m
                    .tokens_per_second
                    .map(|v| format!("{v:.0} tok/s"))
                    .unwrap_or_else(|| "—".into());
                let by = m
                    .served_by
                    .as_ref()
                    .map(|s| {
                        format!(
                            " · {}",
                            i18n::t(&self.lang, "probe-served-by", &[("name", s)])
                        )
                    })
                    .unwrap_or_default();
                out.push_str(&format!(
                    "{}{} {ttft} · {speed}{by}\n",
                    label(&tr!(self, "probe-label-measured")),
                    tr!(self, "probe-first-token")
                ));
                // The cost the provider put on the call against tokens × the
                // literal price: a gap means somebody's table is wrong.
                let rates = f.literal.or(f.catalog);
                let computed = match (m.prompt_tokens, m.completion_tokens, rates) {
                    (Some(input), Some(output), Some(rates)) => {
                        let usage = TokenUsage {
                            input,
                            output,
                            cached_input: m.cached_tokens,
                            cache_write_input: None,
                        };
                        Some(rates.estimate(&usage).usd)
                    }
                    _ => None,
                };
                let reported = m.reported_cost_usd;
                if reported.is_some() || computed.is_some() {
                    let said = reported
                        .map(|c| super::app_spend::money(c))
                        .unwrap_or_else(|| unknown.clone());
                    let calc = computed
                        .map(|c| super::app_spend::money(c))
                        .unwrap_or_else(|| unknown.clone());
                    let gap = match (reported, computed) {
                        (Some(r), Some(c)) if c > 0.0 => {
                            format!("  ({:+.0}%)", (r - c) / c * 100.0)
                        }
                        _ => String::new(),
                    };
                    out.push_str(&format!(
                        "{}{}{gap}\n",
                        label(&tr!(self, "probe-label-cost")),
                        i18n::t(
                            &self.lang,
                            "probe-cost-line",
                            &[("said", &said), ("calc", &calc)]
                        )
                    ));
                }
                // The same request twice: does the provider cache it?
                out.push_str(&format!(
                    "{}{}\n",
                    label(&tr!(self, "probe-label-cache")),
                    self.cache_probe_line(m)
                ));
            }
        }

        if !f.endpoints.is_empty() {
            out.push('\n');
            out.push_str(&tr!(self, "probe-endpoints"));
            out.push('\n');
            for e in f.endpoints.iter().take(15) {
                let price = match (e.input, e.output) {
                    (Some(i), Some(o)) => format!("{} / {}", plain(i), plain(o)),
                    _ => unknown.clone(),
                };
                let speed = e
                    .throughput
                    .map(|v| format!("{v:.0} tok/s"))
                    .unwrap_or_else(|| "—".into());
                let up = e
                    .uptime
                    .map(|u| format!("{u:.1}%"))
                    .unwrap_or_else(|| "—".into());
                out.push_str(&format!(
                    "  {:<18} {:<14} {:<6} {:>6}  {}\n",
                    e.provider.chars().take(18).collect::<String>(),
                    price,
                    e.quantization.clone().unwrap_or_default(),
                    up,
                    speed
                ));
            }
        }
        for note in &f.notes {
            out.push_str(&format!("\n· {note}"));
        }
        format!("```\n{}\n```", out.trim_end())
    }

    /// What the repeated request showed about the provider's prompt cache.
    fn cache_probe_line(&self, m: &Measured) -> String {
        let Some(warm) = &m.warm else {
            return tr!(self, "probe-cache-unknown").to_string();
        };
        let (Some(cached), Some(prompt)) = (warm.cached_tokens, warm.prompt_tokens) else {
            return tr!(self, "probe-cache-unknown").to_string();
        };
        if cached == 0 {
            return tr!(self, "probe-cache-no").to_string();
        }
        let pct = if prompt > 0 { cached * 100 / prompt } else { 0 };
        let mut line = i18n::t(
            &self.lang,
            "probe-cache-yes",
            &[
                ("cached", &cached.to_string()),
                ("prompt", &prompt.to_string()),
                ("pct", &pct.to_string()),
            ],
        )
        .into_owned();
        if let (Some(cold), Some(hot)) = (m.reported_cost_usd, warm.reported_cost_usd) {
            line.push_str(&format!(
                "  ({} → {})",
                super::app_spend::money(cold),
                super::app_spend::money(hot)
            ));
        }
        line
    }

    /// `/probe [endpoints <model> | forget]`.
    pub(super) fn start_probe(&mut self, args: &[&str]) {
        match args.first().copied() {
            Some("forget") => {
                let provider = self
                    .current_client_direct_provider_id_snapshot()
                    .unwrap_or_default();
                let removed = price_book::default_path()
                    .map(|path| {
                        let mut book = PriceBook::load(&path);
                        let n = book.forget(&provider);
                        let _ = book.save(&path);
                        n
                    })
                    .unwrap_or(0);
                ledger::forget_prices();
                let message = i18n::t(
                    &self.lang,
                    "probe-forgot",
                    &[("n", &removed.to_string()), ("provider", &provider)],
                );
                self.push_system_message(message.into_owned());
                return;
            }
            _ => {}
        }
        if self.probe_busy {
            self.push_system_message(tr!(self, "probe-busy").to_string());
            return;
        }
        let endpoints_only = args.first().copied() == Some("endpoints");
        let config = match self.active_provider_config_snapshot() {
            Ok(config) => config,
            Err(error) => {
                self.push_system_message(error);
                return;
            }
        };
        let provider = self
            .current_client_direct_provider_id_snapshot()
            .unwrap_or_else(|| "custom".to_string());
        let model = if endpoints_only {
            args.get(1).map(|m| m.to_string())
        } else {
            None
        }
        .or_else(|| config.model_name.clone())
        .unwrap_or_default();
        if model.is_empty() {
            self.push_system_message(tr!(self, "probe-no-model").to_string());
            return;
        }
        if Self::resolved_connection_mode_for(&self.connection_snapshot) == "server"
            && !endpoints_only
        {
            self.push_system_message(tr!(self, "probe-direct-only").to_string());
            return;
        }
        let anchor = std::env::current_dir().ok();
        let spec = ProbeSpec {
            catalog: cost_for_model_using(anchor.as_deref(), &provider, &model, None),
            provider,
            model,
            base_url: config.base_url.clone(),
            api_key: config.api_key.clone(),
            extra_headers: config.extra_headers.clone(),
            kind: config.provider,
            endpoints_only,
            book_path: price_book::default_path(),
        };
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        self.probe_busy = true;
        self.push_system_message(tr!(self, "probe-started").to_string());
        let inbox = self.probe_inbox.clone();
        let lang = self.lang.clone();
        tokio::spawn(async move {
            let findings = run_probe(spec, &lang).await;
            if let Ok(mut queue) = inbox.lock() {
                queue.push(ProbeOutcome {
                    session_id,
                    findings,
                });
            }
        });
    }

    /// Direct mode only (a server refreshes its own): every so often, ask each
    /// configured provider that has a key for its own price table, once, off
    /// the UI thread. Which provider is actually due, and not insisting after a
    /// failure, is decided by the read-time file beside the price book. Cheap
    /// to call every frame: it looks at a clock first. Interval in hours from
    /// `BLAZER_PRICE_REFRESH_HOURS` (default 6, 0 turns it off). A price that
    /// moved is announced once in the active chat. Returns whether the screen
    /// changed.
    pub(super) fn tick_price_refresh(&mut self) -> bool {
        let now = std::time::Instant::now();
        match self.price_refresh_next {
            None => {
                // A random head start, so the first read never sits in the
                // startup path and a fleet of terminals does not arrive together.
                let wait = price_book::jitter_secs(120) + 10;
                self.price_refresh_next = Some(now + std::time::Duration::from_secs(wait));
            }
            Some(at) if now >= at => {
                let hours = std::env::var("BLAZER_PRICE_REFRESH_HOURS")
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(price_book::DEFAULT_REFRESH_HOURS);
                let tick = if hours == 0 { 3600 } else { 1800 };
                self.price_refresh_next = Some(now + std::time::Duration::from_secs(tick));
                if hours > 0
                    && Self::resolved_connection_mode_for(&self.connection_snapshot) != "server"
                {
                    if let Some(book_path) = price_book::default_path() {
                        let providers = self.direct_provider_catalog_snapshot();
                        let inbox = self.price_notice_inbox.clone();
                        tokio::spawn(async move {
                            for (id, config) in providers {
                                let Some(key) = config.api_key.filter(|k| !k.trim().is_empty())
                                else {
                                    continue;
                                };
                                let outcome = price_book::refresh_provider_prices(
                                    &book_path,
                                    &id,
                                    &config.base_url,
                                    &key,
                                    hours * 3600,
                                    price_book::unix_now(),
                                )
                                .await;
                                if let price_book::PriceRefresh::Read { changes, .. } = outcome {
                                    ledger::forget_prices();
                                    if let Ok(mut queue) = inbox.lock() {
                                        queue.extend(changes.iter().map(|c| c.describe()));
                                    }
                                }
                            }
                        });
                    }
                }
            }
            Some(_) => {}
        }
        let moved = match self.price_notice_inbox.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return false,
        };
        for what in moved {
            let message = i18n::t(&self.lang, "price-changed", &[("what", &what)]);
            self.push_system_message(message.into_owned());
        }
        true
    }

    /// Drains finished probes into the chat. Returns whether anything changed.
    pub(super) fn poll_probe_inbox(&mut self) -> bool {
        let finished = match self.probe_inbox.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return false,
        };
        self.probe_busy = false;
        for outcome in finished {
            let message = self.probe_message(&outcome.findings);
            if let Some(session) = self.sessions.get_mut(&outcome.session_id) {
                session.messages.push(ChatMessage {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: MessageRole::System,
                    content: message,
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    kind: None,
                    timestamp: chrono::Utc::now(),
                });
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LITERAL: ModelCost = ModelCost {
        input: 0.435,
        output: 0.87,
        cache_read: Some(0.0036),
        cache_write: None,
    };

    fn endpoint(name: &str, input: f64, output: f64, tps: Option<f64>) -> EndpointInfo {
        EndpointInfo {
            provider: name.into(),
            input: Some(input),
            output: Some(output),
            cache_read: None,
            quantization: Some("fp8".into()),
            context_length: None,
            uptime: Some(99.9),
            throughput: tps,
            latency_ms: None,
        }
    }

    #[test]
    fn a_price_that_matches_the_catalogue_says_so() {
        let f = ProbeFindings {
            provider: "prima".into(),
            model: "mimo".into(),
            literal: Some(LITERAL),
            catalog: Some(LITERAL),
            saved: 12,
            ..Default::default()
        };
        let text = App::default().probe_message(&f);
        assert!(text.contains("0.435 / 0.87"), "{text}");
        assert!(text.contains("12"), "says how many prices it saved: {text}");
        assert!(!text.contains('⚠'), "{text}");
    }

    #[test]
    fn a_price_that_differs_from_the_catalogue_is_flagged() {
        let stale = ModelCost {
            input: 0.5,
            output: 1.0,
            cache_read: None,
            cache_write: None,
        };
        let f = ProbeFindings {
            provider: "prima".into(),
            model: "mimo".into(),
            literal: Some(LITERAL),
            catalog: Some(stale),
            ..Default::default()
        };
        let text = App::default().probe_message(&f);
        assert!(text.contains('⚠'), "{text}");
    }

    #[test]
    fn a_missing_catalogue_price_is_unknown_never_zero() {
        let f = ProbeFindings {
            provider: "newco".into(),
            model: "fast".into(),
            literal: Some(LITERAL),
            catalog: None,
            ..Default::default()
        };
        let text = App::default().probe_message(&f);
        assert!(!text.contains("0 / 0"), "{text}");
    }

    #[test]
    fn the_measured_call_shows_speed_and_the_gap_between_said_and_computed_cost() {
        let f = ProbeFindings {
            provider: "prima".into(),
            model: "mimo".into(),
            literal: Some(LITERAL),
            measured: Some(Measured {
                first_token_ms: Some(820),
                tokens_per_second: Some(94.4),
                prompt_tokens: Some(1000),
                completion_tokens: Some(100),
                cached_tokens: Some(0),
                // 1000 × 0.435 + 100 × 0.87 per million = $0.000522.
                reported_cost_usd: Some(0.000_574_2),
                served_by: Some("Fireworks".into()),
                warm: None,
                error: None,
            }),
            ..Default::default()
        };
        let text = App::default().probe_message(&f);
        assert!(text.contains("820 ms"), "{text}");
        assert!(text.contains("94 tok/s"), "{text}");
        assert!(text.contains("Fireworks"), "{text}");
        assert!(
            text.contains("+10%"),
            "the provider charged 10% over tokens × price: {text}"
        );
    }

    #[test]
    fn a_failed_call_is_reported_not_hidden() {
        let f = ProbeFindings {
            provider: "p".into(),
            model: "m".into(),
            measured: Some(Measured {
                error: Some("401 Unauthorized: bad key".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(App::default()
            .probe_message(&f)
            .contains("401 Unauthorized"));
    }

    #[test]
    fn endpoints_come_as_a_table_with_unknown_speed_left_blank() {
        let f = ProbeFindings {
            provider: "openrouter".into(),
            model: "deepseek/deepseek-v4-flash".into(),
            endpoints: vec![
                endpoint("Databricks", 0.14, 0.28, None),
                endpoint("LithosAI", 0.35, 1.4, Some(720.0)),
            ],
            ..Default::default()
        };
        let text = App::default().probe_message(&f);
        assert!(
            text.contains("Databricks") && text.contains("0.14 / 0.28"),
            "{text}"
        );
        assert!(text.contains("720 tok/s"), "{text}");
        let databricks = text.lines().find(|l| l.contains("Databricks")).unwrap();
        assert!(
            databricks.trim_end().ends_with('—'),
            "unknown speed is a dash: {databricks}"
        );
        assert!(
            text.lines().position(|l| l.contains("Databricks"))
                < text.lines().position(|l| l.contains("LithosAI"))
        );
    }

    #[test]
    fn a_finished_probe_lands_in_its_own_session() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().unwrap();
        app.probe_busy = true;
        app.probe_inbox.lock().unwrap().push(ProbeOutcome {
            session_id: sid,
            findings: ProbeFindings {
                provider: "p".into(),
                model: "m".into(),
                ..Default::default()
            },
        });
        assert!(app.poll_probe_inbox());
        assert!(!app.probe_busy, "a new probe may start now");
        let last = app
            .active_session()
            .unwrap()
            .messages
            .last()
            .unwrap()
            .clone();
        assert!(last.content.contains("```"), "{}", last.content);
        assert!(!app.poll_probe_inbox());
    }

    #[test]
    fn model_names_match_across_prefixes() {
        assert!(same_model("primalabs-ai/MiMo-V2.6-Pro", "mimo-v2.6-pro"));
        assert!(!same_model("mimo-v2.6-pro", "mimo-v2.6-flash"));
    }

    fn measured_with_warm(
        cached: Option<u64>,
        prompt: Option<u64>,
        warm_cost: Option<f64>,
    ) -> ProbeFindings {
        ProbeFindings {
            provider: "prima".into(),
            model: "mimo".into(),
            literal: Some(LITERAL),
            measured: Some(Measured {
                first_token_ms: Some(400),
                prompt_tokens: Some(2000),
                completion_tokens: Some(2),
                cached_tokens: Some(0),
                reported_cost_usd: Some(0.000_87),
                warm: Some(probe::WarmCall {
                    prompt_tokens: prompt,
                    cached_tokens: cached,
                    reported_cost_usd: warm_cost,
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn a_provider_that_caches_the_repeat_says_how_much_and_what_it_saved() {
        let text = App::default().probe_message(&measured_with_warm(
            Some(1900),
            Some(2000),
            Some(0.000_06),
        ));
        assert!(
            text.contains("1900") && text.contains("2000") && text.contains("95%"),
            "{text}"
        );
        // 0.00087 shows to four decimals ($0.0009); a warm call this cheap needs the
        // extra digits so it does not read as free.
        assert!(
            text.contains("$0.0009") && text.contains("$0.00006"),
            "cold and warm cost: {text}"
        );
    }

    #[test]
    fn a_repeat_that_is_as_cold_as_the_first_says_the_provider_does_not_cache() {
        let line = App::default().probe_message(&measured_with_warm(Some(0), Some(2000), None));
        assert!(line.to_lowercase().contains("no"), "{line}");
    }

    #[test]
    fn a_provider_that_does_not_report_cache_is_unknown_not_a_no() {
        let a = App::default().probe_message(&measured_with_warm(None, Some(2000), None));
        let b = App::default().probe_message(&measured_with_warm(Some(0), Some(2000), None));
        assert_ne!(
            a.lines()
                .find(|l| l.starts_with("Caché") || l.starts_with("Cache")),
            b.lines()
                .find(|l| l.starts_with("Caché") || l.starts_with("Cache")),
            "silence and a measured zero must not read the same"
        );
    }

    #[test]
    fn no_label_runs_into_its_value() {
        let text = App::default().probe_message(&measured_with_warm(Some(1900), Some(2000), None));
        assert!(
            text.contains("Precio del proveedor ") || text.contains("Provider price "),
            "{text}"
        );
        assert!(
            text.contains("Coste de la llamada ") || text.contains("Call cost "),
            "{text}"
        );
    }
}
