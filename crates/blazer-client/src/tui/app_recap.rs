//! `/recap`: a one-card summary of "where we left off", from a side call to the
//! cheapest model of the active provider (spec:
//! `design-notes/diseno/2026-10-02-recap-al-volver.md`).
//!
//! The card is a `System` message with `kind = "recap"`. `System` never reaches
//! the model — the JSONL entries do not carry it and the live mapping sends it
//! nowhere — so the card costs the main conversation zero context by
//! construction. The card itself is transient; the text of the last recap is
//! kept beside the session (`<id>.recap`) for the next resume.
//!
//! It only fires on its own when a session is reopened from disk (the TUI had
//! been closed). A TUI that stays open never recaps by itself; `/recap` is
//! always there by hand.

use super::*;
use blazer_common::cost::cost_in_entry;
use blazer_common::llm::DirectProviderCatalogEntry;
use blazer_core::compaction::estimate_tokens;
use blazer_core::session::is_hidden_injected_user_content;
use chrono::{Duration, Utc};

pub(super) const RECAP_KIND: &str = "recap";
/// The "generating…" notice that stands in for the card until it arrives.
pub(super) const RECAP_PENDING_KIND: &str = "recap-pending";
/// Same threshold as the mechanical away summary, so the two never disagree
/// about what "away" means.
const RECAP_IDLE_MINUTES: i64 = 10;
/// A recap of one message is just that message again.
const RECAP_MIN_VISIBLE: usize = 2;
/// Room for a reasoning model to think and still answer in ~60 words.
const RECAP_MAX_TOKENS: u32 = 512;
/// Of the ~8k the side call may use, what the transcript can take (the system
/// prompt and the away line take the rest).
const RECAP_TRANSCRIPT_BUDGET: usize = 7500;
/// When the only model available is the ACTIVE one (which may be the dearest
/// the person owns), the transcript shrinks to a few cents' worth.
const RECAP_BUDGET_ON_ACTIVE: usize = 2000;

const RECAP_SYSTEM: &str = "/no_think\n\
You write a recap card for someone returning to a conversation with a coding \
assistant. You get the visible user/assistant text, oldest first.\n\
Reply with ONLY a JSON object, no prose and no code fences:\n\
{\"summary\": \"...\", \"next_action\": \"...\" or null}\n\
- summary: 40-60 words. The goal, the real progress so far, and any blockers. \
Keep unresolved warnings above minor details.\n\
- next_action: the single most useful next step, or null if there is none.\n\
Write in the same language as the conversation.";

/// What the recap may be built from: the text a person sees in the chat —
/// never tool output, never `System` notices (including earlier recaps).
pub(super) fn recap_visible_messages(messages: &[ChatMessage]) -> Vec<&ChatMessage> {
    messages
        .iter()
        .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
        .filter(|m| m.kind.as_deref() != Some(RECAP_KIND))
        .filter(|m| {
            let text = m.content.trim();
            !text.is_empty()
                && !is_hidden_injected_user_content(text)
                && !text.starts_with("[emergency compaction:")
                && !text.starts_with("--- compactado")
        })
        .collect()
}

/// "45 minutes", "3 hours 14 minutes", "2 days 3 hours" — English because it
/// goes into the prompt; the model rewrites it in the conversation's language.
pub(super) fn away_duration_label(gap: Duration) -> String {
    fn unit(n: i64, one: &str) -> String {
        format!("{n} {one}{}", if n == 1 { "" } else { "s" })
    }
    let minutes = gap.num_minutes().max(0);
    let (days, hours, mins) = (minutes / 1440, (minutes % 1440) / 60, minutes % 60);
    if days > 0 {
        if hours > 0 {
            format!("{} {}", unit(days, "day"), unit(hours, "hour"))
        } else {
            unit(days, "day")
        }
    } else if hours > 0 {
        if mins > 0 {
            format!("{} {}", unit(hours, "hour"), unit(mins, "minute"))
        } else {
            unit(hours, "hour")
        }
    } else {
        unit(mins, "minute")
    }
}

/// Longest prefix of `text` (on a char boundary) that fits `budget` tokens,
/// closed with an ellipsis. Only used when a single message is over budget.
fn truncate_to_tokens(text: &str, budget: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate: String = chars[..mid].iter().collect();
        if estimate_tokens(&candidate) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    out
}

/// The user prompt: an optional away line, then the transcript oldest-first.
/// The budget is filled from the NEWEST message backwards — what happened last
/// matters most, so it is the old end that gets cut.
pub(super) fn recap_prompt(
    visible: &[&ChatMessage],
    away: Option<Duration>,
    budget: usize,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0usize;
    for message in visible.iter().rev() {
        let who = if matches!(message.role, MessageRole::User) {
            "user"
        } else {
            "assistant"
        };
        let mut line = format!("{who}: {}", message.content.trim());
        let mut cost = estimate_tokens(&line);
        if used + cost > budget {
            if lines.is_empty() {
                line = truncate_to_tokens(&line, budget);
                cost = estimate_tokens(&line);
            } else {
                break;
            }
        }
        used += cost;
        lines.push(line);
    }
    lines.reverse();
    let mut prompt = String::new();
    if let Some(gap) = away {
        prompt.push_str(&format!(
            "The user was away for {} before returning; open the summary by mentioning it.\n\n",
            away_duration_label(gap)
        ));
    }
    prompt.push_str(&lines.join("\n\n"));
    prompt
}

