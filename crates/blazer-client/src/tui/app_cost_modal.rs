//! `/cost` — the spending screen.
//!
//! Everything comes from the spending ledger (one line per language-model call,
//! image or video, written as it happens), so this screen, `/usage`, `/status`
//! and the header can never disagree: they add up the same lines.
//!
//! Period across the top (today · week · month · quarter · year · all), a view
//! under it (per model, per day, per kind, per provider, per surface, this
//! conversation, accounts), scrolling for the long ones. Accounts asks the
//! providers that publish a balance, when that view is opened — never in the
//! background. In server mode the accounts are the server's: its providers, its
//! keys, and `GET /api/accounts` is what this screen reads.
//!
//! Spec: `design-notes/diseno/2026-10-03-libro-de-gastos-v1.md`.

use super::modals::hints;
use super::modals::{centered_rect, AppModal};
use super::text_utils::compact_token_count;
use super::theme::Theme;
use super::*;
use blazer_common::balance::{self, AccountRow, AccountState, ProviderAccount};
use blazer_common::cache_diag::LastCacheLoss;
use blazer_common::ledger::{self, GroupBy, LedgerEntry, Period, Row};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
    Frame,
};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CostView {
    Models,
    Days,
    Kinds,
    Providers,
    /// Which zone spent it: the TUI, the web, and the host agents (`mcp`,
    /// `cli`, `deck`…) that used to be filed as `tui` with the person's own
    /// typing.
    Surfaces,
    Conversation,
    Accounts,
}

impl CostView {
    const ALL: [CostView; 7] = [
        Self::Models,
        Self::Days,
        Self::Kinds,
        Self::Providers,
        Self::Surfaces,
        Self::Conversation,
        Self::Accounts,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::Models => "costm-view-models",
            Self::Days => "costm-view-days",
            Self::Kinds => "costm-view-kinds",
            Self::Providers => "costm-view-providers",
            Self::Surfaces => "costm-view-surfaces",
            Self::Conversation => "costm-view-conversation",
            Self::Accounts => "costm-view-accounts",
        }
    }
}

fn period_key(period: Period) -> &'static str {
    match period {
        Period::Today => "costm-period-today",
        Period::Week => "costm-period-week",
        Period::Month => "costm-period-month",
        Period::Quarter => "costm-period-quarter",
        Period::Year => "costm-period-year",
        Period::All => "costm-period-all",
    }
}

/// What the accounts view knows right now: one row per provider, and why the
/// list itself could not be read.
///
/// In direct mode the rows arrive one by one, as each provider answers. In
/// server mode the list arrives whole or not at all, so its failure has a place
/// of its own instead of a row that pretends to be a provider.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountsBoard {
    pub rows: Vec<AccountRow>,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct CostModal {
    pub period: Period,
    pub view: CostView,
    pub scroll: usize,
    /// The period's entries, oldest first.
    entries: Vec<LedgerEntry>,
    /// The ledger ids of the conversation that was open.
    conversation_ids: Vec<String>,
    ledger_on: bool,
    /// Month files on disk and their size, for the footer.
    disk: (usize, u64),
    pub accounts: Arc<Mutex<AccountsBoard>>,
    accounts_asked: bool,
    /// What the last export or refresh said.
    pub notice: Option<String>,
    /// Entries read from this computer's ledger.
    local: Vec<LedgerEntry>,
    /// The server's side, when the TUI is talking to one.
    server_url: Option<String>,
    server: Arc<Mutex<ServerLedger>>,
    merged_version: u64,
}

/// Fetch `GET /api/ledger` into a shared `ServerLedger` from places that are
/// not the cost modal — the session header. Same wire and parsing as
/// [`CostModal::fetch_server`], with the period supplied by the caller.
pub fn fetch_server_spend(
    url: String,
    state: std::sync::Arc<std::sync::Mutex<ServerLedger>>,
    since: String,
) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    handle.spawn(async move {
        let base = App::server_http_base_url(&url);
        let answer = async {
            let response = App::server_http_client()
                .get(format!("{base}/api/ledger"))
                .query(&[("since", since.as_str())])
                .send()
                .await
                .map_err(|e| format!("could not reach the server: {e}"))?;
            if !response.status().is_success() {
                return Err(format!("the server answered {}", response.status()));
            }
            let json: serde_json::Value = response
                .json()
                .await
                .map_err(|e| format!("unreadable answer: {e}"))?;
            parse_server_ledger(&json)
        }
        .await;
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        match answer {
            Ok((status, entries)) => {
                guard.status = status;
                guard.entries = entries;
                guard.version += 1;
            }
            Err(error) => {
                guard.status = ServerStatus::Failed(error);
                guard.version += 1;
            }
        }
    });
}

/// What the server answered to `GET /api/ledger`.
#[derive(Default)]
pub struct ServerLedger {
    pub status: ServerStatus,
    pub entries: Vec<LedgerEntry>,
    /// Bumped on every arrival, so the screen knows to merge again.
    pub version: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ServerStatus {
    /// Not talking to a server.
    #[default]
    None,
    Loading,
    Ready {
        calls: usize,
        truncated: bool,
    },
    /// The server has no ledger switched on.
    Off,
    Failed(String),
}

/// Local and server entries as one list: by id, so a call both sides saw
/// counts once. Oldest first.
pub fn merge_entries(local: &[LedgerEntry], server: &[LedgerEntry]) -> Vec<LedgerEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<LedgerEntry> = local
        .iter()
        .chain(server.iter())
        .filter(|e| seen.insert(e.id.clone()))
        .cloned()
        .collect();
    out.sort_by(|a, b| a.ts.cmp(&b.ts));
    out
}

/// Parse the server's answer; the error says what was wrong with it.
pub fn parse_server_ledger(
    json: &serde_json::Value,
) -> Result<(ServerStatus, Vec<LedgerEntry>), String> {
    if json.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
        return Ok((ServerStatus::Off, Vec::new()));
    }
    let entries: Vec<LedgerEntry> = serde_json::from_value(
        json.get("entries")
            .cloned()
            .ok_or("the server answered without «entries»")?,
    )
    .map_err(|e| format!("unreadable entries: {e}"))?;
    let truncated = json
        .get("truncated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Ok((
        ServerStatus::Ready {
            calls: entries.len(),
            truncated,
        },
        entries,
    ))
}

/// One printable table row.
struct TableRow {
    key: String,
    row: Row,
}

/// Parse the server's answer to `GET /api/accounts`: every provider it pays
/// with, in the shared shape, and not one key.
pub fn parse_server_accounts(json: &serde_json::Value) -> Result<Vec<AccountRow>, String> {
    let accounts = json
        .get("accounts")
        .cloned()
        .ok_or("the server answered without «accounts»")?;
    serde_json::from_value(accounts).map_err(|e| format!("unreadable accounts: {e}"))
}

/// Read the server's accounts into `board`. The list arrives whole or not at
/// all: the keys are the server's, so there is nothing to ask from here.
fn ask_server_accounts(url: String, board: Arc<Mutex<AccountsBoard>>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    handle.spawn(async move {
        let base = App::server_http_base_url(&url);
        let answer = async {
            let response = App::server_http_client()
                .get(format!("{base}/api/accounts"))
                .send()
                .await
                .map_err(|e| format!("could not reach the server: {e}"))?;
            if !response.status().is_success() {
                return Err(format!("the server answered {}", response.status()));
            }
            let json: serde_json::Value = response
                .json()
                .await
                .map_err(|e| format!("unreadable answer: {e}"))?;
            parse_server_accounts(&json)
        }
        .await;
        let mut guard = board.lock().unwrap_or_else(|e| e.into_inner());
        match answer {
            Ok(rows) => {
                guard.rows = rows;
                guard.error = None;
            }
            Err(error) => {
                guard.rows.clear();
                guard.error = Some(error);
            }
        }
    });
}

impl CostModal {
    pub fn from_entries(
        entries: Vec<LedgerEntry>,
        conversation_ids: Vec<String>,
        period: Period,
        ledger_on: bool,
    ) -> Self {
        Self {
            period,
            view: CostView::Models,
            scroll: 0,
            local: entries.clone(),
            entries,
            conversation_ids,
            ledger_on,
            disk: (0, 0),
            accounts: Arc::new(Mutex::new(AccountsBoard::default())),
            accounts_asked: false,
            notice: None,
            server_url: None,
            server: Arc::new(Mutex::new(ServerLedger::default())),
            merged_version: 0,
        }
    }

