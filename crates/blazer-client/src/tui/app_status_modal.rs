//! `/status` — the session's portrait: who am I, how much context is left,
//! until when it compacts, what the windows and the cache say.
//!
//! Spec: design-notes/diseno/2026-09-28-rediseno-compactacion.md,
//! §"El modal de /status". The modal presents what the header and
//! `context_metrics` already measure; it measures nothing of its own.

use super::app_context_measure::PromptCountSource;
use super::app_context_measure::TokenSource;
use super::i18n;
use super::modals::hints;
use super::modals::{centered_rect, shrink_to_content, AppModal};
use super::task_models::TaskSlot;
use super::theme::Theme;
use super::token_factor;
use super::App;
use crate::tui::text_utils::compact_token_count;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph, Wrap},
    Frame,
};

/// One immutable snapshot of everything `/status` shows. Built when the
/// modal opens: the picture answers "what is true right now", not "what
/// changed while you read".
#[derive(Clone, Debug, PartialEq)]
pub struct StatusReport {
    // Identity
    pub provider: String,
    pub model: String,
    pub mode: String,
    /// The chat WebSocket this process would dial, token redacted. It used to
    /// be printed by `/server`, which made a technical block the first thing
    /// that command said; it lives here now, where somebody looking for it is.
    pub ws_chat: String,
    /// The client config file `/server` writes to.
    pub config_file: String,
    /// The notices' switch as it is right now: the master, the three boxes and
    /// the threshold (`[notify]`, `BLAZER_NOTIFY=off`, or the server's answer in
    /// server mode). Off from the factory since lote 219 (decision 6.4), and a
    /// person who wants it changed finds the line here and `/status notify`.
    pub notify: super::desktop_notice::NotifySwitches,
    pub workspace: String,
    pub session_id: String,
    /// The provider this session's turn names, when somebody switched it off
    /// (lote 163). `None` is the ordinary case: the next turn goes out with
    /// what it says here.
    pub provider_disabled: Option<String>,
    /// The routes the server already fell back from, each with the provider
    /// that is off and the one that answers instead (lote 163). Empty in direct
    /// mode — there are no routes there and the turn is refused rather than
    /// moved — and empty on a server where nothing is switched off.
    pub disabled_routes: Vec<(String, String, String)>,
    // Context
    pub used: u64,
    pub max: u64,
    pub pct: usize,
    /// true = the provider's own count; false = estimated before the first
    /// response. Rendered as the row's provenance, never blended silently.
    pub real: bool,
    /// Where `used` came from: the provider's report, the model's vocabulary,
    /// a learned correction, or the plain estimate (lote 116).
    pub context_source: TokenSource,
    pub in_tokens: u64,
    pub out_tokens: u64,
    /// Category breakdown. The API only reports the total, so the parts are
    /// estimated — except `system_tokens` when somebody counted it, and the
    /// row says who at the top of every figure. That is the row that
    /// disagreed with `used` by ten thousand tokens on a fresh session.
    /// `conversation` is the subtraction when the provider counted, so the
    /// parts add up to `used` either way.
    pub system_tokens: u64,
    /// Where the system-prompt figure came from. A count and a guess are two
    /// different claims, and the row says which one it is making.
    pub system_source: TokenSource,
    pub tool_tokens: u64,
    pub conversation_tokens: u64,
    // Compaction
    /// Exactly what the core last reported (`compaction_trigger_tokens`),
    /// never recomputed here — same rule the header used to follow.
    pub trigger_tokens: Option<u64>,
    pub free_tokens: u64,
    // Subscription windows (already formatted — the SAME formatter /usage
    // uses, so both surfaces can never disagree about a figure)
    pub windows: Vec<String>,
    // Cache of this sitting; `None` = unknown, `*_complete` = every counted
    // turn reported its split (the field docs on App explain why a partial
    // total is dropped to None instead of billed as exact).
    pub cache_read: Option<u64>,
    pub cache_read_complete: bool,
    pub cache_write: Option<u64>,
    pub cache_write_complete: bool,
    // The last calls of this session from the spending ledger, one printable
    // line each (a dropped cache gets a second line saying why). Empty when
    // no ledger is running or nothing has been recorded yet.
    pub calls: Vec<String>,
    // P4 — the `auto`-mode reviewer: the model that judges High actions (None
    // when no reviewer is configured) and how many blocks this session has
    // accumulated, which is what drives the 3-consecutive / 20-session
    // escalation to the person.
    pub reviewer: Option<String>,
    pub review_blocks: u32,
    /// P5 (105c) and lot 197: how a command is contained here, when the mode is
    /// one whose containment the person has to know about. `None` when this
    /// session is in a mode the row does not belong to — the jail is `auto`'s,
    /// and `/status` says nothing about a jail that is not supposed to be there;
    /// `yolo` has none by decision, except on a platform that has no jail at all,
    /// where the row is about the machine and covers both modes (`jail_notice`).
    pub jail: Option<blazer_core::tools::jail::JailState>,
    /// The server's pieces, as `/api/capabilities` last published them (design
    /// 07-12, §5 step 2). Empty in direct mode: there are no pieces to name.
    pub pieces: Vec<super::server_pieces::ServerPiece>,
    /// What the person wrote about themselves and the tone they chose (lote
    /// 156), as the next turn will carry it. `None` is «nothing written», which
    /// is also what an installation that never opened the page has.
    pub person: Option<blazer_common::personalization::Personalization>,
}

#[derive(Clone)]
pub struct StatusModal {
    pub report: StatusReport,
}

impl App {
    pub(super) fn open_status_modal(&mut self) {
        // Opening the screen is a reason to believe something may be waiting to
        // reach the server: hand it over first, so the figures below are the
        // book, not one machine's half of it.
        self.start_ledger_upload();
        // Kicks off the provider's own count for the *next* open: the screen
        // that is about to be painted must not wait on the network.
        self.spawn_prompt_measure();
        let report = self.build_status_report();
        self.modal = Some(AppModal::Status(StatusModal { report }));
        self.modal_scroll = 0;
    }

    /// The body of `/status`. Mirrors `usage_report`'s snapshot discipline:
    /// name THIS process's provider/model, not whatever a sibling TUI wrote
    /// to `client.toml`.
    pub(super) fn build_status_report(&self) -> StatusReport {
        let sessions = Self::sessions_dir_for_workspace(&Self::current_workspace_dir());
        self.build_status_report_in(&sessions)
    }

    /// [`build_status_report`] over an explicit sessions dir, so a test can
    /// point the reviewer counters at a tempdir instead of the person's real
    /// one — the same seam `/goal` uses.
    pub(super) fn build_status_report_in(&self, sessions_dir: &std::path::Path) -> StatusReport {
        let jail = blazer_core::tools::jail::status();
        self.build_status_report_with(sessions_dir, &jail)
    }