/// Lenient on purpose: models wrap JSON in fences or prose. Anything that does
/// not yield a usable `summary` degrades to the whole reply as the summary —
/// a slightly ugly card beats an error for a convenience feature.
pub(super) fn parse_recap_response(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    let parse = |text: &str| -> Option<(String, Option<String>)> {
        let value: serde_json::Value = serde_json::from_str(text).ok()?;
        let summary = value.get("summary")?.as_str()?.trim().to_string();
        if summary.is_empty() {
            return None;
        }
        let next = value
            .get("next_action")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Some((summary, next))
    };
    if let Some(parsed) = parse(trimmed) {
        return parsed;
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if start < end {
            if let Some(parsed) = parse(&trimmed[start..=end]) {
                return parsed;
            }
        }
    }
    (trimmed.to_string(), None)
}

/// Providers list embedding, speech and image models next to the chat ones, and
/// those are usually the cheapest of all — useless for writing a summary.
fn looks_like_a_chat_model(name: &str) -> bool {
    let lower = name.to_lowercase();
    ![
        "embed",
        "rerank",
        "whisper",
        "tts",
        "transcribe",
        "dall-e",
        "image",
        "moderation",
        "realtime",
        "audio",
        "babbage",
        "davinci",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// The model with the lowest `input + output` price per million among
/// `models`. Unpriced models do not compete; if none is priced the caller keeps
/// the provider's own model. Ties keep the first (the provider's own order).
pub(super) fn cheapest_model_in(
    entry: &DirectProviderCatalogEntry,
    models: &[String],
) -> Option<String> {
    let mut best: Option<(f64, &String)> = None;
    for model in models.iter().filter(|m| looks_like_a_chat_model(m)) {
        let Some(cost) = cost_in_entry(entry, model) else {
            continue;
        };
        let price = cost.input + cost.output;
        // A zero price is a free tier: rate-limited, often a weaker model, and
        // never what anybody meant by "cheap". The person can still choose one
        // on purpose in /models.
        if price <= 0.0 {
            continue;
        }
        if best.is_none_or(|(current, _)| price < current) {
            best = Some((price, model));
        }
    }
    best.map(|(_, model)| model.clone())
}

/// Providers that resell many labs' models, free tiers included. "The cheapest
/// model" there is a junk drawer, so the recap does not pick one for the person.
pub(super) fn looks_like_aggregator(base_url: &str, models: &[String]) -> bool {
    let url = base_url.to_lowercase();
    if ["openrouter.ai", "opencode.ai"]
        .iter()
        .any(|host| url.contains(host))
    {
        return true;
    }
    // Or by what it lists: many different `org/` prefixes.
    let orgs: std::collections::HashSet<&str> = models
        .iter()
        .filter_map(|model| model.split_once('/').map(|(org, _)| org))
        .collect();
    orgs.len() >= 6
}

/// How a recap gets its model. A background task never quietly spends the
/// person's main model on itself: it uses what they configured, a safe cheap
/// default, or it does not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RecapRoute {
    /// The "Recap" slot of `/models`. `server_model` names it for the server.
    Slot { server_model: Option<String> },
    /// The cheapest priced, non-free chat model of a single-vendor provider.
    Cheapest(String),
    /// Nothing better is known: the active model, on a short transcript.
    Active,
    /// An aggregator with no model configured: ask the person, do not guess.
    NeedsModel { provider: String },
}

/// What to do with a session that was just loaded from disk, i.e. the TUI had
/// been closed. A TUI that stayed open never recaps by itself.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ResumePlan {
    /// Back within the threshold: nothing to say.
    Nothing,
    /// Too little conversation for a model call; the mechanical away summary
    /// (which has its own gate) is the whole answer.
    Mechanical,
    /// The conversation has not moved since the stored recap: reuse it, free.
    ShowStored,
    /// Ask the model.
    Generate,
}

pub(super) fn resume_plan(
    gap: Duration,
    visible: usize,
    stored_count: Option<usize>,
) -> ResumePlan {
    if gap < Duration::minutes(RECAP_IDLE_MINUTES) {
        ResumePlan::Nothing
    } else if visible < RECAP_MIN_VISIBLE {
        ResumePlan::Mechanical
    } else if stored_count == Some(visible) {
        ResumePlan::ShowStored
    } else {
        ResumePlan::Generate
    }
}

/// The last recap of a session, kept beside it (`<id>.recap`) so a later resume
/// can reuse it. Not part of the session metadata: that file is rewritten on
/// every save and belongs to blazer-core.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct StoredRecap {
    /// Visible-message count the recap was written from.
    pub count: usize,
    pub text: String,
    pub at: String,
}