    /// Ask the server for its side of the period. No-op without a server.
    pub fn fetch_server(&mut self) {
        let Some(url) = self.server_url.clone() else {
            return;
        };
        let now = chrono::Local::now();
        let period = self.period;
        let query_since = period.read_start_day(now.date_naive());
        let state = self.server.clone();
        {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.status = ServerStatus::Loading;
            guard.entries.clear();
            guard.version += 1;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        handle.spawn(async move {
            let base = App::server_http_base_url(&url);
            let answer = async {
                let response = App::server_http_client()
                    .get(format!("{base}/api/ledger"))
                    .query(&[("since", query_since.as_str())])
                    .send()
                    .await
                    .map_err(|e| format!("could not reach the server: {e}"))?;
                if !response.status().is_success() {
                    return Err(format!("the server answered {}", response.status()));
                }
                let json: serde_json::Value = response
                    .json()
                    .await
                    .map_err(|e| format!("unreadable answer: {e}"))?;
                parse_server_ledger(&json)
            }
            .await;
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            match answer {
                Ok((status, entries)) => {
                    guard.status = status;
                    guard.entries = ledger::entries_in_local_period(
                        &entries,
                        period,
                        chrono::Local::now(),
                    );
                }
                Err(error) => {
                    guard.status = ServerStatus::Failed(error);
                    guard.entries.clear();
                }
            }
            guard.version += 1;
        });
    }

    /// Fold the server's entries in when new ones have arrived. Both sides
    /// have already been selected for this modal's period by its loader.
    pub fn sync_server(&mut self) {
        let guard = self.server.lock().unwrap_or_else(|e| e.into_inner());
        if guard.version == self.merged_version {
            return;
        }
        let merged = merge_entries(&self.local, &guard.entries);
        self.merged_version = guard.version;
        drop(guard);
        self.entries = merged;
    }

    /// How many of the period's calls this screen shows are still ONLY in this
    /// machine's book — money spent, not yet in the one book.
    ///
    /// Only meaningful when the server answered; with no server every call is
    /// local and the figure means nothing, so it is `None` there.
    pub fn pending_uploads(&self) -> Option<usize> {
        let guard = self.server.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(guard.status, ServerStatus::Ready { .. } | ServerStatus::Off) {
            return None;
        }
        let known: std::collections::HashSet<&str> =
            guard.entries.iter().map(|e| e.id.as_str()).collect();
        Some(
            self.local
                .iter()
                .filter(|entry| !known.contains(entry.id.as_str()))
                .count(),
        )
    }

    /// The cost of just those calls: what the period will grow by once they
    /// reach the server.
    pub fn pending_cost(&self) -> Option<f64> {
        let guard = self.server.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(guard.status, ServerStatus::Ready { .. } | ServerStatus::Off) {
            return None;
        }
        let known: std::collections::HashSet<&str> =
            guard.entries.iter().map(|e| e.id.as_str()).collect();
        Some(
            self.local
                .iter()
                .filter(|entry| !known.contains(entry.id.as_str()))
                .filter_map(|entry| entry.cost_usd)
                .sum(),
        )
    }

    pub fn server_status(&self) -> ServerStatus {
        self.server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
            .clone()
    }

    pub fn total(&self) -> Row {
        ledger::total(&self.entries)
    }

    fn rows(&self, group: GroupBy) -> Vec<TableRow> {
        let mut rows: Vec<TableRow> = ledger::summarize_in_local_zone(&self.entries, group)
            .into_iter()
            .map(|row| TableRow {
                key: row.key.clone(),
                row,
            })
            .collect();
        match group {
            // Newest day first.
            GroupBy::Day => rows.sort_by(|a, b| b.key.cmp(&a.key)),
            _ => rows.sort_by(|a, b| {
                b.row
                    .cost_usd
                    .partial_cmp(&a.row.cost_usd)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(b.row.calls.cmp(&a.row.calls))
            }),
        }
        rows
    }

    fn conversation_calls(&self) -> Vec<&LedgerEntry> {
        self.entries
            .iter()
            .filter(|e| self.conversation_ids.contains(&e.session_id))
            .collect()
    }

    pub fn next_period(&mut self, delta: isize) {
        let all = Period::ALL;
        let at = all.iter().position(|p| *p == self.period).unwrap_or(0) as isize;
        self.period = all[(at + delta).rem_euclid(all.len() as isize) as usize];
        self.scroll = 0;
    }

    pub fn next_view(&mut self, delta: isize) {
        let at = CostView::ALL
            .iter()
            .position(|v| *v == self.view)
            .unwrap_or(0) as isize;
        self.view = CostView::ALL[(at + delta).rem_euclid(CostView::ALL.len() as isize) as usize];
        self.scroll = 0;
    }
}

/// A bar `width` cells wide, `share` of it filled.
fn bar(share: f64, width: usize) -> String {
    let filled = ((share.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

fn dollars(usd: f64) -> String {
    super::app_spend::money(usd)
}

fn pct(rate: Option<f64>) -> String {
    rate.map(|r| format!("{:.0}%", r * 100.0))
        .unwrap_or_else(|| "—".to_string())
}

fn clip(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        format!("{text:<width$}")
    } else {
        let head: String = text.chars().take(width.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn human_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else {
        format!("{:.0} KB", (bytes as f64 / 1000.0).max(1.0))
    }
}

fn localized_integer(value: u64, lang: &unic_langid::LanguageIdentifier) -> String {
    let separator = if i18n::code(lang) == "es" { '.' } else { ',' };
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(separator);
        }
        out.push(ch);
    }
    out
}

fn cache_loss_lines(
    app: &App,
    theme: &Theme,
    loss: &LastCacheLoss,
) -> Vec<Line<'static>> {
    let when = chrono::DateTime::parse_from_rfc3339(&loss.ts)
        .map(|ts| {
            // Ledger timestamps are UTC, as are the times in the call table.
            let utc = ts.with_timezone(&chrono::Utc);
            if i18n::code(&app.lang) == "es" {
                utc.format("%d/%m/%Y %H:%M:%S").to_string()
            } else {
                utc.format("%Y-%m-%d %H:%M:%S").to_string()
            }
        })
        .unwrap_or_else(|_| loss.ts.clone());
    let sections = loss.sections.join(", ");
    let tokens = loss.reread_tokens.map_or_else(
        || "—".to_string(),
        |tokens| {
            let mut text = localized_integer(tokens, &app.lang);
            if loss.reread_tokens_estimated {
                text.push(' ');
                text.push_str(&tr!(app, "costm-cache-estimated"));
            }
            text
        },
    );
    vec![
        Line::from(Span::styled(
            format!(" {}: {when}", tr!(app, "costm-cache-last-loss")),
            Style::default().fg(theme.warning),
        )),
        Line::from(Span::styled(
            format!(
                "   {}: {sections}",
                tr!(app, "costm-cache-section")
            ),
            Style::default().fg(theme.fg),
        )),
        Line::from(Span::styled(
            format!("   {}: {tokens}", tr!(app, "costm-cache-reread")),
            Style::default().fg(theme.fg),
        )),
        Line::default(),
    ]
}

impl App {
    /// `/cost`: open the screen, on `view` and the month.
    pub(super) fn open_cost_modal(&mut self, view: CostView) {
        // Same reason as `/status`: whatever is pending goes up before the
        // screen reads, so what it shows is the one book.
        self.start_ledger_upload();
        let now = chrono::Local::now();
        let today = now.date_naive();
        let period = Period::Month;
        let (entries, on, disk) = match ledger::active() {
            Some(active) => {
                let wide = active.read_since(&period.read_start_day(today));
                (
                    ledger::entries_in_local_period(&wide, period, now),
                    true,
                    active.disk_usage(),
                )
            }
            None => (Vec::new(), false, (0, 0)),
        };
        // The conversation's own calls AND its sub-agents', however deep: the
        // header already counts them and this screen used to leave them out.
        let scope = self.conversation_ledger_scope(&entries);
        let mut modal = CostModal::from_entries(entries, scope, period, on);
        modal.disk = disk;
        modal.view = view;
        if self.resolved_connection_mode_snapshot() == "server" {
            let url = self.resolved_server_url_snapshot();
            if !url.trim().is_empty() {
                modal.server_url = Some(url);
                modal.fetch_server();
            }
        }
        if view == CostView::Accounts {
            self.ask_accounts(&mut modal);
        }
        self.modal = Some(AppModal::Cost(modal));
        self.modal_scroll = 0;
    }

    /// Reload the period's entries from the ledger.
    fn reload_cost_modal(modal: &mut CostModal) {
        let now = chrono::Local::now();
        let today = now.date_naive();
        if let Some(active) = ledger::active() {
            let wide = active.read_since(&modal.period.read_start_day(today));
            modal.local = ledger::entries_in_local_period(&wide, modal.period, now);
            modal.disk = active.disk_usage();
            modal.ledger_on = true;
        } else {
            modal.local.clear();
            modal.ledger_on = false;
        }
        modal.entries = modal.local.clone();
        modal.merged_version = 0;
        modal.fetch_server();
        modal.sync_server();
        modal.scroll = 0;
    }

    /// Reload the period and then the scope: a sub-agent may have appeared in
    /// the new window, and the screen must count it without being reopened.
    fn reload_cost_modal_in_scope(&mut self, modal: &mut CostModal) {
        Self::reload_cost_modal(modal);
        modal.conversation_ids = self.conversation_ledger_scope(&modal.entries);
    }

    /// Ask every provider that publishes a balance, once per opening.
    ///
    /// In server mode the accounts are the server's: its providers, and the
    /// keys this machine does not hold, so the only thing this screen can do is
    /// read what the server published. In direct mode it asks them itself,
    /// through the routine `blazer-common` shares with the server.
    fn ask_accounts(&self, modal: &mut CostModal) {
        if modal.accounts_asked {
            return;
        }
        modal.accounts_asked = true;
        if self.resolved_connection_mode_snapshot() == "server" {
            let url = self.resolved_server_url_snapshot();
            if !url.trim().is_empty() {
                ask_server_accounts(url, modal.accounts.clone());
                return;
            }
        }
        self.ask_accounts_direct(modal);
    }

    /// The direct path: this machine's providers, its own keys, a request each.
    fn ask_accounts_direct(&self, modal: &mut CostModal) {
        let cwd = std::env::current_dir().ok();
        let catalog = blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref());
        let admin_key = fal_admin_key();
        let mut rows: Vec<AccountRow> = Vec::new();
        let mut jobs: Vec<(usize, ProviderAccount)> = Vec::new();
        for entry in catalog.iter() {
            let spent_here = modal.entries.iter().any(|e| e.provider == entry.id);
            let kind = balance::kind_for(&entry.id, &entry.base_url);
            // Only the providers that matter here: one with a balance to ask
            // for, or one this period actually spent money on.
            if kind.is_none() && !spent_here {
                continue;
            }
            // The row starts as an ask on its way. A provider with no key, or
            // one that publishes no balance, resolves inside the routine
            // without a single request, so every row is filled the same way.
            jobs.push((
                rows.len(),
                ProviderAccount {
                    id: entry.id.clone(),
                    base_url: entry.base_url.clone(),
                    key: account_key(entry),
                    admin_key: (kind == Some(balance::BalanceKind::Fal))
                        .then(|| admin_key.clone())
                        .flatten(),
                },
            ));
            rows.push(AccountRow {
                provider: entry.id.clone(),
                state: AccountState::Loading,
            });
        }
        // Providers the ledger knows that the catalog does not (fal, for the
        // generation tools).
        for provider in modal
            .entries
            .iter()
            .map(|e| e.provider.clone())
            .collect::<std::collections::BTreeSet<_>>()
        {
            if rows.iter().any(|r| r.provider == provider) {
                continue;
            }
            // fal's balance needs an ADMIN key, a different one from the key
            // that generates; it is only read, never used to generate.
            jobs.push((
                rows.len(),
                ProviderAccount {
                    id: provider.clone(),
                    base_url: String::new(),
                    key: None,
                    admin_key: (provider == "fal").then(|| admin_key.clone()).flatten(),
                },
            ));
            rows.push(AccountRow {
                provider,
                state: AccountState::Loading,
            });
        }
        {
            let mut board = modal.accounts.lock().unwrap_or_else(|e| e.into_inner());
            board.rows = rows;
            board.error = None;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        for (index, account) in jobs {
            let accounts = modal.accounts.clone();
            handle.spawn(async move {
                let state = balance::for_provider(&account).await;
                let mut board = accounts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(row) = board.rows.get_mut(index) {
                    row.state = state;
                }
            });
        }
    }

    /// Keys while the screen is open. Every key is consumed.
    pub(super) fn handle_cost_modal_key(&mut self, key: KeyEvent) -> bool {
        if !matches!(self.modal, Some(AppModal::Cost(_))) {
            return false;
        }
        // The repaint chord belongs to the screen, and this one owns every key
        // while it is open: declining it here is what lets Ctrl+L through. It
        // used to be read as the plain `l` that steps the period forward.
        if crate::tui::run_loop::is_repaint_shortcut(&key) {
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(AppModal::Cost(mut modal)) = self.modal.take() else {
            return false;
        };
        let mut keep = true;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => keep = false,
            KeyCode::Char('c') if ctrl => keep = false,
            KeyCode::Left | KeyCode::Char('h') => {
                modal.next_period(-1);
                self.reload_cost_modal_in_scope(&mut modal);
            }
            KeyCode::Right | KeyCode::Char('l') => {
                modal.next_period(1);
                self.reload_cost_modal_in_scope(&mut modal);
            }
            KeyCode::Char(c @ '1'..='6') => {
                modal.period = Period::ALL[(c as usize) - ('1' as usize)];
                self.reload_cost_modal_in_scope(&mut modal);
            }
            KeyCode::Tab => {
                modal.next_view(1);
                if modal.view == CostView::Accounts {
                    self.ask_accounts(&mut modal);
                }
            }
            KeyCode::BackTab => {
                modal.next_view(-1);
                if modal.view == CostView::Accounts {
                    self.ask_accounts(&mut modal);
                }
            }
            KeyCode::Up | KeyCode::Char('k') => modal.scroll = modal.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => modal.scroll += 1,
            KeyCode::PageUp => modal.scroll = modal.scroll.saturating_sub(10),
            KeyCode::PageDown => modal.scroll += 10,
            KeyCode::Home => modal.scroll = 0,
            KeyCode::End => modal.scroll = usize::MAX / 2,
            KeyCode::Char('r') => {
                self.reload_cost_modal_in_scope(&mut modal);
                modal.accounts_asked = false;
                if modal.view == CostView::Accounts {
                    self.ask_accounts(&mut modal);
                }
                modal.notice = Some(tr!(self, "costm-reloaded").to_string());
            }
            KeyCode::Char('e') => {
                let dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                modal.notice = Some(self.export_cost_csv(&modal, &dir));
            }
            _ => {}
        }
        if keep {
            self.modal = Some(AppModal::Cost(modal));
        }
        true
    }

    /// Write the period's entries as CSV into `dir`; the message says where.
    pub(super) fn export_cost_csv(&self, modal: &CostModal, dir: &std::path::Path) -> String {
        let name = format!(
            "blazer-cost-{}-{}.csv",
            modal.period_name(),
            // The date in the name is the day the person exports, in their
            // own zone — not the UTC day (encargo 277).
            chrono::Local::now().format("%Y-%m-%d")
        );
        let path = dir.join(name);
        match std::fs::write(&path, ledger::to_csv(&modal.entries)) {
            Ok(()) => i18n::t(
                &self.lang,
                "cost-csv-done",
                &[
                    ("path", &path.display().to_string()),
                    ("rows", &modal.entries.len().to_string()),
                ],
            )
            .to_string(),
            Err(error) => i18n::t(
                &self.lang,
                "cost-csv-failed",
                &[
                    ("path", &path.display().to_string()),
                    ("error", &error.to_string()),
                ],
            )
            .to_string(),
        }
    }
}

impl CostModal {
    fn period_name(&self) -> &'static str {
        match self.period {
            Period::Today => "today",
            Period::Week => "week",
            Period::Month => "month",
            Period::Quarter => "quarter",
            Period::Year => "year",
            Period::All => "all",
        }
    }
}

/// fal's admin key, for reading the balance and usage: `FAL_ADMIN_KEY`, or a
/// «fal-admin» entry saved with `/gen key fal-admin`. Never shown.
fn fal_admin_key() -> Option<String> {
    let namespaces: Vec<String> = ["tui", "server", "shared"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    balance::fal_admin_key(&namespaces)
}

/// The key to ask a provider's balance with. Never shown.
fn account_key(entry: &blazer_common::llm::DirectProviderCatalogEntry) -> Option<String> {
    if let Some(name) = &entry.api_key_env {
        if let Ok(value) = std::env::var(name) {
            if !value.trim().is_empty() {
                return Some(value.trim().to_string());
            }
        }
    }
    let namespaces: Vec<String> = ["tui", "server", "shared"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    blazer_common::auth::resolve_provider_api_key(&namespaces, &entry.id)
        .or_else(|| entry.api_key.clone().filter(|k| !k.trim().is_empty()))
}

// ---- drawing --------------------------------------------------------------

fn tab_line(app: &App, theme: &Theme, labels: Vec<(String, bool)>) -> Line<'static> {
    let _ = app;
    let mut spans = vec![Span::raw(" ")];
    for (label, selected) in labels {
        let style = if selected {
            Style::default()
                .fg(theme.bg)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg_dim)
        };
        spans.push(Span::styled(format!(" {label} "), style));
        spans.push(Span::raw(" "));
    }
    Line::from(spans)
}

/// Lines above the scrolling part: period, total, view.
fn header_lines(app: &App, theme: &Theme, modal: &CostModal) -> Vec<Line<'static>> {
    let dim = Style::default().fg(theme.fg_dim);
    let mut lines = Vec::new();
    lines.push(tab_line(
        app,
        theme,
        Period::ALL
            .iter()
            .map(|p| {
                (
                    i18n::t_simple(&app.lang, period_key(*p)).to_string(),
                    *p == modal.period,
                )
            })
            .collect(),
    ));
    lines.push(Line::default());
    if !modal.ledger_on && modal.server_status() == ServerStatus::None {
        lines.push(Line::from(Span::styled(
            format!(" {}", tr!(app, "cost-off")),
            Style::default().fg(theme.warning),
        )));
        return lines;
    }
    let total = modal.total();
    lines.push(Line::from(vec![
        Span::raw(" "),
        Span::styled(
            dollars(total.cost_usd),
            Style::default()
                .fg(theme.success)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "   {} · in {} (cache {}) · out {}",
                super::app_usage::calls_phrase(&app.lang, total.calls),
                compact_token_count(total.input_tokens),
                pct(total.hit_rate()),
                compact_token_count(total.output_tokens),
            ),
            Style::default().fg(theme.fg),
        ),
    ]));
    let mut notes: Vec<String> = Vec::new();
    if total.unpriced_calls > 0 {
        notes.push(
            i18n::t(
                &app.lang,
                "cost-unpriced",
                &[("n", &total.unpriced_calls.to_string())],
            )
            .to_string(),
        );
        // Encargo 269, point 5: say which calls they are, not just how many.
        if let Some(which) = unpriced_list_text(&app.lang, &modal.entries) {
            notes.push(which);
        }
    }
    if total.subscription_calls > 0 {
        notes.push(
            i18n::t(
                &app.lang,
                "cost-subscription",
                &[("n", &total.subscription_calls.to_string())],
            )
            .to_string(),
        );
    }
    if total.estimated_calls > 0 {
        notes.push(
            i18n::t(
                &app.lang,
                "cost-estimated",
                &[("n", &total.estimated_calls.to_string())],
            )
            .to_string(),
        );
    }
    if total.approximate_calls > 0 {
        notes.push(
            i18n::t(
                &app.lang,
                "cost-approximate",
                &[("n", &total.approximate_calls.to_string())],
            )
            .to_string(),
        );
    }
    let server_note = match modal.server_status() {
        ServerStatus::None => None,
        ServerStatus::Loading => Some((tr!(app, "costm-server-loading").to_string(), theme.fg_dim)),
        ServerStatus::Ready { calls, truncated } => {
            let mut text = i18n::t(
                &app.lang,
                "costm-server-ready",
                &[(
                    "calls",
                    &super::app_usage::calls_phrase(&app.lang, calls as u64),
                )],
            )
            .to_string();
            if truncated {
                text.push(' ');
                text.push_str(&tr!(app, "costm-server-truncated"));
            }
            Some((text, theme.fg_dim))
        }
        ServerStatus::Off => Some((tr!(app, "costm-server-off").to_string(), theme.warning)),
        ServerStatus::Failed(why) => Some((
            i18n::t(&app.lang, "costm-server-failed", &[("why", &why)]).to_string(),
            theme.error,
        )),
    };
    if let Some((text, color)) = server_note {
        lines.push(Line::from(Span::styled(
            format!(" {text}"),
            Style::default().fg(color),
        )));
    }
    // What the total includes that the server's book does not have yet. Saying
    // it is the difference between a figure the person can trust and one that
    // silently depends on which of two books answered faster.
    if let Some(pending) = modal.pending_uploads().filter(|n| *n > 0) {
        lines.push(Line::from(Span::styled(
            format!(
                " {}",
                i18n::t(
                    &app.lang,
                    "costm-pending",
                    &[
                        ("calls", &pending.to_string()),
                        ("amount", &dollars(modal.pending_cost().unwrap_or(0.0))),
                    ],
                )
            ),
            Style::default().fg(theme.fg_dim),
        )));
    }
    for note in notes {
        lines.push(Line::from(Span::styled(
            format!(" {note}"),
            Style::default().fg(theme.warning),
        )));
    }
    if total.unpriced_calls > 0 {
        lines.push(Line::from(Span::styled(
            format!(" {}", tr!(app, "cost-unpriced-help")),
            Style::default().fg(theme.fg_dim),
        )));
    }
    lines.push(Line::default());
    lines.push(tab_line(
        app,
        theme,
        CostView::ALL
            .iter()
            .map(|v| {
                (
                    i18n::t_simple(&app.lang, v.key()).to_string(),
                    *v == modal.view,
                )
            })
            .collect(),
    ));
    lines.push(Line::from(Span::styled(
        " ".to_string() + &"─".repeat(60),
        dim,
    )));
    lines
}