    /// [`build_status_report_in`] with the jail's answer as an argument: the
    /// probe is cached process-wide, and a test has to be able to show the
    /// portrait of a machine without bwrap.
    pub(super) fn build_status_report_with(
        &self,
        sessions_dir: &std::path::Path,
        jail_status: &blazer_core::tools::jail::JailStatus,
    ) -> StatusReport {
        // The pair the turn is actually sent with — the same one the header
        // and the relay request use. This row used to read the local
        // `[connection]` in every mode, so in server mode it announced the
        // direct provider this install had before it was pointed at the
        // server, next to a header that named the session's model (30-11).
        let (pair_model, pair_provider) = self.active_turn_model_pair();
        let model = pair_model.unwrap_or_else(|| "—".to_string());
        let provider = pair_provider.unwrap_or_else(|| self.resolved_connection_mode_snapshot());
        let max = self.resolved_max_context_tokens();
        let (input, output, response_used) = self.displayed_token_counts();

        let entries = self.session_entries_for_current_context();
        let system_prompt = self.current_system_prompt_for_metrics();
        let metrics = blazer_core::compute_context_window_metrics(
            &entries,
            max,
            None,
            system_prompt.as_deref(),
            blazer_core::DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            Some(response_used),
        );

        let measured_system = self.measured_prompt_tokens();
        // The correction this model taught about itself, learned from the turns
        // where the provider did report: if the estimate said 10k and the
        // provider said 17k, this model counts x1.7 what the estimator counts
        // (lote 116). It is only ever applied to figures nobody counted.
        let factor = self.token_factor_for_active_model();
        let real = input > 0;

        let system = match measured_system {
            Some((tokens, _)) => tokens,
            None => token_factor::corrected(metrics.estimated_system_prompt_tokens as u64, factor),
        };
        let system_source = match measured_system {
            Some((_, PromptCountSource::Provider)) => TokenSource::Provider,
            Some((_, PromptCountSource::ModelTokenizer)) => TokenSource::ModelTokenizer,
            None if factor.is_some() => TokenSource::Corrected,
            None => TokenSource::Estimated,
        };
        // The tool results are a few hundred tokens of a prompt that weighs
        // thousands: they keep the estimate and say so.
        let tools = metrics.estimated_tool_tokens as u64;
        let (used, conversation, context_source) = if real {
            // The provider counted the whole prompt; the conversation is the
            // subtraction, so the parts add up to the total by construction.
            (
                input,
                input.saturating_sub(system + tools),
                TokenSource::Provider,
            )
        } else {
            // Nobody counted. Each row carries the estimate — corrected when
            // this model taught a factor — and the total is their sum: a total
            // smaller than a part that IS counted would be the same lie in
            // reverse (29.4k measured under a 17.2k total, 2026-11-30).
            let estimated_conversation = (metrics.estimated_context_tokens as u64)
                .saturating_sub(metrics.estimated_system_prompt_tokens as u64 + tools);
            let conversation = token_factor::corrected(estimated_conversation, factor);
            (
                system + tools + conversation,
                conversation,
                if factor.is_some() {
                    TokenSource::Corrected
                } else {
                    TokenSource::Estimated
                },
            )
        };
        let pct = pct_of(used, max as u64);

        let now = chrono::Utc::now().timestamp();
        let mut window_refs: Vec<&blazer_common::usage::UsageWindow> =
            self.usage_windows_of_this_pair().iter().collect();
        window_refs.sort_by_key(|window| window.window_minutes);
        let windows = window_refs
            .into_iter()
            .map(|window| super::app_usage::format_window(window, now, &self.lang))
            .collect();

        // P4: what `auto` would do with a High action right now, and how many
        // blocks this session has already seen (the counters that escalate to
        // the person).
        let reviewer = super::app_reviewer::reviewer_model_label(
            &self.resolved_connection_mode_snapshot(),
            Self::task_binding(&self.connection_snapshot, TaskSlot::Decision).as_ref(),
            self.server_backend_state.as_ref(),
        );
        let review_blocks =
            self.active_disk_session_id()
                .map(|session| {
                    blazer_core::reviewer::ReviewerStore::in_state_dir(
                        &blazer_core::session_state_dir(sessions_dir, &session),
                    )
                    .load()
                    .session_blocks
                })
                .unwrap_or(0);

        StatusReport {
            provider,
            model,
            mode: self.resolved_connection_mode_snapshot(),
            ws_chat: crate::tui::utils::redact_url_token(&Self::server_chat_ws_url(
                &self
                    .connection_snapshot
                    .server_url
                    .clone()
                    .filter(|url| !url.trim().is_empty())
                    .unwrap_or_else(|| "http://localhost:8080".into()),
            )),
            config_file: Self::client_config_path_for_write()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "—".into()),
            notify: self.notify_switches(),
            provider_disabled: self.disabled_turn_provider(),
            disabled_routes: self.disabled_routes_report(),
            workspace: super::effective_workspace_dir().display().to_string(),
            session_id: self
                .active_disk_session_id()
                .as_deref()
                .map(|id| id.chars().take(8).collect())
                .unwrap_or_else(|| "—".to_string()),
            used,
            max: max as u64,
            pct,
            real,
            context_source,
            in_tokens: input,
            out_tokens: output,
            system_tokens: system,
            system_source,
            tool_tokens: tools,
            conversation_tokens: conversation,
            trigger_tokens: self.compaction_trigger_tokens.map(|t| t as u64),
            free_tokens: (max as u64).saturating_sub(used),
            windows,
            cache_read: self.spent_tokens.cached_input,
            cache_read_complete: self.spent_cache_read_complete,
            cache_write: self.spent_tokens.cache_write_input,
            cache_write_complete: self.spent_cache_write_complete,
            calls: self.recent_call_lines(6),
            reviewer,
            review_blocks,
            jail: self
                .active_session()
                .map(|session| session.mode.clone())
                .and_then(|mode| {
                    super::jail_notice::row_for(
                        &mode,
                        &blazer_core::tools::jail::state(jail_status, self.host),
                    )
                }),
            // Direct mode talks to a provider, not to a server: it has no
            // pieces, and naming an old list here would be a claim about
            // something that is not in the conversation any more.
            pieces: if self.resolved_connection_mode_snapshot() == "server" {
                self.server_pieces.clone()
            } else {
                Vec::new()
            },
            // The same reader the next turn's prompt uses, so the portrait
            // cannot claim a person that the turn will not carry.
            person: Self::personalization(),
        }
    }

    /// The routes the server says it fell back from (lote 163), each with who
    /// answers instead.
    ///
    /// The route words are the server's own (`oracle`, `vision`, `default`…):
    /// the fallback is its decision, and a friendlier name invented here would
    /// make `/status` disagree with the payload somebody debugs against. Who
    /// answers comes from the same payload — the live provider the server
    /// publishes for that route, and the default when the route has no live
    /// entry of its own.
    fn disabled_routes_report(&self) -> Vec<(String, String, String)> {
        let Some(state) = self.server_backend_state.as_ref() else {
            return Vec::new();
        };
        if state.disabled_routes.is_empty() {
            return Vec::new();
        }
        let live_for = |route: &str| -> Option<String> {
            let from_routes = state.routes.as_ref().and_then(|routes| {
                let view = match route {
                    "agent" => routes.agent.as_ref(),
                    "fim" => routes.fim.as_ref(),
                    "vision" => routes.vision.as_ref(),
                    "oracle" => routes.oracle.as_ref(),
                    "ocr" => routes.ocr.as_ref(),
                    "title" => routes.title.as_ref(),
                    "embeddings" => routes.embeddings.as_ref(),
                    "decision" => routes.decision.as_ref(),
                    _ => None,
                };
                view.map(|view| view.provider_id.clone())
                    .filter(|id| !id.trim().is_empty())
            });
            let from_configured = match route {
                "default" => Some(state.active_provider_id.clone()),
                "fim" => state.configured_fim_provider_id.clone(),
                "vision" => state.configured_vision_provider_id.clone(),
                "oracle" => state.configured_oracle_provider_id.clone(),
                "ocr" => state.configured_ocr_provider_id.clone(),
                "title" => state.configured_title_provider_id.clone(),
                "decision" => state.configured_decision_provider_id.clone(),
                _ => None,
            };
            from_routes.or(from_configured)
        };
        let mut rows: Vec<(String, String, String)> = state
            .disabled_routes
            .iter()
            .map(|(route, off)| {
                // A route the payload publishes no live provider for is served
                // by the agent route — the chain the server itself falls back
                // through for most of them.
                let instead = live_for(route).unwrap_or_else(|| state.active_provider_id.clone());
                (route.clone(), off.clone(), instead)
            })
            .collect();
        rows.sort();
        rows
    }

    /// `/status notify …` — the notices' switch, from the terminal.
    ///
    /// `/status` already says how it is; this is the way to change it without
    /// editing the file, which is what decision 6.4 asks for. It is a
    /// subcommand of the family that shows it rather than a new loose order
    /// (`AGENTS.md`, «One order per family»). In server mode the answer is the
    /// server's, because the preference travels between devices: the boxes are
    /// the server's and the file is not this machine's business.
    pub(super) fn status_command(&mut self, args: &[&str]) -> String {
        let usage = i18n::t_simple(&self.lang, "status-notify-usage").to_string();
        let Some(what) = args.first().copied() else {
            return usage;
        };
        // `on` / `off` for the master switch, or `box on|off` for one of the
        // three under it.
        let spelled = what.trim().to_ascii_lowercase();
        let (field, rest) = match spelled.as_str() {
            "on" | "off" => ("desktop", &args[..]),
            box_name @ ("coder" | "largas" | "long" | "permisos" | "permissions") => {
                (box_name, &args[1..])
            }
            "segundos" | "seconds" => {
                let Some(value) = args.get(1).and_then(|value| value.trim().parse::<u32>().ok())
                else {
                    return usage;
                };
                if value == 0 {
                    return usage;
                }
                return self.set_notify_switch("long_task_seconds", value > 0, Some(value));
            }
            _ => return i18n::t(&self.lang, "status-notify-unknown", &[("usage", &usage)]).to_string(),
        };
        let Some(state) = rest.first().map(|value| value.trim().to_ascii_lowercase()) else {
            return usage;
        };
        let on = match state.as_str() {
            "on" => true,
            "off" => false,
            _ => return usage,
        };
        let field = match field {
            "desktop" => "enabled",
            "coder" => "coder",
            "largas" | "long" => "long_tasks",
            "permisos" | "permissions" => "permissions",
            _ => return usage,
        };
        self.set_notify_switch(field, on, None)
    }
}