fn load_stored_recap(path: &std::path::Path) -> Option<StoredRecap> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn store_recap(path: &std::path::Path, count: usize, text: &str) {
    let stored = StoredRecap {
        count,
        text: text.to_string(),
        at: Utc::now().to_rfc3339(),
    };
    if let Ok(json) = serde_json::to_string(&stored) {
        // Best effort: losing it only costs one model call on the next resume.
        let _ = std::fs::write(path, json);
    }
}

fn recap_sidecar_path(session_id: &str) -> Option<std::path::PathBuf> {
    Some(App::project_sessions_dir()?.join(format!("{session_id}.recap")))
}

/// The reply as the card shows it: the summary, then the next step after an
/// arrow (which needs no translation). An empty reply is an error, not a blank
/// card.
fn recap_card(raw: &str) -> Result<String, String> {
    let (summary, next) = parse_recap_response(raw);
    if summary.is_empty() {
        return Err("the model returned an empty recap".to_string());
    }
    Ok(match next {
        Some(next) => format!("{summary}\n\n→ {next}"),
        None => summary,
    })
}

/// Where a recap came from decides what happens when it lands or fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecapOrigin {
    /// `/recap` typed by hand: errors are shown.
    Typed,
    /// A session reopened from disk: a "generating" placeholder is waiting to
    /// be replaced, and failure falls back instead of complaining.
    Resume,
}

/// What a finished background recap leaves for the loop to pick up.
pub(super) struct RecapOutcome {
    session_id: String,
    /// Visible-message count the recap was built from.
    count: usize,
    origin: RecapOrigin,
    card: Result<String, String>,
    /// An older recap of this session, shown if the call fails.
    fallback: Option<String>,
    store_to: Option<std::path::PathBuf>,
}

impl App {
    /// `/recap`, typed. Only LAUNCHES the side call — it must not hold the loop.
    /// The card arrives through `poll_recap_inbox`.
    pub(super) fn start_recap(&mut self) {
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        let Some(transcript) = self.active_session().map(|s| s.messages.clone()) else {
            return;
        };
        let visible = recap_visible_messages(&transcript);
        if visible.len() < RECAP_MIN_VISIBLE {
            self.push_system_message(tr!(self, "recap-too-short").to_string());
            return;
        }
        // One at a time per session: a held-down `/recap` must not stack calls.
        if self.recap_inflight.contains(&session_id) {
            return;
        }
        let route = self.recap_route(&self.connection_snapshot.clone());
        if let RecapRoute::NeedsModel { provider } = &route {
            let message = i18n::t(&self.lang, "recap-needs-model", &[("provider", provider)]);
            self.push_system_message(message.into_owned());
            return;
        }
        self.launch_recap(session_id, RecapOrigin::Typed, &visible, None, None, route);
    }

    /// Called by the session picker right after loading a session FROM DISK —
    /// the only moment the TUI "comes back". Decides between nothing, the
    /// mechanical summary, the stored recap and a fresh call.
    pub(super) fn begin_resume_recap(&mut self) {
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        let Some((transcript, last_updated)) = self.active_session().and_then(|s| {
            let entry = s.session.as_ref()?;
            let updated = chrono::DateTime::parse_from_rfc3339(&entry.last_updated)
                .ok()?
                .with_timezone(&Utc);
            Some((s.messages.clone(), updated))
        }) else {
            return;
        };
        let visible = recap_visible_messages(&transcript);
        let gap = Utc::now().signed_duration_since(last_updated);
        let sidecar = recap_sidecar_path(&session_id);
        let stored = sidecar.as_deref().and_then(load_stored_recap);
        match resume_plan(gap, visible.len(), stored.as_ref().map(|r| r.count)) {
            ResumePlan::Nothing => {}
            ResumePlan::Mechanical => self.inject_away_summary_if_needed(),
            ResumePlan::ShowStored => {
                if let Some(stored) = stored {
                    self.push_card(&session_id, Some(RECAP_KIND), stored.text);
                }
            }
            ResumePlan::Generate => {
                if self.recap_inflight.contains(&session_id) {
                    return;
                }
                let route = self.recap_route(&self.connection_snapshot.clone());
                if let RecapRoute::NeedsModel { provider } = &route {
                    // No model to call. Show what we have — the last recap, or
                    // the mechanical summary — and say once why there is no new one.
                    match stored {
                        Some(stored) => self.push_card(&session_id, Some(RECAP_KIND), stored.text),
                        None => self.inject_away_summary_if_needed(),
                    }
                    if !self.recap_model_notice_shown {
                        self.recap_model_notice_shown = true;
                        let message =
                            i18n::t(&self.lang, "recap-needs-model", &[("provider", provider)]);
                        self.push_system_message(message.into_owned());
                    }
                    return;
                }
                self.push_card(
                    &session_id,
                    Some(RECAP_PENDING_KIND),
                    tr!(self, "recap-generating").to_string(),
                );
                let fallback = stored.map(|r| r.text);
                self.launch_recap(
                    session_id,
                    RecapOrigin::Resume,
                    &visible,
                    Some(gap),
                    fallback,
                    route,
                );
            }
        }
    }