/// The «which ones» line under the total: the distinct `provider/model` pairs
/// whose missing price is a real hole, capped so the notice stays one line
/// (encargo 269, point 5). Known zeros — local, subscription, `:free` — are
/// not holes and are never named. `None` when there is nothing to name.
fn unpriced_list_text(
    lang: &unic_langid::LanguageIdentifier,
    entries: &[LedgerEntry],
) -> Option<String> {
    let pairs = ledger::unpriced_pairs(entries.iter());
    if pairs.is_empty() {
        return None;
    }
    const CAP: usize = 5;
    let mut list = pairs.iter().take(CAP).cloned().collect::<Vec<_>>().join(", ");
    if pairs.len() > CAP {
        let more = (pairs.len() - CAP).to_string();
        list.push(' ');
        list.push_str(&i18n::t(lang, "cost-unpriced-more", &[("n", &more)]).to_string());
    }
    Some(i18n::t(lang, "cost-unpriced-which", &[("list", &list)]).to_string())
}

fn table_header(app: &App, theme: &Theme, key_label: &str, key_width: usize) -> Line<'static> {
    Line::from(Span::styled(
        format!(
            " {} {:>6} {:>7} {:>6} {:>7}  {:>9}  {}",
            clip(key_label, key_width),
            tr!(app, "costm-col-calls"),
            tr!(app, "costm-col-in"),
            tr!(app, "costm-col-cache"),
            tr!(app, "costm-col-out"),
            tr!(app, "costm-col-cost"),
            tr!(app, "costm-col-share"),
        ),
        Style::default()
            .fg(theme.fg_dim)
            .add_modifier(Modifier::BOLD),
    ))
}