/// The tone of `/status`'s person row: `calidez+, emoji−`, or `por defecto`.
///
/// The axis names are translated and the direction is the sign every language
/// reads the same way; a sentence per axis would turn one row into four lines
/// of portrait, which is not what somebody asks `/status` for.
fn tone_words(
    person: &blazer_common::personalization::Personalization,
    lang: &unic_langid::LanguageIdentifier,
) -> String {
    use blazer_common::personalization::{Axis, ToneAxis};
    let mut parts = Vec::new();
    for axis in ToneAxis::ALL {
        let direction = person.tone.axis(axis);
        let sign = match direction {
            Axis::Default => continue,
            Axis::Less => "−",
            Axis::More => "+",
        };
        let key = format!("status-person-axis-{}", axis.key());
        parts.push(format!("{}{sign}", i18n::t_simple(lang, &key)));
    }
    if parts.is_empty() {
        i18n::t_simple(lang, "status-person-tone-default").to_string()
    } else {
        parts.join(", ")
    }
}

/// The word `/status` prints beside a figure, per link of the ladder. One
/// function so the context row and the breakdown can never say two different
/// things about the same number.
fn source_word(source: TokenSource, lang: &unic_langid::LanguageIdentifier) -> String {
    match source {
        TokenSource::Provider => i18n::t_simple(lang, "status-source-provider").to_string(),
        TokenSource::ModelTokenizer => i18n::t_simple(lang, "status-source-tokenizer").to_string(),
        TokenSource::Corrected => i18n::t_simple(lang, "status-source-corrected").to_string(),
        TokenSource::Estimated => i18n::t_simple(lang, "status-source-estimated").to_string(),
    }
}

/// A cache figure the provider never gave is "desconocida" — but the reason
/// differs, and the difference is the whole point of the completeness flags.
fn cache_word(
    value: Option<u64>,
    complete: bool,
    lang: &unic_langid::LanguageIdentifier,
) -> String {
    match value {
        Some(v) => i18n::t(
            lang,
            "status-cache-tokens",
            &[("tokens", &compact_token_count(v))],
        )
        .to_string(),
        None if complete => i18n::t_simple(lang, "status-cache-unknown-full").to_string(),
        None => i18n::t_simple(lang, "status-cache-unknown-partial").to_string(),
    }
}

/// `73500 / 200000` → `37`. Same denominator as the header: percent of the
/// FULL max, never of the compaction threshold (live finding 2026-07-06).
pub(super) fn pct_of(value: u64, max: u64) -> usize {
    if max == 0 {
        return 0;
    }
    (((value as f64 / max as f64) * 100.0).round() as usize).min(999)
}

/// Floor each segment, then hand the leftover cells one at a time to the
/// largest fractions. Sum of the result is always exactly `width`.
fn bar_cells(values: &[u64], width: usize) -> Vec<usize> {
    let total: u128 = values.iter().map(|v| *v as u128).sum::<u128>().max(1);
    let mut cells = Vec::with_capacity(values.len());
    let mut fracs = Vec::with_capacity(values.len());
    let mut used = 0usize;
    for v in values {
        let exact = *v as u128 * width as u128;
        let floor = (exact / total) as usize;
        cells.push(floor);
        used += floor;
        fracs.push(exact % total);
    }
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(fracs[i]));
    let mut left = width.saturating_sub(used);
    let mut k = 0usize;
    while left > 0 && !order.is_empty() {
        cells[order[k % order.len()]] += 1;
        left -= 1;
        k += 1;
    }
    cells
}

fn bar_line(report: &StatusReport, inner_width: u16, theme: &Theme) -> Line<'static> {
    let values = [
        report.system_tokens,
        report.tool_tokens,
        report.conversation_tokens,
        report.free_tokens,
    ];
    let colors = [theme.primary, theme.accent, theme.success, theme.bg_darker];
    Line::from(
        bar_cells(&values, inner_width as usize)
            .into_iter()
            .zip(colors)
            .map(|(n, color)| Span::styled(" ".repeat(n), Style::default().bg(color)))
            .collect::<Vec<_>>(),
    )
}

fn build_status_lines(
    report: &StatusReport,
    inner_width: u16,
    lang: &unic_langid::LanguageIdentifier,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let dim = Style::default().fg(theme.fg_dim);
    let key = |s: &str| Span::styled(format!("{s:<11}"), dim);
    // Every row name of the portrait, in the reader's language. The `{:<11}`
    // padding stays here: it is layout, not wording.
    let t = |name: &str| i18n::t_simple(lang, name).to_string();
    let mut lines = Vec::new();

    // Identity
    lines.push(Line::from(vec![
        key(&t("status-row-model")),
        Span::styled(
            report.model.clone(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(vec![
        key(&t("status-row-provider")),
        Span::raw(report.provider.clone()),
    ]));
    // Lote 163: a provider somebody switched off, said where a person looks
    // when a turn does not answer. The session's own comes first — that is the
    // one that will refuse the next send — then every route the server already
    // fell back from, which would otherwise answer from somewhere else without
    // a word.
    if let Some(provider) = &report.provider_disabled {
        lines.push(Line::from(Span::styled(
            i18n::t(
                lang,
                "status-provider-disabled",
                &[("provider", provider)],
            )
            .to_string(),
            Style::default().fg(theme.warning),
        )));
    }
    for (route, off, instead) in &report.disabled_routes {
        lines.push(Line::from(Span::styled(
            i18n::t(
                lang,
                "status-route-disabled",
                &[("route", route), ("provider", off), ("instead", instead)],
            )
            .to_string(),
            Style::default().fg(theme.warning),
        )));
    }
    lines.push(Line::from(vec![
        key(&t("status-row-mode")),
        Span::raw(report.mode.clone()),
    ]));
    // P5 and lot 197: `auto` is the mode where the reviewer answers and the
    // person hardly intervenes, so the jail is what contains a command. Its row
    // reads as a sentence, in both languages, and names the reason this machine
    // has: no bwrap on Linux, no jail at all on macOS and Windows
    // (`jail_notice`). On a platform with no jail the same row speaks for
    // `yolo` too, because there neither mode contains anything.
    if let Some(state) = &report.jail {
        lines.push(Line::from(Span::styled(
            super::jail_notice::status_row(lang, state),
            dim,
        )));
    }
    // P4: the reviewer takes High actions in `auto`, so `/status` says whether
    // there is one, which model judges them, and how many blocks the session
    // carries — the figure that sends the next High action to the person.
    let reviewer_line = match &report.reviewer {
        Some(model) => i18n::t(
            lang,
            "status-auto-reviewer",
            &[
                ("model", model),
                ("blocks", &report.review_blocks.to_string()),
            ],
        )
        .into_owned(),
        None => i18n::t(
            lang,
            "status-auto-reviewer-none",
            &[("blocks", &report.review_blocks.to_string())],
        )
        .into_owned(),
    };
    // The whole sentence comes from the locale: the row is new, so unlike the
    // older hard-coded Spanish labels above it speaks both languages.
    lines.push(Line::from(Span::styled(reviewer_line, dim)));
    lines.push(Line::from(vec![
        key(&t("status-row-ws-chat")),
        Span::styled(report.ws_chat.clone(), dim),
    ]));
    lines.push(Line::from(vec![
        key(&t("status-row-config")),
        Span::styled(report.config_file.clone(), dim),
    ]));
    // The one switch, named where the config file is already named: what it is
    // now, what it covers, and the line that changes it.
    let notices = if !report.notify.desktop {
        t("status-notices-off")
    } else {
        let box_line = |on: bool, key: &str| format!("{}{}", if on { "+" } else { "-" }, t(key));
        i18n::t(
            lang,
            "status-notices-on",
            &[
                ("coder", &box_line(report.notify.coder, "status-notices-coder")),
                ("long", &box_line(report.notify.long_tasks, "status-notices-long")),
                (
                    "permissions",
                    &box_line(report.notify.permissions, "status-notices-permissions"),
                ),
                ("secs", &report.notify.long_task_seconds.to_string()),
            ],
        )
        .to_string()
    };
    lines.push(Line::from(vec![
        key(&t("status-row-notices")),
        Span::styled(notices, dim),
    ]));
    // Lote 156: what the person wrote about themselves and the tone they
    // chose, as the next turn will carry it. Without it the row says so, because
    // a portrait that stays silent reads as «there is nothing of the sort».
    let person_line = match &report.person {
        None => t("status-person-none"),
        Some(person) => {
            let instructions = match person.instructions_text() {
                Some(text) => i18n::t(
                    lang,
                    "status-person-instructions",
                    &[("chars", &text.chars().count().to_string())],
                )
                .to_string(),
                None => t("status-person-instructions-none"),
            };
            let tone = i18n::t(
                lang,
                "status-person-tone",
                &[("tone", &tone_words(person, lang))],
            )
            .to_string();
            let mut line = String::new();
            if let Some(nickname) = person.nickname_text() {
                line.push_str(nickname);
                line.push_str(" · ");
            }
            line.push_str(&format!("{instructions} · {tone}"));
            line
        }
    };
    lines.push(Line::from(vec![
        key(&t("status-row-person")),
        Span::styled(person_line, dim),
    ]));
    lines.push(Line::from(vec![
        key(&t("status-row-folder")),
        Span::raw(report.workspace.clone()),
    ]));
    lines.push(Line::from(vec![
        key(&t("status-row-session")),
        Span::raw(report.session_id.clone()),
    ]));
    lines.push(Line::default());

    // Context: the API's own count when there is one, an estimate labeled
    // as such when there is not. The two are never blended silently.
    let origen = source_word(report.context_source, lang);
    lines.push(Line::from(vec![
        key(&t("status-row-context")),
        Span::raw(
            i18n::t(
                lang,
                "status-context-value",
                &[
                    ("used", &compact_token_count(report.used)),
                    ("max", &compact_token_count(report.max)),
                    ("pct", &report.pct),
                    ("source", &origen),
                ],
            )
            .to_string(),
        ),
    ]));
    lines.push(bar_line(report, inner_width, theme));
    // The label carries the provenance, one word for each link of the ladder:
    // the provider's count, the model's own vocabulary, the correction this
    // model taught, and the plain estimate.
    let system_label = match report.system_source {
        TokenSource::Provider => t("status-breakdown-system-provider"),
        TokenSource::ModelTokenizer => t("status-breakdown-system-tokenizer"),
        TokenSource::Corrected => t("status-breakdown-system-corrected"),
        TokenSource::Estimated => t("status-breakdown-system"),
    };
    for (label, tokens) in [
        (system_label, report.system_tokens),
        (t("status-breakdown-tools"), report.tool_tokens),
        (t("status-breakdown-conversation"), report.conversation_tokens),
        (t("status-breakdown-free"), report.free_tokens),
    ] {
        lines.push(Line::from(vec![
            Span::raw(format!("  {label:<16}")),
            Span::raw(format!("{:>10}", compact_token_count(tokens))),
            Span::raw(format!("  {:>3}%", pct_of(tokens, report.max))),
        ]));
    }
    if let Some(trigger) = report.trigger_tokens {
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {}: ", t("status-until-compaction")),
                Style::default().fg(theme.warning),
            ),
            Span::raw(
                i18n::t(
                    lang,
                    "status-compaction-value",
                    &[
                        (
                            "free",
                            &compact_token_count(trigger.saturating_sub(report.used)),
                        ),
                        ("trigger", &compact_token_count(trigger)),
                    ],
                )
                .to_string(),
            ),
        ]));
    }
    lines.push(Line::default());

    // Subscription windows: the same formatted lines /usage prints, so the
    // two surfaces can never disagree about a figure.
    if report.windows.is_empty() {
        lines.push(Line::from(vec![
            key(&t("status-row-windows")),
            Span::styled(t("status-windows-none"), dim),
        ]));
    } else {
        lines.push(Line::from(vec![key(&t("status-row-windows"))]));
        for window in &report.windows {
            lines.push(Line::from(format!("  {window}")));
        }
    }
    lines.push(Line::default());

    // Cache of this sitting — where the PrimaLabs overcharge showed up
    // (diseno/2026-09-27-control-de-gasto.md): if a turn lost the split,
    // the total says so instead of billing guesses as exact.
    lines.push(Line::from(vec![
        key(&t("status-row-cache")),
        Span::raw(
            i18n::t(
                lang,
                "status-cache-read",
                &[(
                    "value",
                    &cache_word(report.cache_read, report.cache_read_complete, lang),
                )],
            )
            .to_string(),
        ),
    ]));
    lines.push(Line::from(vec![Span::raw(format!(
        "{:<11}{}",
        "",
        i18n::t(
            lang,
            "status-cache-write",
            &[(
                "value",
                &cache_word(report.cache_write, report.cache_write_complete, lang),
            )],
        )
    ))]));

    // The calls behind those numbers, newest last — and the reason whenever a
    // call lost its cache.
    if !report.calls.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(vec![key(&t("status-row-calls"))]));
        for call in &report.calls {
            lines.push(Line::from(format!("  {call}")));
        }
    }

    // The server's pieces (design 07-12, §5 step 2): what it can have running
    // on its own, and why one of them is not. The state and the reason are the
    // server's own words, so the two surfaces can never disagree; direct mode
    // has no pieces and this block does not exist there.
    if !report.pieces.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(vec![key(&t("status-row-pieces"))]));
        for piece in &report.pieces {
            let state = piece.state_word(lang);
            let row = i18n::t(
                lang,
                "pieces-row",
                &[("name", &piece.heading(lang)), ("state", &state)],
            )
            .to_string();
            // A piece that is not on is the one thing in this portrait that is
            // a warning rather than a figure.
            let style = if piece.state == "on" {
                Style::default()
            } else {
                Style::default().fg(theme.warning)
            };
            lines.push(Line::from(Span::styled(format!("  {row}"), style)));
            if let Some(detail) = piece.detail(lang) {
                lines.push(Line::from(Span::styled(format!("    {detail}"), dim)));
            }
            if let Some(restart) = piece.restart_line(lang) {
                lines.push(Line::from(Span::styled(format!("    {restart}"), dim)));
            }
        }
    }
    lines
}