    fn launch_recap(
        &mut self,
        session_id: String,
        origin: RecapOrigin,
        visible: &[&ChatMessage],
        away: Option<Duration>,
        fallback: Option<String>,
        route: RecapRoute,
    ) {
        self.recap_inflight.insert(session_id.clone());
        let count = visible.len();
        let budget = if route == RecapRoute::Active {
            RECAP_BUDGET_ON_ACTIVE
        } else {
            RECAP_TRANSCRIPT_BUDGET
        };
        let prompt = recap_prompt(visible, away, budget);
        // What the active model is allowed to see if the cheap pick fails.
        let short_prompt = recap_prompt(visible, away, RECAP_BUDGET_ON_ACTIVE);
        let store_to = recap_sidecar_path(&session_id);
        let connection = self.connection_snapshot.clone();
        let (slot, requested) = match &route {
            RecapRoute::Slot { server_model } => (Some(TaskSlot::Recap), server_model.clone()),
            RecapRoute::Cheapest(model) => (None, Some(model.clone())),
            RecapRoute::Active | RecapRoute::NeedsModel { .. } => (None, None),
        };
        let may_retry_on_active = matches!(route, RecapRoute::Cheapest(_));
        let inbox = self.recap_inbox.clone();
        tokio::spawn(async move {
            let mut result = Self::backend_complete_for(
                &connection,
                slot,
                RECAP_SYSTEM.to_string(),
                prompt,
                RECAP_MAX_TOKENS,
                requested,
                Some(session_id.clone()),
            )
            .await;
            // The cheap pick is a guess from a price table; if it is not
            // actually callable, the active model still can be — on a short
            // transcript. A model the person CHOSE is never swapped behind
            // their back.
            if result.is_err() && may_retry_on_active {
                result = Self::backend_complete_for(
                    &connection,
                    None,
                    RECAP_SYSTEM.to_string(),
                    short_prompt,
                    RECAP_MAX_TOKENS,
                    None,
                    Some(session_id.clone()),
                )
                .await;
            }
            let outcome = RecapOutcome {
                card: result.and_then(|raw| recap_card(&raw)),
                session_id,
                count,
                origin,
                fallback,
                store_to,
            };
            if let Ok(mut queue) = inbox.lock() {
                queue.push(outcome);
            }
        });
    }

    /// Decide where the recap's model comes from (see [`RecapRoute`]).
    fn recap_route(&self, connection: &BlazerClientTomlConnection) -> RecapRoute {
        self.background_route(connection, TaskSlot::Recap)
    }

    /// Where a background task's model comes from: the slot the person set, else
    /// the cheapest paid model of a single-vendor provider, else (nothing better
    /// known) the active one, else — an aggregator with nothing configured — no
    /// call at all. The person's main model is never decided here.
    pub(super) fn background_route(
        &self,
        connection: &BlazerClientTomlConnection,
        slot: TaskSlot,
    ) -> RecapRoute {
        let server = Self::resolved_connection_mode_for(connection) == "server";
        if let Some(binding) = Self::task_binding(connection, slot) {
            return RecapRoute::Slot {
                server_model: server.then(|| binding.model().to_string()),
            };
        }
        let anchor = std::env::current_dir().ok();
        let anchor = anchor.as_deref();
        let (label, base_url, models, entry) = if server {
            let Some(state) = self.server_backend_state.as_ref() else {
                return RecapRoute::Active;
            };
            let Some(provider) = state
                .providers
                .iter()
                .find(|p| p.id == state.active_provider_id)
            else {
                return RecapRoute::Active;
            };
            let entry =
                blazer_common::llm::resolve_direct_provider(anchor, &provider.id).or_else(|| {
                    blazer_common::llm::resolve_direct_provider(anchor, &provider.provider)
                });
            (
                provider.id.clone(),
                provider.base_url.clone(),
                provider.models.clone(),
                entry,
            )
        } else {
            let Some(id) = Self::current_client_direct_provider_id_for(connection) else {
                return RecapRoute::Active;
            };
            let entry = blazer_common::llm::resolve_direct_provider(anchor, &id);
            let base_url = entry
                .as_ref()
                .map(|e| e.base_url.clone())
                .unwrap_or_default();
            let models = entry.as_ref().map(|e| e.models.clone()).unwrap_or_default();
            (id, base_url, models, entry)
        };
        if looks_like_aggregator(&base_url, &models) {
            return RecapRoute::NeedsModel { provider: label };
        }
        match entry.and_then(|e| cheapest_model_in(&e, &models)) {
            Some(model) => RecapRoute::Cheapest(model),
            None => RecapRoute::Active,
        }
    }