fn table_lines(
    app: &App,
    theme: &Theme,
    modal: &CostModal,
    group: GroupBy,
    key_label: &str,
) -> Vec<Line<'static>> {
    let rows = modal.rows(group);
    let total = modal.total().cost_usd;
    let key_width = 34;
    let mut lines = vec![table_header(app, theme, key_label, key_width)];
    if rows.is_empty() {
        lines.push(Line::from(Span::styled(
            format!(" {}", tr!(app, "costm-empty")),
            Style::default().fg(theme.fg_dim),
        )));
        return lines;
    }
    for TableRow { key, row } in rows {
        let share = if total > 0.0 {
            row.cost_usd / total
        } else {
            0.0
        };
        let floor = if row.unpriced_calls > 0 { "+?" } else { "" };
        // Encargo 269, point 4: a row whose every call is plan-covered says so
        // in words; a `$0.00` there would read like a mistake, and a `+?` like
        // a hole the plan did not leave.
        let cell = if row.calls > 0 && row.subscription_calls == row.calls {
            tr!(app, "cost-subscription-word").to_string()
        } else {
            format!("{}{floor}", dollars(row.cost_usd))
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} ", clip(&key, key_width)),
                Style::default().fg(theme.fg),
            ),
            Span::styled(
                format!(
                    "{:>6} {:>7} {:>6} {:>7}  ",
                    row.calls,
                    compact_token_count(row.input_tokens),
                    pct(row.hit_rate()),
                    compact_token_count(row.output_tokens),
                ),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(
                format!("{:>9}", cell),
                Style::default().fg(theme.success),
            ),
            Span::styled(
                format!("  {}", bar(share, 12)),
                Style::default().fg(theme.accent),
            ),
        ]));
    }
    lines
}

fn conversation_cache_loss_lines(
    app: &App,
    theme: &Theme,
    modal: &CostModal,
) -> Vec<Line<'static>> {
    let entries: Vec<LedgerEntry> = modal
        .conversation_calls()
        .into_iter()
        .cloned()
        .collect();
    blazer_common::cache_diag::last_cache_loss(&entries).map_or_else(Vec::new, |loss| {
        cache_loss_lines(app, theme, &loss)
    })
}

fn conversation_lines(app: &App, theme: &Theme, modal: &CostModal) -> Vec<Line<'static>> {
    let calls = modal.conversation_calls();
    if calls.is_empty() {
        return vec![Line::from(Span::styled(
            format!(" {}", tr!(app, "cost-session-empty")),
            Style::default().fg(theme.fg_dim),
        ))];
    }
    app.call_lines(&calls)
        .into_iter()
        .map(|text| {
            Line::from(Span::styled(
                format!(" {text}"),
                Style::default().fg(theme.fg),
            ))
        })
        .collect()
}