pub fn render_status_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let modal = match app.modal.as_ref() {
        Some(AppModal::Status(m)) => m.clone(),
        _ => return,
    };
    let outer = centered_rect(80, 85, f.area());
    let inner_width = outer.width.saturating_sub(2); // the two borders
    let lines = build_status_lines(&modal.report, inner_width, &app.lang, theme);
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    // Rows after wrapping, not lines: a long path takes several.
    let rows = paragraph.line_count(inner_width);
    let area = shrink_to_content(outer, u16::try_from(rows).unwrap_or(u16::MAX));
    app.modal_rendered_area = Some(area);
    f.render_widget(Clear, area);
    let legend = hints::Legend::new(&app.lang, &[("Esc", hints::label::CLOSE)]);
    let block = hints::picker_block(
        i18n::t_simple(&app.lang, "status-modal-title").to_string(),
        &legend.hints(),
        area.width,
        theme,
    );
    f.render_widget(paragraph.block(block), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::usage::UsageWindow;
    use ratatui::{backend::TestBackend, Terminal};

    fn render_status(app: &mut App, w: u16, h: u16) -> (String, ratatui::layout::Rect) {
        let theme = Theme::default();
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_status_modal(f, app, &theme))
            .unwrap();
        let area = app.modal_rendered_area.expect("modal area recorded");
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        (screen, area)
    }

    /// P5 and lot 197: `/status` has to say whether `auto` is contained, in the
    /// person's language — and say nothing about a jail that belongs to another
    /// mode on a machine that has one.
    #[test]
    fn the_portrait_says_whether_auto_is_jailed() {
        use blazer_core::tools::jail::{JailProblem, JailState, JailStatus, Platform};

        let mut app = App::default();
        let sessions = std::path::PathBuf::from("/tmp/blazer-no-such-sessions");
        app.sessions.clear();
        app.host = Platform::Linux;
        let mut auto = crate::tui::session_state::TuiSessionState::new("k".into());
        auto.mode = "auto".into();
        app.sessions.insert("k".into(), auto);
        app.active_session_id = Some("k".into());

        let text_of = |report: &StatusReport| -> String {
            build_status_lines(report, 78, &app.lang, &Theme::default())
                .iter()
                .flat_map(|line| line.spans.iter().map(|span| span.content.to_string()))
                .collect::<Vec<_>>()
                .join("")
        };

        let ready = app.build_status_report_with(&sessions, &JailStatus::Ready);
        assert_eq!(ready.jail, Some(JailState::Active));
        assert!(
            text_of(&ready).contains("bwrap"),
            "the jail's row names bwrap: {}",
            text_of(&ready)
        );

        let missing = app.build_status_report_with(&sessions, &JailStatus::Missing);
        let portrait = text_of(&missing);
        let expected = i18n::t_simple(&app.lang, "status-auto-jail-missing").to_string();
        assert!(
            portrait.contains(&expected),
            "the row must be the locale's sentence, in both languages: {portrait}"
        );
        assert_eq!(
            missing.jail,
            Some(JailState::Unusable(JailProblem::Missing)),
            "Linux without bwrap is a state of its own"
        );

        // Another mode: the jail is not its business and the row is not there.
        app.sessions.get_mut("k").unwrap().mode = "ask".into();
        let asked = app.build_status_report_with(&sessions, &JailStatus::Missing);
        assert_eq!(asked.jail, None);
        assert!(
            !text_of(&asked).contains(&expected),
            "an ask session must not talk about the auto jail: {}",
            text_of(&asked)
        );

        // And `yolo`, the decision of 06-12 on a machine that has a jail: no
        // cage, so no row at all.
        app.sessions.get_mut("k").unwrap().mode = "yolo".into();
        let yolo = app.build_status_report_with(&sessions, &JailStatus::Ready);
        assert_eq!(yolo.jail, None, "yolo has no jail to talk about");
        assert!(
            !text_of(&yolo).contains("Jaula de AUTO"),
            "a yolo session must not claim a jail: {}",
            text_of(&yolo)
        );
    }

    /// Lot 197, decision 12: on a platform that has no jail, the state is the
    /// machine's and not the mode's, so `auto` **and** `yolo` say that neither
    /// one isolates — and it is one sentence, not a generic «sin jaula».
    #[test]
    fn on_a_platform_without_a_jail_auto_and_yolo_say_the_same() {
        use blazer_core::tools::jail::{JailState, JailStatus, Platform};

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let sessions = std::path::PathBuf::from("/tmp/blazer-no-such-sessions");
        app.sessions.clear();
        app.host = Platform::Windows;
        let mut session = crate::tui::session_state::TuiSessionState::new("k".into());
        session.mode = "auto".into();
        app.sessions.insert("k".into(), session);
        app.active_session_id = Some("k".into());

        // One row per line, so the sentence can be compared on its own: the
        // rest of the portrait carries figures that differ between the two runs.
        let portrait_of = |app: &App, report: &StatusReport| -> String {
            build_status_lines(report, 78, &app.lang, &Theme::default())
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let auto = app.build_status_report_with(&sessions, &JailStatus::Missing);
        assert_eq!(auto.jail, Some(JailState::NoPlatform(Platform::Windows)));
        let auto_text = portrait_of(&app, &auto);
        assert!(
            auto_text.contains("Windows") && auto_text.contains("yolo"),
            "the auto row names the platform and the mode it also covers: {auto_text}"
        );

        app.sessions.get_mut("k").unwrap().mode = "yolo".into();
        let yolo = app.build_status_report_with(&sessions, &JailStatus::Missing);
        assert_eq!(
            yolo.jail,
            Some(JailState::NoPlatform(Platform::Windows)),
            "yolo is not contained either, and the row is about the machine"
        );
        let yolo_text = portrait_of(&app, &yolo);
        let sentence = |text: &str| -> String {
            text.lines()
                .find(|line| line.contains("no hay jaula"))
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(
            sentence(&yolo_text),
            sentence(&auto_text),
            "one sentence covers both modes on a platform that has no jail"
        );

        // On Linux the same yolo session says nothing: the cage is `auto`'s.
        app.host = Platform::Linux;
        let linux = app.build_status_report_with(&sessions, &JailStatus::Missing);
        assert_eq!(linux.jail, None);
    }

    /// Step 2 of the pieces design (07-12): `/status` names the server's
    /// pieces with the state and the reason the server gave — and says nothing
    /// at all in direct mode, where there are no pieces to name.
    #[test]
    fn the_portrait_names_the_server_pieces_and_their_reason() {
        use crate::tui::server_pieces::{PieceName, ServerPiece};

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.sessions.clear();
        app.connection_snapshot.mode = Some("server".into());
        app.server_pieces = vec![
            ServerPiece {
                id: "runner".into(),
                kind: "service".into(),
                name: PieceName {
                    es: "Ejecutor en jaula".into(),
                    en: "Sandboxed runner".into(),
                },
                capabilities: vec!["coder".into()],
                url_env: "BLAZER_RUNNER_URL".into(),
                restart_env: "BLAZER_RUNNER_RESTART_URL".into(),
                address: Some("http://blazer-runner:5100".into()),
                state: "on".into(),
                reason: None,
                restart: "not_needed".into(),
                can_restart: false,
                version: Some("0.4.0".into()),
                api: Some(1),
                checked_at: None,
            },
            ServerPiece {
                id: "snippet-runner".into(),
                name: PieceName {
                    es: "Ejecutor de fragmentos".into(),
                    en: "Snippet runner".into(),
                },
                state: "broken".into(),
                reason: Some("no answer within 2 s at /health".into()),
                restart: "unavailable".into(),
                restart_env: "BLAZER_SNIPPET_RUNNER_RESTART_URL".into(),
                ..Default::default()
            },
        ];

        let sessions = std::path::PathBuf::from("/tmp/blazer-no-such-sessions");
        let text_of = |report: &StatusReport| -> String {
            build_status_lines(report, 110, &app.lang, &Theme::default())
                .iter()
                .flat_map(|line| line.spans.iter().map(|span| span.content.to_string()))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let report = app.build_status_report_with(&sessions, &blazer_core::tools::jail::JailStatus::Ready);
        let portrait = text_of(&report);
        assert!(portrait.contains("Piezas"), "the block has its own row: {portrait}");
        assert!(
            portrait.contains("Ejecutor en jaula 0.4.0 · encendida"),
            "an on piece reads as the server said: {portrait}"
        );
        assert!(
            portrait.contains("no answer within 2 s at /health"),
            "a piece that fell says why: {portrait}"
        );
        assert!(
            portrait.contains("BLAZER_SNIPPET_RUNNER_RESTART_URL"),
            "and says nobody can restart it: {portrait}"
        );

        // Direct mode: the same rows are not a claim about a provider.
        app.connection_snapshot.mode = Some("direct".into());
        let direct = app.build_status_report_with(&sessions, &blazer_core::tools::jail::JailStatus::Ready);
        assert!(direct.pieces.is_empty(), "direct mode has no pieces");
        let portrait = text_of(&direct);
        assert!(
            !portrait.contains("Ejecutor en jaula"),
            "not one piece may be named in direct mode: {portrait}"
        );
    }

    /// 105d: the row gives the reason that is true on this machine, not the one
    /// that would be true on another. Linux is missing a package; Windows and
    /// macOS never had a jail, and «no encuentro bwrap» there would send the
    /// person looking for something that cannot help.
    #[test]
    fn the_portrait_gives_the_jail_reason_of_the_platform() {
        use blazer_core::tools::jail::{JailState, JailStatus, Platform};

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let mut auto = crate::tui::session_state::TuiSessionState::new("k".into());
        auto.mode = "auto".into();
        app.sessions.insert("k".into(), auto);
        app.active_session_id = Some("k".into());

        let mut screen_of = |host: Platform, jail: JailStatus| -> String {
            app.host = host;
            app.open_status_modal();
            if let Some(AppModal::Status(modal)) = app.modal.as_mut() {
                modal.report.jail = Some(blazer_core::tools::jail::state(&jail, host));
            }
            render_status(&mut app, 200, 50).0
        };

        // Linux without bwrap: the row names the package that is missing.
        let linux = screen_of(Platform::Linux, JailStatus::Missing);
        assert!(
            linux.contains("no encuentro bwrap"),
            "Linux's reason: {linux:?}"
        );

        // Windows: there is no jail on that platform, and the row says that
        // instead of blaming a package nobody there was going to install. It
        // speaks for `yolo` too, because there neither mode contains anything.
        let windows = screen_of(Platform::Windows, JailStatus::Missing);
        assert!(
            windows.contains("En Windows no hay jaula"),
            "Windows' own reason: {windows:?}"
        );
        assert!(
            windows.contains("yolo"),
            "the row covers both modes: {windows:?}"
        );
        assert!(
            !windows.contains("bwrap"),
            "no bwrap on Windows: {windows:?}"
        );

        app.sessions.get_mut("k").unwrap().mode = "yolo".into();
        app.host = Platform::Windows;
        app.open_status_modal();
        let yolo = render_status(&mut app, 200, 50).0;
        assert!(
            !yolo.contains("Jaula de AUTO"),
            "yolo must not claim a jail: {yolo:?}"
        );
        assert_eq!(
            app.modal.as_ref().and_then(|modal| match modal {
                AppModal::Status(modal) => modal.report.jail.clone(),
                _ => None,
            }),
            Some(JailState::NoPlatform(Platform::Windows)),
            "on a platform that has no jail the row is about the machine"
        );
    }

    #[test]
    fn the_status_command_opens_the_modal() {
        let mut app = App::default();
        app.handle_command("/status");
        assert!(
            matches!(app.modal, Some(AppModal::Status(_))),
            "/status must open the status modal"
        );
    }

    #[test]
    fn the_st_alias_opens_it_too() {
        let mut app = App::default();
        app.handle_command("/st");
        assert!(matches!(app.modal, Some(AppModal::Status(_))));
    }

    #[test]
    fn the_report_names_the_session_on_disk_not_the_panel_key() {
        let mut app = App::default();
        let mut state = crate::tui::session_state::TuiSessionState::new("panel-key".to_string());
        state.session = Some(blazer_core::SessionIndexEntry {
            id: "abcdef12-3456-7890".to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-11-11T00:00:00Z".into(),
            last_updated: "2026-11-11T00:00:00Z".into(),
        });
        app.sessions.clear();
        app.sessions.insert("panel-key".to_string(), state);
        app.active_session_id = Some("panel-key".to_string());

        let report = app.build_status_report();

        assert_eq!(
            report.session_id, "abcdef12",
            "the panel key is not the id the session lives under on disk"
        );
    }

    /// `/status` names the notices' switch, in both directions: a person who
    /// wants them gone has no other place to find the line, and the row next to
    /// `Config` is where the switch and the three boxes under it are named
    /// (04-12, lote 219). The path is the thread-local test override — the
    /// person's own config must never decide whether this passes.
    #[test]
    fn the_status_modal_names_the_desktop_notice_switch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[notify]\ndesktop = true\n").unwrap();
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path.clone());

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_en();
        app.open_status_modal();
        let (screen, _) = render_status(&mut app, 100, 45);
        assert!(screen.contains("Notices"), "the row: {screen}");
        for part in ["+Coder jobs", "+long tasks", "+permissions and questions"] {
            assert!(screen.contains(part), "the box {part} is not in: {screen}");
        }
        assert!(
            screen.contains("60 s"),
            "the threshold as it stands: {screen}"
        );
        assert!(
            screen.contains("/status notify` changes them"),
            "the line that changes them: {screen}"
        );

        std::fs::write(&path, "[notify]\ndesktop = false\n").unwrap();
        app.open_status_modal();
        let (screen, _) = render_status(&mut app, 100, 45);
        assert!(
            screen.contains("off · `/status notify on` turns them on"),
            "the switch as it stands: {screen}"
        );
    }

    /// Lote 219: the switch can be flipped without editing the file, from the
    /// family that is already there (`/status notify`), in the spelling each
    /// language reads: the master with `on`/`off`, one box by its name, and the
    /// threshold in seconds. `/status` is where the row is, so it is where the
    /// hand goes.
    #[test]
    fn the_notify_subcommand_flips_the_switch_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[notify]\ndesktop = true\n").unwrap();
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path.clone());

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_en();
        let read = || crate::tui::desktop_notice::switches_at(Some(&path));

        app.status_command(&["off"]);
        assert!(!read().desktop, "the master switch goes off");
        app.status_command(&["on"]);
        assert!(read().desktop, "and comes back on");

        app.status_command(&["largas", "off"]);
        assert!(!read().long_tasks && read().desktop, "one box, not the master");
        app.status_command(&["permissions", "off"]);
        assert!(!read().permissions);
        app.status_command(&["coder", "off"]);
        assert!(!read().coder);

        app.status_command(&["segundos", "300"]);
        assert_eq!(read().long_task_seconds, 300, "the threshold, in seconds");

        // A name nobody knows is not a write: it answers with the usage line.
        app.status_command(&["que"]);
        assert!(read().desktop, "an unknown box changes nothing");
    }

    /// Lote 156: `/status` says whether the person wrote anything — their
    /// nickname, how long their instructions are and which tone axes carry an
    /// opinion — and says plainly when they wrote nothing, because a silent row
    /// reads as «there is nothing of the sort» rather than «you have not set
    /// it». The path is the thread-local test override: the person's own config
    /// must never decide whether this passes.
    #[test]
    fn the_status_modal_says_what_the_person_asked_of_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[ui]\ntheme = \"default\"\n").unwrap();
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path.clone());

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_en();
        app.open_status_modal();
        let (screen, _) = render_status(&mut app, 100, 45);
        assert!(screen.contains("Person"), "the row: {screen}");
        assert!(
            screen.contains("no instructions and no tone"),
            "nothing written must say so: {screen}"
        );

        std::fs::write(
            &path,
            "[ui]\ntheme = \"default\"\n\n[person]\nnickname = \"Alex\"\n\
             instructions = \"Always answer in Spanish.\"\n\n[person.tone]\n\
             warmth = \"more\"\nemoji = \"less\"\n",
        )
        .unwrap();
        app.open_status_modal();
        let (screen, _) = render_status(&mut app, 110, 45);
        assert!(screen.contains("Alex"), "the nickname: {screen}");
        assert!(
            screen.contains("instructions written (25 characters)"),
            "the instructions, counted: {screen}"
        );
        assert!(screen.contains("warmth+"), "the tone: {screen}");
        assert!(screen.contains("emoji−"), "the tone: {screen}");
        assert!(
            !screen.contains("no instructions and no tone"),
            "the row still says nothing was written: {screen}"
        );
    }

    #[test]
    fn the_modal_draws_a_frame_with_its_legend() {
        let mut app = App::default();
        app.open_status_modal();
        let (screen, area) = render_status(&mut app, 100, 30);
        assert!(screen.contains("/status"), "title missing: {screen:?}");
        assert!(screen.contains("Esc"), "legend missing: {screen:?}");
        assert!(area.height >= 3, "a modal must keep a frame");
    }

    /// P4 — `/status` says whether `auto` carries a reviewer, which model
    /// judges the High actions, and how many blocks the session has already
    /// seen. Without one it says so plainly instead of staying silent (which
    /// would read as "auto reviews", the thing this task exists to make true).
    #[test]
    fn the_status_row_says_whether_auto_carries_a_reviewer_and_its_blocks() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.open_status_modal();
        let (screen, _) = render_status(&mut app, 110, 44);
        assert!(
            screen.contains("Revisor del modo auto: no"),
            "no reviewer must be stated, not omitted: {screen:?}"
        );
        assert!(
            screen.contains("las acciones de riesgo alto te preguntan a ti"),
            "and it says what auto does instead of reviewing: {screen:?}"
        );

        if let Some(AppModal::Status(modal)) = app.modal.as_mut() {
            modal.report.reviewer = Some("d1-2B".to_string());
            modal.report.review_blocks = 4;
        }
        let (screen, _) = render_status(&mut app, 110, 44);
        assert!(
            screen.contains("Revisor del modo auto: sí (d1-2B)"),
            "the model that reviews is named: {screen:?}"
        );
        assert!(
            screen.contains("bloqueos de la sesión: 4"),
            "the session's block count is shown: {screen:?}"
        );

        app.lang = crate::tui::i18n::lang_en();
        let (screen, _) = render_status(&mut app, 110, 44);
        assert!(
            screen.contains("Auto-mode reviewer: yes (d1-2B)"),
            "the same row in English: {screen:?}"
        );
        assert!(screen.contains("session blocks: 4"), "{screen:?}");
    }

    /// §5.6 of lot 104's report, decided 06-12: with no reviewer, `auto` asks
    /// what it would have reviewed, so `/status` says so where the missing
    /// reviewer is named — the person reading it is the one who will be asked.
    #[test]
    fn the_status_row_says_that_auto_without_a_reviewer_asks_you() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.open_status_modal();
        let (screen, _) = render_status(&mut app, 120, 44);
        assert!(
            screen.contains("las acciones de riesgo alto te preguntan a ti, como en edit"),
            "{screen:?}"
        );

        app.lang = crate::tui::i18n::lang_en();
        let (screen, _) = render_status(&mut app, 120, 44);
        assert!(
            screen.contains("high-risk actions ask you, as in edit"),
            "{screen:?}"
        );
    }

    /// The report reads the counters the agent persists, so `/status` and the
    /// escalation cannot disagree about how many blocks the session has.
    #[test]
    fn the_report_reads_the_sessions_recorded_block_count() {
        let sessions = tempfile::tempdir().unwrap();
        let mut state = crate::tui::session_state::TuiSessionState::new("panel-key".to_string());
        state.session = Some(blazer_core::SessionIndexEntry {
            id: "abcdef12-3456-7890".to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-11-11T00:00:00Z".into(),
            last_updated: "2026-11-11T00:00:00Z".into(),
        });
        let mut reviewer = blazer_core::reviewer::ReviewerState::default();
        reviewer.session_blocks = 7;
        blazer_core::reviewer::ReviewerStore::in_state_dir(&blazer_core::session_state_dir(
            sessions.path(),
            "abcdef12-3456-7890",
        ))
        .save(&reviewer);

        let mut app = App::default();
        app.sessions.insert("panel-key".to_string(), state);
        app.active_session_id = Some("panel-key".to_string());
        let report = app.build_status_report_in(&sessions.path().to_path_buf());
        assert_eq!(report.review_blocks, 7);
    }

    #[test]
    fn the_report_tells_the_real_story_when_the_api_reported_one() {
        let mut app = App::default();
        app.connection_snapshot.model = Some("mimo-v2.6-pro".into());
        app.last_input_tokens = 100_000;
        app.last_output_tokens = 2_000;
        app.compaction_trigger_tokens = Some(184_000);

        let r = app.build_status_report();

        assert!(r.real, "a nonzero input count is a real API figure");
        assert_eq!(r.used, 100_000);
        assert_eq!(r.in_tokens, 100_000);
        assert_eq!(r.out_tokens, 2_000);
        assert_eq!(r.max, app.resolved_max_context_tokens() as u64);
        assert_eq!(r.trigger_tokens, Some(184_000));
        assert_eq!(r.model, "mimo-v2.6-pro");
        assert_eq!(r.free_tokens, r.max.saturating_sub(r.used));
        assert!(!r.workspace.is_empty());
        assert!(!r.mode.is_empty());
    }

    #[test]
    fn the_report_estimates_before_the_first_response() {
        let app = App::default();

        let r = app.build_status_report();

        assert!(!r.real, "no API figure yet — the number is an estimate");
        assert_eq!(
            r.used,
            r.system_tokens + r.tool_tokens + r.conversation_tokens,
            "the estimate must be the sum of its own parts"
        );
        assert!(r.conversation_tokens <= r.used);
        assert!(
            r.trigger_tokens.is_none(),
            "nothing reported, nothing promised"
        );
        assert_eq!(r.free_tokens, r.max.saturating_sub(r.used));
    }

    #[test]
    fn opening_the_modal_snapshots_the_report() {
        let mut app = App::default();
        app.last_input_tokens = 50_000;
        app.open_status_modal();
        match &app.modal {
            Some(AppModal::Status(m)) => {
                assert_eq!(m.report.used, 50_000);
                assert!(m.report.real);
            }
            _ => panic!("expected the status modal"),
        }
    }

    /// The provider's own `usage` is the context figure. A session whose
    /// estimate says one thing and whose provider counted another publishes the
    /// provider's (P8, lote 115).
    #[test]
    fn the_providers_own_count_rules_the_context_row() {
        let mut app = App::default();
        // What the estimate would publish with no `usage` in hand.
        let estimated = app.build_status_report().used;

        app.last_input_tokens = estimated + 10_000;
        app.last_output_tokens = 12;
        let report = app.build_status_report();

        assert!(report.real, "the provider answered with its own usage");
        assert_eq!(
            report.used,
            estimated + 10_000,
            "when the provider reports `usage`, that is the context figure — \
             not the estimate, however far apart they are"
        );
        assert_eq!(
            report.system_tokens + report.tool_tokens + report.conversation_tokens,
            report.used,
            "and the parts still add up to the total they are printed next to"
        );
    }

    /// 2026-11-30: in server mode `herramientas (est.)` read 0 in every
    /// session with tool work behind it. The fallback that rebuilds the
    /// entries from the transcript carried the user and assistant text and
    /// dropped the tool rows, which live in `ChatMessage::tools` and not in
    /// `content`, so there was nothing to count.
    #[test]
    fn server_mode_counts_the_tool_rows_of_the_transcript() {
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".to_string());
        if let Some(session) = app.active_session_mut() {
            // No local transcript file: this is the server-mode path, where
            // the messages on screen are all this side has.
            session.session = None;
            session.messages.push(blazer_common::protocol::ChatMessage {
                id: "m1".to_string(),
                role: blazer_common::protocol::MessageRole::Assistant,
                content: "voy a leerlo".to_string(),
                thinking: None,
                tools: vec![blazer_common::protocol::ToolExecution {
                    id: "t1".to_string(),
                    tool_name: "read_file".to_string(),
                    args: serde_json::json!({ "path": "crates/blazer-core/src/todo.rs" }),
                    status: blazer_common::protocol::ToolStatus::Success { duration_ms: 4 },
                    result: Some(blazer_common::protocol::ToolExecutionResult {
                        success: true,
                        output: "fn main() {}".to_string(),
                        error: None,
                        metadata: blazer_common::protocol::ToolMetadata::default(),
                    }),
                }],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Local::now().into(),
            });
        }

        let report = app.build_status_report();
        assert!(
            report.tool_tokens > 0,
            "the tool row is counted, not left at 0"
        );
    }

    #[test]
    fn the_stacked_bar_cells_add_up_to_the_width() {
        // Floor-then-distribute: the bar may never grow a cell past the
        // frame nor leave one blank, whatever the proportions — and every
        // segment stays within one cell of its exact share (the leftover
        // can hand each segment at most one extra cell).
        for values in [
            [1_000u64, 2_000, 3_000, 94_000],
            [0, 0, 0, 100],
            [100, 0, 0, 0],
            [100, 0, 0, 99_900],
            [50_000, 50_000, 0, 0],
        ] {
            let width = 40usize;
            let cells = bar_cells(&values, width);
            assert_eq!(cells.iter().sum::<usize>(), width, "values: {values:?}");
            let total: u128 = values.iter().map(|v| *v as u128).sum::<u128>().max(1);
            for (v, cells) in values.iter().zip(&cells) {
                let exact = *v as u128 * width as u128;
                let floor = (exact / total) as usize;
                assert!(
                    *cells == floor || *cells == floor + 1,
                    "{v} of {values:?} got {cells}, exact share is {floor} (+1 max)"
                );
            }
        }
    }

    #[test]
    fn the_modal_tells_the_whole_story_on_screen() {
        let mut app = App::default();
        app.connection_snapshot.model = Some("mimo-v2.6-pro".into());
        app.last_input_tokens = 100_000;
        app.last_output_tokens = 2_000;
        app.compaction_trigger_tokens = Some(184_000);
        app.open_status_modal();

        let (screen, _area) = render_status(&mut app, 120, 40);

        assert!(screen.contains("mimo-v2.6-pro"), "model: {screen:?}");
        assert!(screen.contains("Contexto"), "context row: {screen:?}");
        assert!(screen.contains("sistema"), "breakdown row: {screen:?}");
        assert!(screen.contains("herramientas"), "breakdown row: {screen:?}");
        assert!(screen.contains("conversación"), "breakdown row: {screen:?}");
        assert!(screen.contains("libre"), "breakdown row: {screen:?}");
        assert!(
            screen.contains("compacta a 184.0k") || screen.contains("compacta a 184k"),
            "the core's trigger figure verbatim: {screen:?}"
        );
        assert!(
            screen.contains("hasta la compactación"),
            "distance line: {screen:?}"
        );
        assert!(
            screen.contains("· del proveedor"),
            "a real API figure must say so: {screen:?}"
        );
        assert!(screen.contains("Esc"), "legend: {screen:?}");
    }

    /// Lote 116: the four words reach the screen, not only the report. A
    /// corrected figure must be readable as corrected while the person looks
    /// at it, in the language they are reading.
    #[test]
    fn the_screen_names_a_corrected_figure_as_corrected() {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("token_factors.json");
        let mut app = App::default();
        app.connection_snapshot.model = Some("qwen4-35b".into());
        app.token_factor_book = Some(book.clone());
        token_factor::record(&book, "qwen4-35b", 10_000, 17_000);

        app.open_status_modal();
        let (screen, _area) = render_status(&mut app, 120, 40);

        assert!(screen.contains("· corregido"), "the total's provenance: {screen:?}");
        assert!(
            screen.contains("sistema (corregido)"),
            "the row's provenance: {screen:?}"
        );
    }

    #[test]
    fn an_unmeasured_session_says_estimado_not_zero() {
        let mut app = App::default();
        app.open_status_modal();

        let (screen, _area) = render_status(&mut app, 120, 40);

        assert!(
            screen.contains("· estimado"),
            "the row says the figure is a guess, in the one word the lot fixes: {screen:?}"
        );
        assert!(
            !screen.contains("compacta a"),
            "no trigger figure before the core reports one: {screen:?}"
        );
    }

    #[test]
    fn the_report_carries_the_windows_and_the_cache_state() {
        let mut app = App::default();
        app.usage_windows.push(UsageWindow {
            label: "5 h".into(),
            used_percent: 40.0,
            window_minutes: 300,
            resets_at_unix: None,
        });
        app.spent_tokens.cached_input = Some(12_345);
        app.spent_tokens.cache_write_input = None;
        app.spent_cache_read_complete = true;
        app.spent_cache_write_complete = false;

        let r = app.build_status_report();

        assert_eq!(r.windows.len(), 1);
        assert!(
            r.windows[0].contains("queda") && r.windows[0].contains("5 h"),
            "window line: {:?}",
            r.windows[0]
        );
        assert_eq!(r.cache_read, Some(12_345));
        assert_eq!(r.cache_write, None);
        assert!(r.cache_read_complete);
        assert!(!r.cache_write_complete);
    }

    #[test]
    fn the_cache_words_distinguish_yet_unsaid_from_lost_along_the_way() {
        let es = crate::tui::i18n::lang_es();
        assert_eq!(cache_word(Some(88_000), true, &es), "88.0k tok");
        // Nobody has reported a split yet (the fresh-session state).
        assert!(
            cache_word(None, true, &es).contains("nadie la ha reportado"),
            "{}",
            cache_word(None, true, &es)
        );
        // One turn stayed silent, poisoning the total: say so.
        assert!(
            cache_word(None, false, &es).contains("algún turno no la reportó"),
            "{}",
            cache_word(None, false, &es)
        );
    }

    #[test]
    fn the_modal_shows_windows_and_cache_on_screen() {
        let mut app = App::default();
        app.usage_windows.push(UsageWindow {
            label: "5 h".into(),
            used_percent: 40.0,
            window_minutes: 300,
            resets_at_unix: None,
        });
        app.spent_tokens.cached_input = Some(50_000);
        app.spent_cache_read_complete = true;
        app.open_status_modal();

        let (screen, _area) = render_status(&mut app, 120, 40);

        assert!(screen.contains("Ventanas"), "windows section: {screen:?}");
        assert!(screen.contains("queda"), "window line: {screen:?}");
        assert!(screen.contains("Caché"), "cache section: {screen:?}");
        assert!(screen.contains("lectura"), "cache read row: {screen:?}");
    }

    // The box used to be sized by logical lines while the paragraph wraps, so a
    // path too long for one row pushed the last rows out of the frame.
    #[test]
    fn a_folder_that_wraps_does_not_push_the_cache_out_of_the_modal() {
        let mut app = App::default();
        app.open_status_modal();
        let Some(AppModal::Status(modal)) = app.modal.as_mut() else {
            panic!("the status modal is open");
        };
        modal.report.workspace = format!("/{}", "carpeta-larga/".repeat(30));

        let (screen, _area) = render_status(&mut app, 120, 40);

        assert!(screen.contains("Caché"), "cache section: {screen:?}");
        assert!(screen.contains("escritura"), "last row: {screen:?}");
    }

    #[test]
    fn a_provider_that_says_nothing_gets_no_empty_section() {
        let mut app = App::default();
        app.usage_windows.clear();
        app.open_status_modal();

        let (screen, _area) = render_status(&mut app, 120, 40);

        assert!(
            screen.contains("no publica consumo"),
            "no windows must say why, not show a blank: {screen:?}"
        );
    }

    /// Lote 163: a session whose provider somebody switched off has to read it
    /// in the portrait, naming the provider that is off — the turn that fails
    /// is a surprise otherwise, and `/status` is where a person looks.
    #[test]
    fn the_portrait_names_the_provider_that_is_switched_off() {
        let mut app = App::default();
        app.sessions.clear();
        let mut state = crate::tui::session_state::TuiSessionState::new("k".into());
        state.provider_id = Some("lapsed".into());
        state.model = Some("m1".into());
        app.sessions.insert("k".into(), state);
        app.active_session_id = Some("k".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "live",
                "activeProviderLabel": "Live",
                "activeModel": "m1",
                "providers": [
                    {"id": "live", "label": "Live", "provider": "openai_compat",
                     "baseUrl": "http://live", "activeModel": "m1", "models": ["m1"]},
                    {"id": "lapsed", "label": "Lapsed", "provider": "openai_compat",
                     "baseUrl": "http://lapsed", "activeModel": "m1", "models": ["m1"],
                     "enabled": false}
                ],
                "disabledRoutes": {"oracle": "lapsed"}
            }))
            .unwrap(),
        );
        app.connection_snapshot.mode = Some("server".into());

        let report = app.build_status_report();
        assert_eq!(report.provider_disabled.as_deref(), Some("lapsed"));
        assert_eq!(
            report.disabled_routes,
            vec![("oracle".to_string(), "lapsed".to_string(), "live".to_string())],
            "the route that fell back says who answers instead"
        );

        let text: String = build_status_lines(&report, 78, &app.lang, &Theme::default())
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("lapsed"), "{text}");
        assert!(
            text.contains("está desactivado") || text.contains("is disabled"),
            "the portrait has to say it out loud: {text}"
        );
        assert!(text.contains("live"), "and who answers instead: {text}");
    }

    /// The row speaks both languages, through the catalogue like every other
    /// sentence of the interface.
    #[test]
    fn the_switched_off_rows_are_in_both_catalogues() {
        for lang in [i18n::lang_es(), i18n::lang_en()] {
            let provider =
                i18n::t(&lang, "status-provider-disabled", &[("provider", &"lapsed")]).to_string();
            assert!(!provider.contains("{missing"), "{lang}: {provider}");
            assert!(provider.contains("lapsed"), "{lang}: {provider}");

            let route = i18n::t(
                &lang,
                "status-route-disabled",
                &[
                    ("route", &"oracle"),
                    ("provider", &"lapsed"),
                    ("instead", &"live"),
                ],
            )
            .to_string();
            assert!(!route.contains("{missing"), "{lang}: {route}");
            assert!(
                route.contains("lapsed") && route.contains("live"),
                "the route row names both providers: {lang}: {route}"
            );
        }
    }

    #[test]
    fn the_report_carries_the_sessions_recent_calls_from_the_ledger() {
        use blazer_common::ledger::{self, CostSource, Ledger, LedgerEntry};
        let _switch = super::super::app_spend::LEDGER_SWITCH
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The host's ledger test takes the shared lock, not this one: hold both.
        let _book = blazer_common::ledger::activation_lock().blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::default();
        let sid = app.active_session_id.clone().unwrap();
        // The fixture's month is the local one, the month the report reads
        // (encargo 277).
        let month = chrono::Local::now().format("%Y-%m").to_string();
        let call = |id: &str, secs: u32| LedgerEntry {
            user: None,
            id: id.into(),
            ts: format!("{month}-03T10:00:{secs:02}Z"),
            surface: "tui".into(),
            session_id: sid.clone(),
            subagent: false,
            parent_session: None,
            provider: "prima".into(),
            model: "mimo".into(),
            modality: blazer_common::ledger::Modality::Llm,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: 1000,
            cached_input_tokens: Some(900),
            cache_write_tokens: None,
            output_tokens: 10,
            latency_ms: Some(1000),
            cost_usd: Some(0.001),
            cost_source: CostSource::Computed,
            cache: None,
            cache_diagnostics: None,
        };
        let ledger_dir = Ledger::new(dir.path());
        ledger_dir.append(&call("a", 1)).unwrap();
        ledger_dir.append(&call("b", 2)).unwrap();
        ledger::activate(dir.path());
        let report = app.build_status_report();
        ledger::deactivate();
        app.modal = None;

        assert_eq!(report.calls.len(), 2, "{:?}", report.calls);
        assert!(
            report.calls[0].contains("mimo") && report.calls[0].contains("90%"),
            "{:?}",
            report.calls
        );
    }
}