    /// Drains finished recaps into the chat. Returns whether anything changed
    /// (so the loop knows to redraw).
    pub(super) fn poll_recap_inbox(&mut self) -> bool {
        let finished = match self.recap_inbox.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return false,
        };
        for outcome in finished {
            let sid = outcome.session_id.clone();
            self.recap_inflight.remove(&sid);
            match outcome.card {
                Ok(content) => {
                    if let Some(path) = &outcome.store_to {
                        store_recap(path, outcome.count, &content);
                    }
                    self.settle_card(&sid, Some(content));
                }
                Err(error) => match (outcome.origin, outcome.fallback) {
                    // Back from a closed TUI: an older recap beats nothing.
                    (RecapOrigin::Resume, Some(older)) => {
                        tracing::warn!(target: "blazer::recap", %error, "recap failed, showing the stored one");
                        self.settle_card(&sid, Some(older));
                    }
                    // Nothing stored: the mechanical summary of old is the last resort.
                    (RecapOrigin::Resume, None) => {
                        tracing::warn!(target: "blazer::recap", %error, "recap failed, falling back to the mechanical summary");
                        self.settle_card(&sid, None);
                        if self.active_session_id.as_deref() == Some(sid.as_str()) {
                            self.inject_away_summary_if_needed();
                        }
                    }
                    (RecapOrigin::Typed, _) => {
                        let message = i18n::t(&self.lang, "recap-error", &[("error", &error)]);
                        self.push_card(&sid, None, message.into_owned());
                    }
                },
            }
        }
        true
    }

    /// Turns the "generating…" placeholder into the card, in place (or removes
    /// it when there is nothing to show). With no placeholder around — a typed
    /// `/recap` — the card is appended.
    fn settle_card(&mut self, session_id: &str, card: Option<String>) {
        let Some(session) = self.sessions.get_mut(session_id) else {
            return;
        };
        let placeholder = session
            .messages
            .iter()
            .position(|m| m.kind.as_deref() == Some(RECAP_PENDING_KIND));
        match (placeholder, card) {
            (Some(i), Some(text)) => {
                session.messages[i].kind = Some(RECAP_KIND.to_string());
                session.messages[i].content = text;
            }
            (Some(i), None) => {
                session.messages.remove(i);
            }
            (None, Some(text)) => self.push_card(session_id, Some(RECAP_KIND), text),
            (None, None) => {}
        }
    }

    /// A `System` message in a given session (not necessarily the active one:
    /// the user may have switched while the call was in flight). Transient on
    /// purpose — no `save_history`.
    fn push_card(&mut self, session_id: &str, kind: Option<&str>, content: String) {
        let follow =
            self.active_session_id.as_deref() == Some(session_id) && self.is_scrolled_to_bottom();
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.messages.push(ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::System,
                content,
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: kind.map(str::to_string),
                timestamp: Utc::now(),
            });
        }
        if follow {
            self.scroll_to_bottom();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::cost::ModelCost;

    fn msg(role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            id: "m".into(),
            role,
            content: content.into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: Utc::now(),
        }
    }

    fn priced(input: f64, output: f64) -> ModelCost {
        ModelCost {
            input,
            output,
            cache_read: None,
            cache_write: None,
        }
    }

    // ---- what the recap is built from -----------------------------------

    #[test]
    fn only_visible_user_and_assistant_text_feeds_the_recap() {
        let mut earlier_recap = msg(MessageRole::System, "tarjeta vieja");
        earlier_recap.kind = Some(RECAP_KIND.into());
        let mut recap_labelled_assistant = msg(MessageRole::Assistant, "otra tarjeta");
        recap_labelled_assistant.kind = Some(RECAP_KIND.into());
        let all = vec![
            msg(MessageRole::User, "arregla el login"),
            msg(MessageRole::System, "Resumen al volver: Llevabas fuera 2h"),
            earlier_recap,
            recap_labelled_assistant,
            msg(MessageRole::Assistant, "   "),
            msg(MessageRole::User, "[Injected] [subagent tiffany] terminé"),
            msg(MessageRole::User, "--- compactado ---"),
            msg(MessageRole::Assistant, "Listo, el login ya valida el token"),
        ];
        let kept: Vec<&str> = recap_visible_messages(&all)
            .iter()
            .map(|m| m.content.as_str())
            .collect();
        assert_eq!(
            kept,
            vec!["arregla el login", "Listo, el login ya valida el token"]
        );
    }

    #[test]
    fn a_reminder_the_user_typed_is_still_part_of_the_story() {
        let mut reminder = msg(MessageRole::User, "recuerda usar tabs");
        reminder.kind = Some(blazer_core::session::REMINDER_KIND.into());
        let all = vec![reminder];
        assert_eq!(recap_visible_messages(&all).len(), 1);
    }

    // ---- the prompt ------------------------------------------------------

    #[test]
    fn the_prompt_lists_the_conversation_oldest_first_with_roles() {
        let all = vec![
            msg(MessageRole::User, "hola"),
            msg(MessageRole::Assistant, "dime"),
        ];
        let visible = recap_visible_messages(&all);
        let prompt = recap_prompt(&visible, None, RECAP_TRANSCRIPT_BUDGET);
        assert_eq!(prompt, "user: hola\n\nassistant: dime");
    }

    #[test]
    fn the_away_line_goes_first_and_names_the_duration() {
        let all = vec![msg(MessageRole::User, "hola")];
        let visible = recap_visible_messages(&all);
        let prompt = recap_prompt(
            &visible,
            Some(Duration::minutes(194)),
            RECAP_TRANSCRIPT_BUDGET,
        );
        assert!(
            prompt.starts_with("The user was away for 3 hours 14 minutes"),
            "{prompt}"
        );
        assert!(prompt.ends_with("user: hola"));
    }

    #[test]
    fn over_budget_the_old_end_is_cut_and_the_newest_survives() {
        let big = "palabra ".repeat(1500); // ~2k tokens each
        let all: Vec<ChatMessage> = (0..10)
            .map(|i| {
                msg(
                    if i % 2 == 0 {
                        MessageRole::User
                    } else {
                        MessageRole::Assistant
                    },
                    &format!("m{i} {big}"),
                )
            })
            .collect();
        let visible = recap_visible_messages(&all);
        let prompt = recap_prompt(&visible, None, RECAP_TRANSCRIPT_BUDGET);
        assert!(
            estimate_tokens(&prompt) <= RECAP_TRANSCRIPT_BUDGET + 8,
            "too big"
        );
        assert!(prompt.contains("m9 "), "the newest must survive");
        assert!(!prompt.contains("m0 "), "the oldest must be cut");
        // Still chronological after the newest-first fill.
        assert!(prompt.find("m8 ").unwrap() < prompt.find("m9 ").unwrap());
    }

    #[test]
    fn a_single_message_over_budget_is_truncated_not_dropped() {
        let huge = "palabra ".repeat(20_000);
        let all = vec![msg(MessageRole::User, &huge)];
        let visible = recap_visible_messages(&all);
        let prompt = recap_prompt(&visible, None, RECAP_TRANSCRIPT_BUDGET);
        assert!(prompt.starts_with("user: palabra"));
        assert!(prompt.ends_with('…'));
        assert!(estimate_tokens(&prompt) <= RECAP_TRANSCRIPT_BUDGET + 8);
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(away_duration_label(Duration::minutes(1)), "1 minute");
        assert_eq!(away_duration_label(Duration::minutes(45)), "45 minutes");
        assert_eq!(away_duration_label(Duration::minutes(120)), "2 hours");
        assert_eq!(
            away_duration_label(Duration::minutes(194)),
            "3 hours 14 minutes"
        );
        assert_eq!(
            away_duration_label(Duration::minutes(3 * 1440 + 180)),
            "3 days 3 hours"
        );
        assert_eq!(away_duration_label(Duration::minutes(1440)), "1 day");
    }

    // ---- reading the reply ----------------------------------------------

    #[test]
    fn a_clean_json_reply_is_read_as_is() {
        let (summary, next) = parse_recap_response(
            r#"{"summary":"Vas por el login.","next_action":"Probar el token"}"#,
        );
        assert_eq!(summary, "Vas por el login.");
        assert_eq!(next.as_deref(), Some("Probar el token"));
    }

    #[test]
    fn fences_and_prose_around_the_json_are_tolerated() {
        let raw =
            "Claro:\n```json\n{\"summary\":\"Resumen\",\"next_action\":null}\n```\nUn saludo.";
        let (summary, next) = parse_recap_response(raw);
        assert_eq!(summary, "Resumen");
        assert_eq!(next, None);
    }

    #[test]
    fn an_empty_or_non_string_next_action_means_no_next_action() {
        let (_, a) = parse_recap_response(r#"{"summary":"x","next_action":"  "}"#);
        let (_, b) = parse_recap_response(r#"{"summary":"x","next_action":3}"#);
        assert_eq!((a, b), (None, None));
    }

    #[test]
    fn unreadable_json_degrades_to_the_raw_text_as_the_summary() {
        let (summary, next) = parse_recap_response("  Estabas con el login y falta el test.  ");
        assert_eq!(summary, "Estabas con el login y falta el test.");
        assert_eq!(next, None);
        // JSON without a usable summary is not "valid" either.
        let (summary, _) = parse_recap_response(r#"{"summary":"","next_action":"x"}"#);
        assert_eq!(summary, r#"{"summary":"","next_action":"x"}"#);
    }

    // ---- which model ----------------------------------------------------

    fn entry_with(costs: &[(&str, ModelCost)]) -> DirectProviderCatalogEntry {
        let mut entry = DirectProviderCatalogEntry::default();
        for (name, cost) in costs {
            entry.model_costs.insert((*name).to_string(), *cost);
        }
        entry
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_cheapest_counts_input_plus_output() {
        // `flash` has the cheaper input but the dearer output: 0.14+4.0 > 0.5+0.5.
        let entry = entry_with(&[
            ("pro", priced(0.435, 0.87)),
            ("flash", priced(0.14, 4.0)),
            ("lite", priced(0.5, 0.5)),
        ]);
        assert_eq!(
            cheapest_model_in(&entry, &names(&["pro", "flash", "lite"])).as_deref(),
            Some("lite")
        );
    }

    #[test]
    fn unpriced_models_do_not_compete() {
        let entry = entry_with(&[("pro", priced(0.435, 0.87))]);
        assert_eq!(
            cheapest_model_in(&entry, &names(&["mystery-free", "pro"])).as_deref(),
            Some("pro")
        );
    }

    #[test]
    fn embedding_and_speech_models_are_never_picked_for_a_summary() {
        let entry = entry_with(&[
            ("text-embedding-3-small", priced(0.02, 0.0)),
            ("whisper-1", priced(0.006, 0.0)),
            ("chat-mini", priced(0.15, 0.6)),
        ]);
        assert_eq!(
            cheapest_model_in(
                &entry,
                &names(&["text-embedding-3-small", "whisper-1", "chat-mini"])
            )
            .as_deref(),
            Some("chat-mini")
        );
    }

    #[test]
    fn a_free_model_is_never_picked_as_the_cheap_one() {
        let entry = entry_with(&[
            ("some-lab/model:free", priced(0.0, 0.0)),
            ("paid-mini", priced(0.15, 0.6)),
        ]);
        assert_eq!(
            cheapest_model_in(&entry, &names(&["some-lab/model:free", "paid-mini"])).as_deref(),
            Some("paid-mini")
        );
        let only_free = entry_with(&[("x:free", priced(0.0, 0.0))]);
        assert_eq!(cheapest_model_in(&only_free, &names(&["x:free"])), None);
    }

    #[test]
    fn aggregators_are_recognised_by_address_and_by_variety() {
        assert!(looks_like_aggregator("https://openrouter.ai/api/v1", &[]));
        assert!(looks_like_aggregator("https://opencode.ai/zen/v1", &[]));
        let many: Vec<String> = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|o| format!("{o}/model"))
            .collect();
        assert!(looks_like_aggregator(
            "https://new-reseller.example/v1",
            &many
        ));
        // One vendor, however many models, is not an aggregator.
        let one: Vec<String> = (0..40).map(|i| format!("primalabs-ai/model-{i}")).collect();
        assert!(!looks_like_aggregator("https://api.primalabs.ai/v1", &one));
        assert!(!looks_like_aggregator("http://localhost:8081", &[]));
    }

    #[test]
    fn nobody_priced_means_no_pick() {
        let entry = entry_with(&[]);
        assert_eq!(cheapest_model_in(&entry, &names(&["a", "b"])), None);
        assert_eq!(cheapest_model_in(&entry, &[]), None);
    }

    #[test]
    fn ties_keep_the_first() {
        let entry = entry_with(&[("a", priced(1.0, 1.0)), ("b", priced(1.0, 1.0))]);
        assert_eq!(
            cheapest_model_in(&entry, &names(&["b", "a"])).as_deref(),
            Some("b")
        );
    }

    // ---- when the TUI comes back --------------------------------------------

    #[test]
    fn a_short_absence_says_nothing() {
        assert_eq!(
            resume_plan(Duration::minutes(9), 6, None),
            ResumePlan::Nothing
        );
    }

    #[test]
    fn a_long_absence_asks_the_model() {
        assert_eq!(
            resume_plan(Duration::minutes(194), 6, None),
            ResumePlan::Generate
        );
    }

    #[test]
    fn if_the_conversation_has_not_moved_the_stored_recap_is_reused_for_free() {
        assert_eq!(
            resume_plan(Duration::hours(5), 6, Some(6)),
            ResumePlan::ShowStored
        );
        // …but once it has, a stale one is not enough.
        assert_eq!(
            resume_plan(Duration::hours(5), 8, Some(6)),
            ResumePlan::Generate
        );
    }

    #[test]
    fn a_nearly_empty_session_leaves_it_to_the_mechanical_summary() {
        assert_eq!(
            resume_plan(Duration::hours(5), 1, None),
            ResumePlan::Mechanical
        );
    }

    #[test]
    fn the_stored_recap_survives_a_round_trip_on_disk() {
        let dir = std::env::temp_dir().join(format!("blazer-recap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("abc.recap");
        assert!(load_stored_recap(&path).is_none(), "nothing stored yet");
        store_recap(&path, 7, "Estabas con el login");
        let stored = load_stored_recap(&path).unwrap();
        assert_eq!(
            (stored.count, stored.text.as_str()),
            (7, "Estabas con el login")
        );
        std::fs::write(&path, "no es json").unwrap();
        assert!(
            load_stored_recap(&path).is_none(),
            "a corrupt file is just 'nothing stored'"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- the card and the inbox -------------------------------------------

    #[test]
    fn the_card_shows_the_summary_then_the_next_step_after_an_arrow() {
        let card = recap_card(r#"{"summary":"Vas por el login.","next_action":"Probar el token"}"#);
        assert_eq!(card.unwrap(), "Vas por el login.\n\n→ Probar el token");
        assert_eq!(
            recap_card(r#"{"summary":"Solo esto.","next_action":null}"#).unwrap(),
            "Solo esto."
        );
        assert!(
            recap_card("   ").is_err(),
            "an empty reply is an error, not a blank card"
        );
    }

    fn outcome(
        app: &App,
        origin: RecapOrigin,
        card: Result<String, String>,
        fallback: Option<&str>,
    ) -> RecapOutcome {
        RecapOutcome {
            session_id: app.active_session_id.clone().unwrap(),
            count: 4,
            origin,
            card,
            fallback: fallback.map(str::to_string),
            store_to: None,
        }
    }

    fn deliver(app: &mut App, o: RecapOutcome) -> bool {
        app.recap_inflight.insert(o.session_id.clone());
        app.recap_inbox.lock().unwrap().push(o);
        app.poll_recap_inbox()
    }

    fn messages(app: &App) -> Vec<ChatMessage> {
        app.active_session().unwrap().messages.clone()
    }

    fn put_placeholder(app: &mut App) {
        let id = app.active_session_id.clone().unwrap();
        app.push_card(&id, Some(RECAP_PENDING_KIND), "Generando recap…".into());
    }

    #[test]
    fn a_finished_typed_recap_lands_as_a_system_card() {
        let mut app = App::default();
        let o = outcome(&app, RecapOrigin::Typed, Ok("Resumen listo".into()), None);
        assert!(
            deliver(&mut app, o),
            "something changed, the loop must redraw"
        );
        let card = messages(&app).pop().unwrap();
        assert!(
            matches!(card.role, MessageRole::System),
            "System never reaches the model"
        );
        assert_eq!(card.kind.as_deref(), Some(RECAP_KIND));
        assert_eq!(card.content, "Resumen listo");
        assert!(app.recap_inflight.is_empty());
        assert!(!app.poll_recap_inbox(), "an empty inbox changes nothing");
    }

    #[test]
    fn on_resume_the_generating_notice_turns_into_the_card_in_place() {
        let mut app = App::default();
        put_placeholder(&mut app);
        let before = messages(&app).len();
        let o = outcome(
            &app,
            RecapOrigin::Resume,
            Ok("Llevabas 3 h fuera".into()),
            None,
        );
        deliver(&mut app, o);
        let after = messages(&app);
        assert_eq!(after.len(), before, "replaced, not appended");
        let card = after.last().unwrap();
        assert_eq!(card.kind.as_deref(), Some(RECAP_KIND));
        assert_eq!(card.content, "Llevabas 3 h fuera");
    }

    #[test]
    fn if_the_call_fails_on_resume_the_older_stored_recap_is_shown() {
        let mut app = App::default();
        put_placeholder(&mut app);
        let o = outcome(
            &app,
            RecapOrigin::Resume,
            Err("timeout".into()),
            Some("El de la otra vez"),
        );
        deliver(&mut app, o);
        let card = messages(&app).pop().unwrap();
        assert_eq!(card.kind.as_deref(), Some(RECAP_KIND));
        assert_eq!(card.content, "El de la otra vez");
    }

    #[test]
    fn if_the_call_fails_with_nothing_stored_the_notice_just_goes_away() {
        let mut app = App::default();
        put_placeholder(&mut app);
        let o = outcome(&app, RecapOrigin::Resume, Err("timeout".into()), None);
        deliver(&mut app, o);
        assert!(
            messages(&app)
                .iter()
                .all(|m| m.kind.as_deref() != Some(RECAP_PENDING_KIND)),
            "a 'generating' notice must never be left hanging"
        );
    }

    #[test]
    fn a_typed_recap_that_fails_says_so() {
        let mut app = App::default();
        let o = outcome(
            &app,
            RecapOrigin::Typed,
            Err("timeout".into()),
            Some("viejo"),
        );
        deliver(&mut app, o);
        let notice = messages(&app).pop().unwrap();
        assert!(notice.content.contains("timeout"), "{}", notice.content);
        assert_eq!(notice.kind, None, "an error is a plain notice, not a card");
    }

    #[test]
    fn recap_on_an_empty_conversation_explains_instead_of_calling_the_model() {
        let mut app = App::default();
        app.handle_command("/recap");
        assert!(matches!(
            messages(&app).pop().unwrap().role,
            MessageRole::System
        ));
        assert!(
            app.recap_inflight.is_empty(),
            "no call may have been launched"
        );
    }

    #[test]
    fn the_alias_is_wired_too() {
        let mut app = App::default();
        app.handle_command("/rc");
        assert!(matches!(
            messages(&app).pop().unwrap().role,
            MessageRole::System
        ));
    }
}