fn accounts_lines(app: &App, theme: &Theme, modal: &CostModal) -> Vec<Line<'static>> {
    let board = modal
        .accounts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(error) = &board.error {
        return vec![Line::from(Span::styled(
            format!(
                " {}",
                i18n::t(&app.lang, "costm-accounts-server-failed", &[("why", error)]).to_string()
            ),
            Style::default().fg(theme.error),
        ))];
    }
    let rows = board.rows;
    if rows.is_empty() {
        return vec![Line::from(Span::styled(
            format!(" {}", tr!(app, "costm-accounts-none")),
            Style::default().fg(theme.fg_dim),
        ))];
    }
    let mut lines = vec![Line::from(Span::styled(
        format!(" {}", tr!(app, "costm-accounts-intro")),
        Style::default().fg(theme.fg_dim),
    ))];
    lines.push(Line::default());
    for row in rows {
        let spent: f64 = modal
            .entries
            .iter()
            .filter(|e| e.provider == row.provider)
            .filter_map(|e| e.cost_usd)
            .sum();
        let (text, style) = match &row.state {
            AccountState::NotPublished => (
                tr!(app, "costm-account-not-published").to_string(),
                Style::default().fg(theme.fg_dim),
            ),
            AccountState::NoKey => (
                tr!(app, "costm-account-no-key").to_string(),
                Style::default().fg(theme.fg_dim),
            ),
            AccountState::NeedsAdminKey => (
                tr!(app, "costm-fal-needs-admin").to_string(),
                Style::default().fg(theme.warning),
            ),
            AccountState::Loading => (
                tr!(app, "costm-account-loading").to_string(),
                Style::default().fg(theme.warning),
            ),
            AccountState::Failed { why } => (
                i18n::t(&app.lang, "costm-account-failed", &[("why", why)]).to_string(),
                Style::default().fg(theme.error),
            ),
            AccountState::Left { balance } => {
                let mut parts = Vec::new();
                if let Some(left) = balance.remaining_usd {
                    parts.push(
                        i18n::t(
                            &app.lang,
                            "costm-account-left",
                            &[("amount", &dollars(left))],
                        )
                        .to_string(),
                    );
                }
                if !balance.note.is_empty() {
                    parts.push(balance.note.clone());
                }
                (parts.join(" · "), Style::default().fg(theme.success))
            }
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} ", clip(&row.provider, 22)),
                Style::default().fg(theme.fg),
            ),
            Span::styled(
                format!("{:>10}  ", dollars(spent)),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(text, style),
        ]));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        format!(" {}", tr!(app, "costm-accounts-spent-note")),
        Style::default().fg(theme.fg_dim),
    )));
    lines
}

fn body_lines(app: &App, theme: &Theme, modal: &CostModal) -> Vec<Line<'static>> {
    if !modal.ledger_on && modal.server_status() == ServerStatus::None {
        return Vec::new();
    }
    let mut lines = conversation_cache_loss_lines(app, theme, modal);
    lines.extend(match modal.view {
        CostView::Models => table_lines(
            app,
            theme,
            modal,
            GroupBy::Model,
            &tr!(app, "costm-key-model"),
        ),
        CostView::Days => table_lines(app, theme, modal, GroupBy::Day, &tr!(app, "costm-key-day")),
        CostView::Kinds => table_lines(
            app,
            theme,
            modal,
            GroupBy::Modality,
            &tr!(app, "costm-key-kind"),
        ),
        CostView::Providers => table_lines(
            app,
            theme,
            modal,
            GroupBy::Provider,
            &tr!(app, "costm-key-provider"),
        ),
        CostView::Surfaces => table_lines(
            app,
            theme,
            modal,
            GroupBy::Surface,
            &tr!(app, "costm-key-surface"),
        ),
        CostView::Conversation => conversation_lines(app, theme, modal),
        CostView::Accounts => accounts_lines(app, theme, modal),
    });
    lines
}