/// Lote 116: the correction a model taught about itself, and the rule that it
/// never touches a figure the provider counted.
#[cfg(test)]
mod token_factor_in_status_tests {
    use super::*;

    fn app_named(model: &str, book: Option<std::path::PathBuf>) -> App {
        let mut app = App::default();
        app.connection_snapshot.model = Some(model.to_string());
        app.token_factor_book = book;
        app
    }

    #[test]
    fn a_learned_correction_scales_the_estimate_and_says_which_it_is() {
        // Two reports are compared, and the prompt they weigh reads the home:
        // it must be the same home both times.
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("token_factors.json");
        token_factor::record(&book, "qwen4-35b", 10_000, 17_000);

        let plain = app_named("qwen4-35b", None).build_status_report();
        assert_eq!(plain.context_source, TokenSource::Estimated);
        assert_eq!(plain.system_source, TokenSource::Estimated);
        assert!(plain.system_tokens > 0, "there is a prompt to weigh");

        let corrected = app_named("qwen4-35b", Some(book)).build_status_report();
        assert_eq!(corrected.context_source, TokenSource::Corrected);
        assert_eq!(corrected.system_source, TokenSource::Corrected);
        assert!(
            corrected.used > plain.used,
            "the same context, corrected by what the model taught: {} vs {}",
            corrected.used,
            plain.used
        );
        assert_eq!(
            corrected.system_tokens,
            (plain.system_tokens as f64 * 1.7).round() as u64,
            "each estimated row carries the correction, so the parts still add up"
        );
        assert_eq!(
            corrected.system_tokens + corrected.tool_tokens + corrected.conversation_tokens,
            corrected.used
        );
    }

    #[test]
    fn a_counted_prompt_is_never_corrected() {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("token_factors.json");
        token_factor::record(&book, "qwen4-35b", 10_000, 20_000);

        let mut app = app_named("qwen4-35b", Some(book));
        app.last_input_tokens = 29_412;
        app.last_output_tokens = 120;

        let report = app.build_status_report();
        assert_eq!(report.context_source, TokenSource::Provider);
        assert_eq!(report.used, 29_412, "the provider's count is the count");
        // The provider counted the whole prompt, never the system prompt
        // alone: that row is still a guess and still carries the correction,
        // and it says so without touching the total beside it.
        assert_eq!(report.system_source, TokenSource::Corrected);
        assert_eq!(
            report.system_tokens + report.tool_tokens + report.conversation_tokens,
            report.used,
            "the parts add up to the counted total"
        );
    }

    #[test]
    fn learning_writes_the_book_under_the_model_the_turn_was_sent_with() {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("token_factors.json");
        let app = app_named("qwen4-35b", Some(book.clone()));

        app.learn_token_factor(17_000, 10_000);

        let learned = token_factor::factor(&book, "qwen4-35b").expect("it learned");
        assert!((learned - 1.7).abs() < 1e-9, "{learned}");
    }

    /// A model that taught nothing is a model that counts nothing differently:
    /// the report is byte for byte what it was before this lot.
    #[test]
    fn a_model_with_no_history_keeps_the_plain_estimate() {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("token_factors.json");
        token_factor::record(&book, "some-other-model", 10_000, 20_000);

        let report = app_named("qwen4-35b", Some(book)).build_status_report();
        assert_eq!(report.context_source, TokenSource::Estimated);
        assert_eq!(report.system_source, TokenSource::Estimated);
    }
}