pub fn render_cost_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    if let Some(AppModal::Cost(m)) = app.modal.as_mut() {
        m.sync_server();
    }
    let mut modal = match app.modal.as_ref() {
        Some(AppModal::Cost(m)) => m.clone(),
        _ => return,
    };
    let area = centered_rect(92, 90, f.area());
    app.modal_rendered_area = Some(area);
    f.render_widget(Clear, area);

    let mut lines = header_lines(app, theme, &modal);
    let body = body_lines(app, theme, &modal);
    let room = (area.height as usize)
        .saturating_sub(2 + lines.len() + 2)
        .max(1);
    let max_scroll = body.len().saturating_sub(room);
    modal.scroll = modal.scroll.min(max_scroll);
    // Keep the clamped position, so End and then Up move from where the eye is.
    if let Some(AppModal::Cost(stored)) = app.modal.as_mut() {
        stored.scroll = modal.scroll;
    }
    let shown = body.len().min(room);
    let more_below = modal.scroll + shown < body.len();
    lines.extend(body.into_iter().skip(modal.scroll).take(room));
    lines.push(Line::default());
    let mut footer = String::new();
    if let Some(notice) = &modal.notice {
        footer.push_str(notice);
    } else if modal.ledger_on {
        footer.push_str(&i18n::t(
            &app.lang,
            "costm-disk",
            &[
                ("files", &modal.disk.0.to_string()),
                ("size", &human_bytes(modal.disk.1)),
            ],
        ));
    }
    if more_below {
        footer.push_str("   ▼");
    }
    lines.push(Line::from(Span::styled(
        format!(" {footer}"),
        Style::default().fg(theme.fg_dim),
    )));

    let title = i18n::t(
        &app.lang,
        "costm-title",
        &[(
            "period",
            &i18n::t_simple(&app.lang, period_key(modal.period)).to_string(),
        )],
    )
    .to_string();
    let hint_period = tr!(app, "costm-key-period").to_string();
    let hint_view = tr!(app, "costm-key-view").to_string();
    let hint_scroll = tr!(app, "costm-key-scroll").to_string();
    let hint_reload = tr!(app, "costm-key-reload").to_string();
    let hint_export = tr!(app, "costm-key-export").to_string();
    let hint_close = tr!(app, "costm-key-close").to_string();
    let block = hints::picker_block(
        title,
        &[
            // The keys are grouped the way the handler reads them: both
            // arrows and 1-6 move the period, and Tab and Shift+Tab move the
            // view in opposite directions. Naming them separately did not fit
            // an 80-column terminal (2026-12-03).
            ("←→/1-6", hint_period.as_str()),
            ("Tab/Shift+Tab", hint_view.as_str()),
            ("↑↓", hint_scroll.as_str()),
            ("r", hint_reload.as_str()),
            ("e", hint_export.as_str()),
            ("Esc", hint_close.as_str()),
        ],
        area.width,
        theme,
    );
    f.render_widget(Paragraph::new(lines).block(block), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::balance::Balance;
    use blazer_common::ledger::CostSource;
    use ratatui::{backend::TestBackend, Terminal};

    #[allow(clippy::too_many_arguments)]
    fn entry(
        id: &str,
        day: &str,
        provider: &str,
        model: &str,
        modality: ledger::Modality,
        cost: Option<f64>,
    ) -> LedgerEntry {
        LedgerEntry {
            user: None,
            id: id.into(),
            ts: format!("{day}T10:00:00Z"),
            surface: "tui".into(),
            session_id: "mine".into(),
            subagent: false,
            parent_session: None,
            provider: provider.into(),
            model: model.into(),
            modality,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: 1000,
            cached_input_tokens: Some(900),
            cache_write_tokens: None,
            output_tokens: 100,
            latency_ms: Some(900),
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

    fn sample() -> CostModal {
        use ledger::Modality::*;
        CostModal::from_entries(
            vec![
                entry(
                    "1",
                    "2026-10-02",
                    "primalabs",
                    "mimo-v2.6-pro",
                    Llm,
                    Some(0.40),
                ),
                entry(
                    "2",
                    "2026-10-03",
                    "primalabs",
                    "mimo-v2.6-pro",
                    Llm,
                    Some(0.10),
                ),
                entry("3", "2026-10-03", "fal", "muse", Image, Some(0.04)),
                // A known zero since encargo 269: local is not a hole.
                entry("4", "2026-10-03", "local", "qwen", Llm, None),
                // The real hole: no price and no classification that excuses it.
                entry("5", "2026-10-03", "mistral-1", "mistral-5-flash", Llm, None),
            ],
            vec!["mine".into()],
            Period::Month,
            true,
        )
    }

    fn app_with(modal: CostModal) -> App {
        let mut app = App::default();
        app.modal = Some(AppModal::Cost(modal));
        app
    }

    fn open(app: &App) -> &CostModal {
        match app.modal.as_ref() {
            Some(AppModal::Cost(m)) => m,
            _ => panic!("the cost screen is not open"),
        }
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle_cost_modal_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[test]
    fn the_cost_screen_shows_the_last_cache_loss_in_both_languages() {
        use blazer_common::cache_diag::{CacheNote, Divergence, ProviderCacheDiagnostics};

        // The panel and the call table both use the ledger's UTC timestamps.
        let expected_utc = chrono::DateTime::parse_from_rfc3339("2026-12-20T16:35:42+02:00")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(expected_utc.format("%H:%M:%S").to_string(), "14:35:42");
        let mut modal = sample();
        modal.view = CostView::Models;
        modal.entries.truncate(2);
        let mut older = modal.entries[0].clone();
        older.ts = "2026-12-20T14:00:00Z".into();
        older.input_tokens = 10_000;
        older.cached_input_tokens = Some(9_900);
        let mut latest = modal.entries[1].clone();
        latest.ts = "2026-12-20T16:35:42+02:00".into();
        latest.input_tokens = 12_000;
        latest.cached_input_tokens = Some(600);
        latest.cache = Some(CacheNote {
            shared_messages: 0,
            total_messages: 8,
            divergence: Some(Divergence::System {
                sections: vec!["memory: project".into(), "runtime: date".into()],
            }),
            gap_ms: Some(60_000),
        });
        latest.cache_diagnostics = Some(ProviderCacheDiagnostics {
            kind: "cache_miss".into(),
            reason: Some("input_changed".into()),
            cache_missed_tokens: Some(11_400),
            comparison_reusable_tokens: Some(600),
            cache_write_tokens: None,
        });
        modal.entries = vec![older.clone(), latest.clone()];
        let mut other_before = older.clone();
        other_before.id = "other-before".into();
        other_before.session_id = "someone-else".into();
        other_before.ts = "2026-12-20T14:30:00Z".into();
        other_before.cache = None;
        other_before.cache_diagnostics = None;
        modal.entries.push(other_before);
        let mut unrelated = latest.clone();
        unrelated.id = "unrelated".into();
        unrelated.session_id = "someone-else".into();
        unrelated.ts = "2026-12-20T14:40:00Z".into();
        unrelated.cache = Some(CacheNote {
            shared_messages: 0,
            total_messages: 8,
            divergence: Some(Divergence::System {
                sections: vec!["other conversation section".into()],
            }),
            gap_ms: Some(60_000),
        });
        modal.entries.push(unrelated);

        for (lang, heading, section, tokens) in [
            (
                crate::tui::i18n::lang_es(),
                "Última pérdida de caché",
                "memory: project, runtime: date",
                "11.400",
            ),
            (
                crate::tui::i18n::lang_en(),
                "Last cache loss",
                "memory: project, runtime: date",
                "11,400",
            ),
        ] {
            let when = if i18n::code(&lang) == "es" {
                expected_utc.format("%d/%m/%Y %H:%M:%S").to_string()
            } else {
                expected_utc.format("%Y-%m-%d %H:%M:%S").to_string()
            };
            let mut app = app_with(modal.clone());
            app.lang = lang;
            let screen = draw(&mut app, 120, 45);
            assert!(screen.contains(heading), "{screen}");
            assert!(screen.contains(when.as_str()), "{screen}");
            assert!(screen.contains(section), "{screen}");
            assert!(screen.contains(tokens), "{screen}");
            assert!(
                !screen.contains("other conversation section"),
                "another conversation's loss must not appear: {screen}"
            );
        }
    }

    fn draw(app: &mut App, w: u16, h: u16) -> String {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal
            .draw(|f| render_cost_modal(f, app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn models_sort_by_what_they_cost() {
        let rows = sample().rows(GroupBy::Model);
        assert_eq!(rows[0].key, "primalabs/mimo-v2.6-pro");
        assert!((rows[0].row.cost_usd - 0.50).abs() < 1e-9);
        let local = rows.iter().find(|r| r.key == "local/qwen").unwrap();
        assert_eq!(
            local.row.unpriced_calls, 0,
            "a local call is a known zero since encargo 269, not a hole"
        );
        let hole = rows
            .iter()
            .find(|r| r.key == "mistral-1/mistral-5-flash")
            .unwrap();
        assert_eq!(hole.row.unpriced_calls, 1, "the real hole is still counted");
        assert_eq!(
            rows.last().unwrap().key,
            "mistral-1/mistral-5-flash",
            "the hole costs nothing known"
        );
    }

    #[test]
    fn days_come_newest_first() {
        let keys: Vec<String> = sample()
            .rows(GroupBy::Day)
            .into_iter()
            .map(|r| r.key)
            .collect();
        assert_eq!(keys, vec!["2026-10-03", "2026-10-02"]);
    }

    #[test]
    fn kinds_split_language_from_images() {
        let keys: Vec<String> = sample()
            .rows(GroupBy::Modality)
            .into_iter()
            .map(|r| r.key)
            .collect();
        assert!(
            keys.contains(&"llm".to_string()) && keys.contains(&"image".to_string()),
            "{keys:?}"
        );
    }

    #[test]
    fn the_unpriced_notice_explains_how_to_set_a_price_in_both_languages() {
        for lang in [crate::tui::i18n::lang_es(), crate::tui::i18n::lang_en()] {
            let notice = i18n::t_simple(&lang, "cost-unpriced-help");
            assert!(notice.contains("~/.blazer/prices.json"), "{notice}");
            assert!(notice.contains("docs/spending.md"), "{notice}");
        }
    }

    #[test]
    fn the_total_line_flags_the_call_that_could_not_be_priced() {
        let screen = draw(&mut app_with(sample()), 120, 40);
        assert!(
            screen.contains("$0.540"),
            "total of the priced calls: {screen}"
        );
        assert!(
            screen.contains("5 calls") || screen.contains("5 llamadas"),
            "{screen}"
        );
        assert!(
            screen.contains("+?"),
            "a call with no price is flagged, not zeroed: {screen}"
        );
    }

    /// Encargo 269, point 5: the notice names the pairs that are real holes.
    /// In the Days view the pair can only come from the notice, not a row key.
    #[test]
    fn the_unpriced_notice_names_which_calls_lack_a_price() {
        let mut modal = sample();
        modal.view = CostView::Days;
        for (lang, expected) in [
            (crate::tui::i18n::lang_es(), "Sin precio conocido: mistral-1/mistral-5-flash"),
            (crate::tui::i18n::lang_en(), "Without a known price: mistral-1/mistral-5-flash"),
        ] {
            let mut app = app_with(modal.clone());
            app.lang = lang;
            let screen = draw(&mut app, 120, 40);
            assert!(screen.contains(expected), "{screen}");
        }
    }

    /// Encargo 269, point 4: a plan-covered row says so in words, and a local
    /// call is a known zero — neither wears the «+?» of a real hole.
    #[test]
    fn subscription_and_local_calls_are_not_flagged_as_holes() {
        use ledger::Modality::*;
        let modal = CostModal::from_entries(
            vec![
                entry("1", "2026-10-03", "chatgpt", "gpt-5.2-codex", Llm, None),
                entry("2", "2026-10-03", "local", "qwen", Llm, None),
                entry("3", "2026-10-03", "primalabs", "mimo", Llm, Some(0.01)),
            ],
            vec!["mine".into()],
            Period::Month,
            true,
        );
        for (lang, word, notice) in [
            (
                crate::tui::i18n::lang_es(),
                "incluido",
                "1 llamadas incluidas en la suscripción",
            ),
            (
                crate::tui::i18n::lang_en(),
                "included",
                "1 calls included in the subscription",
            ),
        ] {
            let mut app = app_with(modal.clone());
            app.lang = lang;
            let screen = draw(&mut app, 120, 40);
            assert!(screen.contains(word), "the plan row says it in words: {screen}");
            assert!(screen.contains(notice), "{screen}");
            assert!(
                !screen.contains("+?"),
                "no hole here: {screen}"
            );
            assert!(
                screen.contains("chatgpt/gpt-5.2-codex") && screen.contains("local/qwen"),
                "{screen}"
            );
        }
    }

    /// The «which» line caps its list and says how many more there are.
    #[test]
    fn the_unpriced_list_is_capped_and_counts_the_rest() {
        let entries: Vec<LedgerEntry> = (1..=7)
            .map(|i| {
                entry(
                    &format!("h{i}"),
                    "2026-10-03",
                    &format!("prov{i}"),
                    "m",
                    ledger::Modality::Llm,
                    None,
                )
            })
            .collect();
        let es = unpriced_list_text(&crate::tui::i18n::lang_es(), &entries).unwrap();
        assert!(es.contains("prov1/m"), "{es}");
        assert!(es.contains("(y 2 más)"), "{es}");
        assert!(!es.contains("prov6/m"), "capped at five: {es}");
        let en = unpriced_list_text(&crate::tui::i18n::lang_en(), &entries).unwrap();
        assert!(en.contains("(and 2 more)"), "{en}");
        assert!(unpriced_list_text(&crate::tui::i18n::lang_es(), &[]).is_none());
    }

    #[test]
    fn the_model_table_names_each_model_and_its_share() {
        let screen = draw(&mut app_with(sample()), 120, 40);
        assert!(
            screen.contains("primalabs/mimo-v2.6-pro") && screen.contains("fal/muse"),
            "{screen}"
        );
        assert!(screen.contains('█'), "share bar: {screen}");
    }

    #[test]
    fn left_and_right_walk_the_periods_and_wrap() {
        let mut app = app_with(sample());
        press(&mut app, KeyCode::Right);
        assert_eq!(open(&app).period, Period::Quarter);
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Left);
        assert_eq!(open(&app).period, Period::Week);
        for _ in 0..6 {
            press(&mut app, KeyCode::Left);
        }
        assert_eq!(open(&app).period, Period::Week, "a full lap comes back");
    }

    #[test]
    fn number_keys_jump_to_a_period() {
        let mut app = app_with(sample());
        press(&mut app, KeyCode::Char('1'));
        assert_eq!(open(&app).period, Period::Today);
        press(&mut app, KeyCode::Char('6'));
        assert_eq!(open(&app).period, Period::All);
    }

    #[test]
    fn tab_changes_the_view_and_resets_the_scroll() {
        let mut app = app_with(sample());
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Tab);
        let modal = open(&app);
        assert_eq!(modal.view, CostView::Days);
        assert_eq!(modal.scroll, 0);
        let screen = draw(&mut app, 120, 40);
        assert!(screen.contains("2026-10-03"), "{screen}");
    }

    #[test]
    fn scrolling_never_runs_past_the_end() {
        let many: Vec<LedgerEntry> = (1..=28)
            .map(|d| {
                entry(
                    &format!("d{d}"),
                    &format!("2026-10-{d:02}"),
                    "p",
                    "m",
                    ledger::Modality::Llm,
                    Some(0.01),
                )
            })
            .collect();
        let mut modal = CostModal::from_entries(many, vec![], Period::Month, true);
        modal.view = CostView::Days;
        let mut app = app_with(modal);
        press(&mut app, KeyCode::End);
        let screen = draw(&mut app, 120, 24);
        assert!(
            screen.contains("2026-10-01"),
            "the oldest day is reachable: {screen}"
        );
        assert!(
            open(&app).scroll < 1000,
            "clamped to the content, not to usize::MAX"
        );
    }

    /// The book used to have one zone: every agent the MCP launched filed as
    /// `tui`, mixed in with the person's own typing. The Surfaces view shows
    /// them apart, which is what tells «what did my swarm cost» from «what did
    /// I cost».
    #[test]
    fn the_surfaces_view_shows_each_zone_of_the_book_apart() {
        let mut host = entry("h1", "2026-10-03", "p", "m", ledger::Modality::Llm, Some(0.30));
        host.surface = "mcp".into();
        host.session_id = "agente-del-mcp".into();
        let mine = entry("t1", "2026-10-03", "p", "m", ledger::Modality::Llm, Some(0.10));
        let mut cli = entry("c1", "2026-10-03", "p", "m", ledger::Modality::Llm, Some(0.60));
        cli.surface = "cli".into();
        cli.session_id = "agente-del-cli".into();
        let mut modal = CostModal::from_entries(vec![host, mine, cli], vec![], Period::Month, true);
        modal.view = CostView::Surfaces;
        let mut app = app_with(modal);

        let screen = draw(&mut app, 120, 40);
        assert!(screen.contains("mcp"), "the MCP's zone is its own: {screen}");
        assert!(screen.contains("cli"), "and so is the CLI's: {screen}");
        assert!(screen.contains("tui"), "and the person's: {screen}");
        assert!(
            CostView::ALL.contains(&CostView::Surfaces),
            "reachable with Tab"
        );
    }

    #[test]
    fn escape_closes_the_screen() {
        let mut app = app_with(sample());
        press(&mut app, KeyCode::Esc);
        assert!(app.modal.is_none());
    }

    #[test]
    fn an_empty_period_says_so() {
        let modal = CostModal::from_entries(vec![], vec![], Period::Today, true);
        let screen = draw(&mut app_with(modal), 120, 30);
        assert!(
            screen.contains("Nothing recorded") || screen.contains("No hay nada registrado"),
            "{screen}"
        );
        assert!(!screen.contains("█"), "no bars for nothing: {screen}");
    }

    #[test]
    fn without_a_ledger_it_explains_instead_of_showing_an_empty_table() {
        let modal = CostModal::from_entries(vec![], vec![], Period::Month, false);
        let screen = draw(&mut app_with(modal), 120, 30);
        assert!(
            screen.contains("ledger") || screen.contains("libro"),
            "{screen}"
        );
    }

    /// What `/cost` must say while a call has not reached the server yet: the
    /// figure it shows is the book plus what is still only here, and it says
    /// which part is which. Counting only what the server has would show a
    /// total that shrinks every time this machine had just spent something.
    #[test]
    fn calls_still_only_in_this_machines_book_are_named_as_pending() {
        let mut modal = sample();
        // The server knows two of this machine's five calls.
        let known: Vec<LedgerEntry> = modal.local[..2].to_vec();
        {
            let mut guard = modal.server.lock().unwrap();
            guard.status = ServerStatus::Ready {
                calls: known.len(),
                truncated: false,
            };
            guard.entries = known;
        }
        modal.sync_server();

        assert_eq!(modal.pending_uploads(), Some(3), "three calls are still here");
        // Calls 3 to 5: $0.04 and two with no price (which add nothing).
        assert!((modal.pending_cost().unwrap() - 0.04).abs() < 1e-9);
        assert_eq!(
            modal.total().calls,
            5,
            "the total still shows everything: book plus what is pending"
        );
    }

    /// With no server there is no "pending" to speak of: every call is local,
    /// and the screen must not claim two books.
    #[test]
    fn without_a_server_nothing_is_reported_as_pending() {
        let modal = CostModal::from_entries(
            vec![entry(
                "1",
                "2026-10-03",
                "p",
                "m",
                ledger::Modality::Llm,
                Some(0.1),
            )],
            vec![],
            Period::Month,
            true,
        );
        assert_eq!(modal.pending_uploads(), None);
        assert_eq!(modal.pending_cost(), None);
    }

    #[test]
    fn export_writes_the_periods_calls_and_says_where() {
        let dir = tempfile::tempdir().unwrap();
        let app = app_with(sample());
        let message = app.export_cost_csv(open(&app), dir.path());
        assert!(message.contains("blazer-cost-month-"), "{message}");
        let file = std::fs::read_dir(dir.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let csv = std::fs::read_to_string(file).unwrap();
        assert_eq!(csv.lines().count(), 6, "header and five calls");
        assert!(csv.contains("mimo-v2.6-pro") && csv.contains("image"));
    }

    #[test]
    fn the_accounts_view_lists_what_each_provider_says() {
        let mut modal = sample();
        modal.view = CostView::Accounts;
        *modal.accounts.lock().unwrap() = AccountsBoard {
            rows: vec![
                AccountRow {
                    provider: "openrouter".into(),
                    state: AccountState::Left {
                        balance: Balance {
                            remaining_usd: Some(14.75),
                            used_usd: Some(10.25),
                            note: String::new(),
                        },
                    },
                },
                AccountRow {
                    provider: "fal".into(),
                    state: AccountState::NotPublished,
                },
                AccountRow {
                    provider: "deepseek".into(),
                    state: AccountState::Failed {
                        why: "the provider answered 401".into(),
                    },
                },
            ],
            error: None,
        };
        let screen = draw(&mut app_with(modal), 120, 30);
        assert!(screen.contains("$14.75"), "{screen}");
        assert!(
            screen.contains("openrouter") && screen.contains("fal") && screen.contains("401"),
            "{screen}"
        );
        assert!(
            screen.contains("no lo dice") || screen.contains("it does not say"),
            "a provider that publishes nothing says so in the words it was decided: {screen}"
        );
    }

    /// The server's answer is the shared wire shape, one row per provider, and
    /// an answer without the field is a reason to say so rather than an empty
    /// list pretending nobody has an account.
    #[test]
    fn the_servers_accounts_are_read_in_the_shared_shape() {
        let answer = serde_json::json!({
            "accounts": [
                {"provider": "openrouter", "state": "left", "remaining_usd": 14.75, "used_usd": 10.25, "note": "25.00 credited in total"},
                {"provider": "mistral", "state": "not_published"},
                {"provider": "deepseek", "state": "failed", "why": "the provider answered 401"}
            ]
        });
        let rows = parse_server_accounts(&answer).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].provider, "openrouter");
        assert_eq!(
            rows[0].state,
            AccountState::Left {
                balance: Balance {
                    remaining_usd: Some(14.75),
                    used_usd: Some(10.25),
                    note: "25.00 credited in total".into(),
                }
            }
        );
        assert_eq!(rows[1].state, AccountState::NotPublished);
        assert!(matches!(rows[2].state, AccountState::Failed { .. }));
        assert!(parse_server_accounts(&serde_json::json!({"error": "no"})).is_err());
    }

    /// One canned HTTP answer on a local port: what the TUI in server mode
    /// reads instead of asking a provider it holds no key for.
    fn pretend_server(status: &'static str, body: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        url
    }

    fn server_mode_app(url: &str) -> App {
        let mut app = App::default();
        app.connection_snapshot = crate::tui::models::BlazerClientTomlConnection {
            mode: Some("server".into()),
            server_url: Some(url.to_string()),
            ..Default::default()
        };
        app
    }

    fn open_accounts(app: &mut App) -> CostModal {
        let mut modal = match app.modal.take() {
            Some(AppModal::Cost(modal)) => modal,
            _ => panic!("the cost screen is not open"),
        };
        app.ask_accounts(&mut modal);
        modal
    }

    /// In server mode the providers that matter are the server's, and so are
    /// the keys: the screen reads `GET /api/accounts` and never asks a provider
    /// from here, where it has nothing to pay with.
    #[tokio::test(flavor = "multi_thread")]
    async fn in_server_mode_the_accounts_come_from_the_server() {
        let url = pretend_server(
            "200 OK",
            r#"{"accounts":[{"provider":"openrouter","state":"left","remaining_usd":14.75,"used_usd":10.25,"note":""},{"provider":"mistral","state":"not_published"}]}"#,
        );
        let mut app = server_mode_app(&url);
        let mut modal = sample();
        modal.view = CostView::Accounts;
        app.modal = Some(AppModal::Cost(modal));
        let mut modal = open_accounts(&mut app);
        for _ in 0..100 {
            if !modal.accounts.lock().unwrap().rows.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let board = modal.accounts.lock().unwrap().clone();
        assert_eq!(board.rows.len(), 2, "{board:?}");
        assert_eq!(board.rows[1].state, AccountState::NotPublished);
        app.modal = Some(AppModal::Cost(modal));
        let screen = draw(&mut app, 120, 30);
        assert!(screen.contains("$14.75"), "{screen}");
        assert!(
            screen.contains("no lo dice") || screen.contains("it does not say"),
            "{screen}"
        );
    }

    /// A server that cannot answer says why, in the view, instead of showing an
    /// empty list that reads as «nobody has an account».
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_that_cannot_answer_says_so() {
        let url = pretend_server("500 Internal Server Error", r#"{"error":"boom"}"#);
        let mut app = server_mode_app(&url);
        let mut modal = sample();
        modal.view = CostView::Accounts;
        app.modal = Some(AppModal::Cost(modal));
        let mut modal = open_accounts(&mut app);
        for _ in 0..100 {
            if modal.accounts.lock().unwrap().error.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let error = modal.accounts.lock().unwrap().error.clone().unwrap();
        assert!(error.contains("500"), "{error}");
        app.modal = Some(AppModal::Cost(modal));
        let screen = draw(&mut app, 120, 30);
        assert!(
            screen.contains("500")
                && (screen.contains("servidor") || screen.contains("server")),
            "{screen}"
        );
    }

    /// A provider the period spent on that publishes no balance is «no lo
    /// dice», and one with no key to ask with says that instead — both are
    /// facts the screen words itself, with no request to anybody. (The asking
    /// side of the direct path is `balance::for_provider`, tested in
    /// `blazer-common` against a fake provider; a test here would read this
    /// machine's real credentials.)
    #[test]
    fn the_two_facts_that_are_not_a_balance_have_words_of_their_own() {
        let mut modal = sample();
        modal.view = CostView::Accounts;
        *modal.accounts.lock().unwrap() = AccountsBoard {
            rows: vec![
                AccountRow {
                    provider: "local".into(),
                    state: AccountState::NotPublished,
                },
                AccountRow {
                    provider: "someone".into(),
                    state: AccountState::NoKey,
                },
                AccountRow {
                    provider: "fal".into(),
                    state: AccountState::NeedsAdminKey,
                },
            ],
            error: None,
        };
        let screen = draw(&mut app_with(modal), 120, 30);
        assert!(
            screen.contains("no lo dice") || screen.contains("it does not say"),
            "{screen}"
        );
        assert!(
            screen.contains("sin clave") || screen.contains("no key"),
            "{screen}"
        );
        assert!(
            screen.contains("FAL_ADMIN_KEY"),
            "the admin key fal needs is named, once: {screen}"
        );
    }

    #[test]
    fn a_call_both_sides_saw_counts_once() {
        let a = entry(
            "same",
            "2026-10-03",
            "p",
            "m",
            ledger::Modality::Llm,
            Some(0.1),
        );
        let b = entry(
            "only-server",
            "2026-10-02",
            "p",
            "m",
            ledger::Modality::Llm,
            Some(0.2),
        );
        let merged = merge_entries(&[a.clone()], &[a, b]);
        let ids: Vec<&str> = merged.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["only-server", "same"], "once each, oldest first");
    }

    #[test]
    fn the_servers_answer_is_read_and_a_missing_ledger_is_named() {
        let on = serde_json::json!({"enabled": true, "truncated": false, "entries": [
            serde_json::to_value(entry("s1", "2026-10-03", "p", "m", ledger::Modality::Llm, Some(0.3))).unwrap()
        ]});
        let (status, entries) = parse_server_ledger(&on).unwrap();
        assert_eq!(
            status,
            ServerStatus::Ready {
                calls: 1,
                truncated: false
            }
        );
        assert_eq!(entries.len(), 1);
        let off = serde_json::json!({"enabled": false, "entries": []});
        assert_eq!(parse_server_ledger(&off).unwrap().0, ServerStatus::Off);
        assert!(parse_server_ledger(&serde_json::json!({"enabled": true})).is_err());
    }

    #[test]
    fn a_newer_servers_extra_fields_do_not_break_reading_its_answer() {
        // The web reads `subagentParents` from the same response.
        let answer = serde_json::json!({"enabled": true, "truncated": false,
        "subagentParents": {"child": "parent"},
        "entries": [
            serde_json::to_value(entry("s1", "2026-10-03", "p", "m", ledger::Modality::Llm, Some(0.3))).unwrap()
        ]});
        let (status, entries) = parse_server_ledger(&answer).unwrap();
        assert_eq!(
            status,
            ServerStatus::Ready {
                calls: 1,
                truncated: false
            }
        );
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn the_server_entries_join_the_local_ones_when_they_arrive() {
        let mut modal = sample();
        modal.server_url = Some("http://example.invalid".into());
        {
            let mut guard = modal.server.lock().unwrap();
            guard.status = ServerStatus::Ready {
                calls: 1,
                truncated: false,
            };
            guard.entries = vec![entry(
                "srv",
                "2026-10-03",
                "primalabs",
                "mimo-v2.6-pro",
                ledger::Modality::Llm,
                Some(1.0),
            )];
            guard.version = 1;
        }
        modal.sync_server();
        assert!(
            (modal.total().cost_usd - 1.54).abs() < 1e-9,
            "{}",
            modal.total().cost_usd
        );
        let screen = draw(&mut app_with(modal), 120, 40);
        assert!(screen.contains("$1.54"), "{screen}");
        assert!(
            screen.contains("1 call") || screen.contains("1 llamada"),
            "the server line says how many it sent: {screen}"
        );
    }

    #[test]
    fn a_server_that_cannot_be_reached_says_so_on_screen() {
        let modal = sample();
        {
            let mut guard = modal.server.lock().unwrap();
            guard.status = ServerStatus::Failed("could not reach the server: refused".into());
            guard.version = 1;
        }
        let screen = draw(&mut app_with(modal), 130, 40);
        assert!(screen.contains("refused"), "{screen}");
    }

    #[test]
    fn the_bar_fills_in_proportion() {
        assert_eq!(bar(0.5, 10), "█████░░░░░");
        assert_eq!(bar(0.0, 4), "░░░░");
        assert_eq!(bar(2.0, 4), "████", "never past the width");
    }

    /// `1`-`6` pick a period, `Shift+Tab` walks the views backwards and `r`
    /// reloads the ledger — all three worked and none was in the legend.
    #[test]
    fn the_legend_names_every_key_that_works() {
        for (lang, expected) in [
            (
                crate::tui::i18n::lang_es(),
                ["1-6", "periodo", "Shift+Tab", "vista", "recargar"],
            ),
            (
                crate::tui::i18n::lang_en(),
                ["1-6", "period", "Shift+Tab", "view", "reload"],
            ),
        ] {
            let mut app = app_with(sample());
            app.lang = lang.clone();
            let screen = draw(&mut app, 140, 40);
            for needle in expected {
                assert!(
                    screen.contains(needle),
                    "{lang}: the cost legend is missing {needle:?}:\n{screen}"
                );
            }
        }
    }

    /// Ctrl+L is the chord every terminal program answers for "repaint", and
    /// this screen owns every key while it is open. It used to take it as the
    /// plain `l` that steps the period forward: pressing it to fix a garbled
    /// screen changed the figures being read and repainted nothing (03-12).
    #[test]
    fn the_repaint_chord_is_not_this_screens_period_key() {
        for chord in [
            KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
            KeyEvent::new(
                KeyCode::Char('L'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            KeyEvent::new(KeyCode::Char('\u{c}'), KeyModifiers::NONE),
        ] {
            let mut app = app_with(sample());
            let before = open(&app).period;
            let consumed = app.handle_cost_modal_key(chord);
            assert!(
                !consumed,
                "the repaint chord has to reach the run loop, not the period"
            );
            assert_eq!(
                open(&app).period,
                before,
                "the repaint chord stepped the period"
            );
        }
    }

    /// And the plain letter still walks the periods: what the chord must not
    /// take away is this screen's own key.
    #[test]
    fn the_plain_l_still_walks_the_periods() {
        let mut app = app_with(sample());
        press(&mut app, KeyCode::Char('l'));
        assert_eq!(open(&app).period, Period::Quarter);
    }
}
