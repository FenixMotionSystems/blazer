//! The card that stands between a model and a paid generation.
//!
//! Generating an image or a video costs money, so it asks in every permission
//! mode. The old prompt was a line with three numbers and the tool's name; this
//! one says what is about to happen and lets the person change it: the prompt,
//! the model (or tier), the quality or resolution, the aspect ratio, how many,
//! how long, and where the file goes. The cost updates as they change.
//!
//! What goes back to the agent is the EDITED call: the tool runs what the
//! person approved, not what the model proposed. Spec:
//! `design-notes/diseno/2026-09-28-generacion-imagen-video.md`.

use super::modals::hints;
use super::modals::{centered_rect, AppModal};
use super::text_utils::{
    delete_range, next_char_boundary, prev_char_boundary, previous_word_boundary,
};
use super::theme::Theme;
use super::*;
use blazer_common::generation::{
    describe::ModelOption,
    keys::{provider_key_on, KeySurface},
    pricing::{self, CostBasis, GenerationCost, PricePageEstimate},
    proposal::{GenerationProposal, ModelChoice, OptionValues, ResolvedChoice},
    GenerationCatalog, GenerationKind, GenerationProvider, GenerationSlot, GenerationTiersConfig,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
    Frame,
};
use std::sync::{Arc, Mutex};

/// Where the price list stands.
#[derive(Clone, Debug, PartialEq)]
pub enum PriceStatus {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Prompt,
    Model,
    Effort,
    Aspect,
    Duration,
    Count,
    /// A switch particular to the model (thinking, audio…), by position.
    Option(usize),
    File,
}

#[derive(Clone)]
pub struct GenerationApprovalModal {
    pub tool_id: String,
    pub session_id: String,
    pub tool_name: String,
    /// The model's own sentence about why it wants this.
    pub description: String,
    pub proposal: GenerationProposal,
    tiers: GenerationTiersConfig,
    catalog: GenerationCatalog,
    pub focus: Field,
    prompt_cursor: usize,
    file_cursor: usize,
    pub prices: Arc<Mutex<PriceStatus>>,
    /// fal's average cost of one call, per endpoint asked: the fallback when the
    /// published rate cannot be turned into a forecast.
    typical: Arc<Mutex<std::collections::HashMap<String, Result<GenerationCost, String>>>>,
    typical_asked: std::collections::HashSet<String>,
    pub error: Option<String>,
}

/// Everything derived from the proposal that the card shows.
struct View {
    resolved: Result<ResolvedChoice, String>,
    values: OptionValues,
    choices: Vec<ModelChoice>,
    cost: Option<GenerationCost>,
    /// The family's price-page data, even when the quality has no figure.
    price_page: Option<PricePageEstimate>,
    warnings: Vec<String>,
    /// The model's own switches.
    options: Vec<ModelOption>,
}

fn kind_of(tool_name: &str) -> Option<GenerationKind> {
    match tool_name {
        "generate_image" => Some(GenerationKind::Image),
        "generate_video" => Some(GenerationKind::Video),
        _ => None,
    }
}

impl GenerationApprovalModal {
    pub fn new(
        tool_id: String,
        session_id: String,
        tool_name: &str,
        args: &serde_json::Value,
        tiers: GenerationTiersConfig,
    ) -> Result<Self, String> {
        let kind =
            kind_of(tool_name).ok_or_else(|| format!("{tool_name} is not a generation tool"))?;
        let proposal = GenerationProposal::from_args(kind, args)?;
        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .map(|d| d.trim().to_string())
            .unwrap_or_default();
        Ok(Self {
            tool_id,
            session_id,
            tool_name: tool_name.to_string(),
            description,
            prompt_cursor: proposal.prompt.len(),
            file_cursor: proposal.output_path.len(),
            proposal,
            tiers,
            catalog: GenerationCatalog::load(),
            focus: Field::Prompt,
            prices: Arc::new(Mutex::new(PriceStatus::Loading)),
            typical: Arc::new(Mutex::new(std::collections::HashMap::new())),
            typical_asked: std::collections::HashSet::new(),
            error: None,
        })
    }

    fn view(&self) -> View {
        let resolved = self.proposal.resolve(&self.tiers, &self.catalog);
        let options = match &resolved {
            Ok(r) => self.proposal.extra_options(r),
            Err(_) => Vec::new(),
        };
        let (values, cost, price_page, warnings) = match &resolved {
            Ok(r) => (
                self.proposal.option_values(r),
                self.proposal.estimate(r).or_else(|| {
                    self.typical
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&r.endpoint)
                        .and_then(|answer| answer.clone().ok())
                }),
                self.proposal.price_page_estimate(r),
                self.proposal.warnings(r),
            ),
            Err(_) => (OptionValues::default(), None, None, Vec::new()),
        };
        View {
            resolved,
            values,
            choices: self.proposal.model_choices(&self.tiers, &self.catalog),
            cost,
            price_page,
            warnings,
            options,
        }
    }

    /// When fal's published rate gives no forecast for the chosen model, ask for
    /// the average cost of one of its calls. Once per endpoint; does nothing
    /// until the price list has answered (it may well contain the rate).
    pub fn ensure_typical(&mut self) {
        let Ok(resolved) = self.proposal.resolve(&self.tiers, &self.catalog) else {
            return;
        };
        if resolved.provider != GenerationProvider::Fal
            || *self.prices.lock().unwrap_or_else(|e| e.into_inner()) == PriceStatus::Loading
            || self.proposal.estimate(&resolved).is_some()
            || !self.typical_asked.insert(resolved.endpoint.clone())
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Ok(key) = provider_key_on(&GenerationProvider::Fal, KeySurface::Tui) else {
            return;
        };
        let store = self.typical.clone();
        let endpoint = resolved.endpoint;
        handle.spawn(async move {
            let base = std::env::var("BLAZER_FAL_ESTIMATE_URL").ok();
            let answer = pricing::fetch_fal_typical_call(&key, &endpoint, base.as_deref()).await;
            store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(endpoint, answer);
        });
    }

    /// The fields that exist for this model, in the order Tab visits them.
    pub fn fields(&self) -> Vec<Field> {
        let view = self.view();
        let mut out = vec![Field::Prompt, Field::Model];
        if !view.values.efforts.is_empty() {
            out.push(Field::Effort);
        }
        if !view.values.aspect_ratios.is_empty() {
            out.push(Field::Aspect);
        }
        if self.proposal.kind == GenerationKind::Video && !view.values.durations.is_empty() {
            out.push(Field::Duration);
        }
        if self.proposal.kind == GenerationKind::Image {
            out.push(Field::Count);
        }
        for index in 0..view.options.len() {
            out.push(Field::Option(index));
        }
        out.push(Field::File);
        out
    }

    pub fn move_focus(&mut self, delta: isize) {
        let fields = self.fields();
        let at = fields.iter().position(|f| *f == self.focus).unwrap_or(0) as isize;
        let next = (at + delta).rem_euclid(fields.len() as isize) as usize;
        self.focus = fields[next];
    }

    /// What the previous model had set that this one does not take is dropped,
    /// so the card never keeps a setting the model would ignore.
    fn normalise_after_model_change(&mut self) {
        let view = self.view();
        if let Some(effort) = &self.proposal.effort {
            if !view.values.efforts.contains(effort) {
                self.proposal.effort = None;
            }
        }
        if let Some(aspect) = &self.proposal.aspect_ratio {
            if !view.values.aspect_ratios.is_empty() && !view.values.aspect_ratios.contains(aspect)
            {
                self.proposal.aspect_ratio = None;
            }
        }
        if let Some(seconds) = self.proposal.duration_secs {
            if !view.values.durations.is_empty()
                && !view
                    .values
                    .durations
                    .iter()
                    .any(|d| d.trim_end_matches('s').trim() == seconds.to_string())
            {
                self.proposal.duration_secs = None;
            }
        }
        self.proposal.keep_only_options(&view.options);
        if !self.fields().contains(&self.focus) {
            self.focus = Field::Model;
        }
    }

    pub fn cycle_model(&mut self, delta: isize) {
        let choices = self.view().choices;
        let enabled: Vec<&ModelChoice> = choices.iter().filter(|c| c.enabled).collect();
        if enabled.is_empty() {
            return;
        }
        let at = enabled
            .iter()
            .position(|c| c.value.eq_ignore_ascii_case(&self.proposal.model))
            .map(|i| i as isize)
            .unwrap_or(-1);
        let next = (at + delta).rem_euclid(enabled.len() as isize) as usize;
        self.proposal.model = enabled[next].value.clone();
        self.normalise_after_model_change();
    }

    /// The slot (tier) the call names, if it names one: 0, 1, 2.
    pub fn active_tier(&self) -> Option<usize> {
        self.tiers
            .tiers_for_kind(self.proposal.kind)
            .iter()
            .position(|t| t.nickname.eq_ignore_ascii_case(&self.proposal.model))
    }

    /// Choose slot `n` (0-based): cost, speed or quality, whatever model the
    /// person has behind it. A slot whose model cannot do this operation is
    /// left alone.
    pub fn pick_tier(&mut self, n: usize) {
        let Some(tier) = self.tiers.tiers_for_kind(self.proposal.kind).get(n) else {
            return;
        };
        let value = tier.nickname.to_lowercase();
        let usable = self
            .view()
            .choices
            .iter()
            .any(|c| c.enabled && c.value.eq_ignore_ascii_case(&value));
        if !usable {
            self.error = Some(format!("{} cannot do this operation", tier.display_label()));
            return;
        }
        self.proposal.model = value;
        self.error = None;
        self.normalise_after_model_change();
    }

    /// `None` ("the model's default") is the first stop of every cycle.
    fn cycle_choice(current: &Option<String>, values: &[String], delta: isize) -> Option<String> {
        if values.is_empty() {
            return None;
        }
        let stops = values.len() as isize + 1;
        let at = match current {
            None => 0,
            Some(v) => values
                .iter()
                .position(|x| x == v)
                .map(|i| i as isize + 1)
                .unwrap_or(0),
        };
        let next = (at + delta).rem_euclid(stops);
        (next > 0).then(|| values[(next - 1) as usize].clone())
    }

    pub fn cycle_effort(&mut self, delta: isize) {
        let values = self.view().values.efforts;
        self.proposal.effort = Self::cycle_choice(&self.proposal.effort, &values, delta);
    }

    pub fn cycle_aspect(&mut self, delta: isize) {
        let values = self.view().values.aspect_ratios;
        self.proposal.aspect_ratio =
            Self::cycle_choice(&self.proposal.aspect_ratio, &values, delta);
    }

    pub fn cycle_duration(&mut self, delta: isize) {
        let values = self.view().values.durations;
        let current = self.proposal.duration_secs.map(|d| d.to_string());
        let normalised: Vec<String> = values
            .iter()
            .map(|v| v.trim_end_matches('s').trim().to_string())
            .collect();
        self.proposal.duration_secs =
            Self::cycle_choice(&current, &normalised, delta).and_then(|d| d.parse().ok());
    }

    /// Step a model switch through «its own default → each choice». A yes/no is
    /// «default → on → off».
    pub fn cycle_option(&mut self, index: usize, delta: isize) {
        let Some(option) = self.view().options.get(index).cloned() else {
            return;
        };
        let stops: Vec<serde_json::Value> = if option.boolean {
            vec![serde_json::json!(true), serde_json::json!(false)]
        } else {
            option
                .choices
                .iter()
                .map(|c| serde_json::json!(c))
                .collect()
        };
        let current = self.proposal.option_setting(&option.name).cloned();
        let at = match &current {
            None => 0,
            Some(value) => stops
                .iter()
                .position(|s| s == value)
                .map(|i| i as isize + 1)
                .unwrap_or(0),
        };
        let next = (at + delta).rem_euclid(stops.len() as isize + 1);
        let value = (next > 0).then(|| stops[(next - 1) as usize].clone());
        self.proposal.set_option_setting(&option.name, value);
    }

    pub fn cycle_count(&mut self, delta: isize) {
        self.proposal.count = (self.proposal.count as isize + delta).clamp(1, 4) as u32;
    }

    pub fn change_value(&mut self, delta: isize) {
        match self.focus {
            Field::Model => self.cycle_model(delta),
            Field::Effort => self.cycle_effort(delta),
            Field::Aspect => self.cycle_aspect(delta),
            Field::Duration => self.cycle_duration(delta),
            Field::Count => self.cycle_count(delta),
            Field::Option(index) => self.cycle_option(index, delta),
            Field::Prompt => {
                self.prompt_cursor = step(&self.proposal.prompt, self.prompt_cursor, delta)
            }
            Field::File => {
                self.file_cursor = step(&self.proposal.output_path, self.file_cursor, delta)
            }
        }
    }

    fn text_field(&mut self) -> Option<(&mut String, &mut usize)> {
        match self.focus {
            Field::Prompt => Some((&mut self.proposal.prompt, &mut self.prompt_cursor)),
            Field::File => Some((&mut self.proposal.output_path, &mut self.file_cursor)),
            _ => None,
        }
    }

    pub fn insert_text(&mut self, text: &str) {
        let focus = self.focus;
        if matches!(focus, Field::Count) {
            if let Some(n) = text.chars().next().and_then(|c| c.to_digit(10)) {
                self.proposal.count = n.clamp(1, 4);
            }
            return;
        }
        if let Some((value, cursor)) = self.text_field() {
            // A prompt is one paragraph: line breaks become spaces.
            let clean = if focus == Field::File {
                text.replace(['\n', '\r'], "")
            } else {
                text.replace(['\n', '\r'], " ")
            };
            value.insert_str(*cursor, &clean);
            *cursor += clean.len();
        }
    }

    pub fn backspace(&mut self) {
        if let Some((value, cursor)) = self.text_field() {
            if *cursor > 0 {
                let start = prev_char_boundary(value, *cursor);
                value.replace_range(start..*cursor, "");
                *cursor = start;
            }
        }
    }

    pub fn delete_word(&mut self) {
        if let Some((value, cursor)) = self.text_field() {
            let start = previous_word_boundary(value, *cursor);
            delete_range(value, start, *cursor);
            *cursor = start;
        }
    }

    pub fn delete_forward(&mut self) {
        if let Some((value, cursor)) = self.text_field() {
            if *cursor < value.len() {
                let end = next_char_boundary(value, *cursor);
                value.replace_range(*cursor..end, "");
            }
        }
    }

    pub fn home_end(&mut self, end: bool) {
        let focus = self.focus;
        if let Some((value, cursor)) = self.text_field() {
            *cursor = if end { value.len() } else { 0 };
            let _ = focus;
        }
    }

    /// The call to run, or why it cannot run as edited.
    pub fn approved_args(&self) -> Result<serde_json::Value, String> {
        if self.proposal.prompt.trim().is_empty() {
            return Err("the prompt is empty".to_string());
        }
        if self.proposal.output_path.trim().is_empty() {
            return Err("the file name is empty".to_string());
        }
        self.proposal.resolve(&self.tiers, &self.catalog)?;
        let mut args = self.proposal.to_args();
        if !self.description.is_empty() {
            args["description"] = serde_json::Value::String(self.description.clone());
        }
        Ok(args)
    }
}

fn step(text: &str, cursor: usize, delta: isize) -> usize {
    if delta < 0 {
        prev_char_boundary(text, cursor)
    } else {
        next_char_boundary(text, cursor)
    }
}

fn money(usd: f64) -> String {
    super::app_spend::money(usd)
}

impl GenerationApprovalModal {
    /// The card for a generation call, with fal's price list already being
    /// fetched; `Err` with the reason when the call is not shaped like a
    /// generation — the caller rejects the call with that reason instead of
    /// offering the plain permission window.
    pub fn open(
        tool_id: String,
        session_id: String,
        tool_name: &str,
        args: &serde_json::Value,
    ) -> Result<Self, String> {
        match Self::new(
            tool_id,
            session_id,
            tool_name,
            args,
            GenerationTiersConfig::load(),
        ) {
            Ok(modal) => {
                Self::start_price_fetch(&modal);
                Ok(modal)
            }
            Err(error) => {
                tracing::warn!(target: "blazer::generation", %error, "approval card could not be built");
                Err(error)
            }
        }
    }

    /// Fetch fal's price list for every endpoint this operation could use, so
    /// the cost on the card follows the model as it is changed.
    fn start_price_fetch(modal: &GenerationApprovalModal) {
        let op = modal
            .proposal
            .resolved_operation(&modal.tiers, &modal.catalog);
        let mut endpoints: Vec<String> = modal
            .catalog
            .families_for(modal.proposal.kind)
            .filter(|f| f.provider == GenerationProvider::Fal)
            .filter_map(|f| f.endpoints.get(&op).cloned())
            .collect();
        if let Ok(resolved) = modal.proposal.resolve(&modal.tiers, &modal.catalog) {
            if resolved.provider == GenerationProvider::Fal
                && !endpoints.contains(&resolved.endpoint)
            {
                endpoints.push(resolved.endpoint);
            }
        }
        let status = modal.prices.clone();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            *status.lock().unwrap_or_else(|e| e.into_inner()) =
                PriceStatus::Failed("no runtime".into());
            return;
        };
        handle.spawn(async move {
            let outcome = match provider_key_on(&GenerationProvider::Fal, KeySurface::Tui) {
                Err(error) => PriceStatus::Failed(error),
                Ok(key) => {
                    let base = std::env::var("BLAZER_FAL_PRICING_URL").ok();
                    match pricing::fetch_fal_prices(&key, &endpoints, base.as_deref()).await {
                        Ok(_) => PriceStatus::Ready,
                        Err(error) => PriceStatus::Failed(error),
                    }
                }
            };
            *status.lock().unwrap_or_else(|e| e.into_inner()) = outcome;
        });
    }
}

impl App {
    /// Keys while the card is open. Everything is consumed: a card that let a
    /// key through to the chat box behind it would type into the wrong place.
    pub(super) fn handle_generation_approval_key(&mut self, key: KeyEvent) -> bool {
        let consumed = self.generation_approval_key_inner(key);
        if consumed {
            // The card on screen is a view of its queue entry: copy it back,
            // so a card covered by another window comes back with these edits.
            self.sync_generation_card_to_queue();
        }
        consumed
    }

    fn generation_approval_key_inner(&mut self, key: KeyEvent) -> bool {
        let Some(AppModal::GenerationApproval(modal)) = self.modal.as_mut() else {
            return false;
        };
        // Every key is consumed except this one: the repaint chord belongs to
        // the screen, and the card is exactly what the person is looking at
        // when its drawing has gone out of step.
        if crate::tui::run_loop::is_repaint_shortcut(&key) {
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.reject_generation_modal();
                return true;
            }
            KeyCode::Enter => {
                // A card that appeared while the person was typing has not
                // been given the keyboard yet (prompt_guard, the same guard
                // the plain prompt has): this Enter was meant for the message
                // and it approves nothing.
                if !self.prompt_has_keyboard() {
                    return true;
                }
                self.approve_generation_modal();
                return true;
            }
            // «Take the keyboard now»: the way out the plain prompt offers
            // (F2) for somebody who does not want to sit out the quiet wait.
            KeyCode::F(2) => {
                self.prompt_guard.force_arm();
                return true;
            }
            KeyCode::Char('c') if ctrl => {
                self.reject_generation_modal();
                return true;
            }
            // 1-3 choose the slot (cost / speed / quality). Alt always; plain
            // digits too wherever the field is not text (a prompt may
            // contain a 3).
            KeyCode::Char(c @ '1'..='3')
                if key.modifiers.contains(KeyModifiers::ALT)
                    || matches!(
                        modal.focus,
                        Field::Model | Field::Effort | Field::Aspect | Field::Duration
                    ) =>
            {
                modal.pick_tier((c as usize) - ('1' as usize));
                return true;
            }
            KeyCode::Tab | KeyCode::Down => modal.move_focus(1),
            KeyCode::BackTab | KeyCode::Up => modal.move_focus(-1),
            KeyCode::Left => modal.change_value(-1),
            KeyCode::Right => modal.change_value(1),
            KeyCode::Home => modal.home_end(false),
            KeyCode::End => modal.home_end(true),
            KeyCode::Backspace if ctrl => modal.delete_word(),
            KeyCode::Backspace => modal.backspace(),
            KeyCode::Delete => modal.delete_forward(),
            KeyCode::Char('w') if ctrl => modal.delete_word(),
            KeyCode::Char(c) if !ctrl => {
                let mut buf = [0u8; 4];
                modal.insert_text(c.encode_utf8(&mut buf));
            }
            _ => {}
        }
        modal.error = None;
        true
    }

    /// Text pasted while the card is open goes into the focused field.
    pub(super) fn generation_approval_paste(&mut self, text: &str) -> bool {
        let Some(AppModal::GenerationApproval(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.insert_text(text);
        self.sync_generation_card_to_queue();
        true
    }

    pub(super) fn approve_generation_modal(&mut self) {
        let Some(AppModal::GenerationApproval(modal)) = self.modal.as_mut() else {
            return;
        };
        let args = match modal.approved_args() {
            Ok(args) => args,
            Err(reason) => {
                modal.error = Some(reason);
                return;
            }
        };
        let Some(AppModal::GenerationApproval(modal)) = self.modal.take() else {
            return;
        };
        // Answered with the card: its queue entry leaves with it, and the
        // pump shows the next card waiting, if any.
        self.generation_queue.retain(|c| c.tool_id != modal.tool_id);
        let tool_id = modal.tool_id.clone();
        let session_id = modal.session_id.clone();
        let server_session_id = self
            .sessions
            .get(&session_id)
            .and_then(|s| s.session.as_ref().map(|e| e.id.clone()))
            .unwrap_or_else(|| session_id.clone());
        if let Some(s) = self.sessions.get_mut(&session_id) {
            // Answered: from here on it works, it does not wait.
            if let Some(tool) = s
                .streaming_response
                .as_mut()
                .and_then(|stream| stream.tool_results.iter_mut().find(|t| t.id == tool_id))
            {
                tool.status = ToolStatus::Running {
                    percent: 0,
                    elapsed_ms: 0,
                };
            }
            if let Some(tx) = &s.agent_host_tx {
                let _ = tx.send(HostMessage::ApproveToolWithPayload {
                    tool_id: tool_id.clone(),
                    payload: args.clone(),
                });
            }
        }
        // Server mode: the tool runs here, with the edited call.
        if let Some(ws_tx) = self.server_ws_tx.clone() {
            if let Some(tool_type) = ToolType::from_name(&modal.tool_name) {
                self.execute_or_forward_server_tool(
                    ws_tx,
                    tool_type,
                    tool_id,
                    modal.tool_name.clone(),
                    args,
                    "approved_by_user".to_string(),
                    server_session_id,
                );
            }
        }
        self.status = AppStatus::Generating;
        self.pump_generation_queue();
    }

    pub(super) fn reject_generation_modal(&mut self) {
        let Some(AppModal::GenerationApproval(modal)) = self.modal.take() else {
            return;
        };
        // Answered with the card: its queue entry leaves with it.
        self.generation_queue.retain(|c| c.tool_id != modal.tool_id);
        if let Some(s) = self.sessions.get_mut(&modal.session_id) {
            if let Some(tx) = &s.agent_host_tx {
                let _ = tx.send(HostMessage::RejectTool {
                    tool_id: modal.tool_id.clone(),
                    reason: None,
                });
            }
            s.denied_tool_ids.insert(modal.tool_id.clone());
            if let Some(stream) = s.streaming_response.as_mut() {
                if let Some(tool) = stream
                    .tool_results
                    .iter_mut()
                    .find(|t| t.id == modal.tool_id)
                {
                    tool.status = ToolStatus::Rejected;
                }
            }
        }
        if let Some(ws_tx) = &self.server_ws_tx {
            if let Ok(json) = serde_json::to_string(&ClientMessage::RejectToolExecution {
                id: modal.tool_id.clone(),
                reason: None,
            }) {
                let _ = ws_tx.send(WsMessage::Text(json.into()));
            }
        }
        self.status = AppStatus::Generating;
        self.pump_generation_queue();
    }
}

// ---- drawing --------------------------------------------------------------

fn label(app: &App, key: &str) -> String {
    format!("{:<20}", i18n::t_simple(&app.lang, key))
}

/// Wrap `text` at `width` display cells, breaking at word boundaries — a word
/// is split only when it does not fit a line whole — and return the lines and
/// where the cursor (a byte offset) falls, in display cells. Accents, emoji
/// and wide characters are measured as the terminal draws them, so the cursor
/// lands under the right glyph while editing.
fn wrap_with_cursor(text: &str, cursor: usize, width: usize) -> (Vec<String>, (usize, usize)) {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    let width = width.max(1);
    // Byte offset where each line starts; the first line starts at 0.
    let mut starts: Vec<usize> = vec![0];
    let mut line_start = 0usize;
    let mut column = 0usize;
    // Byte offset just past the last space on the line: a word-wrap break.
    let mut break_after: Option<usize> = None;
    for (byte, ch) in text.char_indices() {
        if ch == '\n' {
            // A line break in the text is a line break on screen.
            starts.push(byte + 1);
            line_start = byte + 1;
            column = 0;
            break_after = None;
            continue;
        }
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if column + w > width && byte > line_start {
            if ch == ' ' {
                // The space itself is the break: the next line starts after it.
                starts.push(byte + 1);
                line_start = byte + 1;
                column = 0;
                break_after = None;
                continue;
            }
            loop {
                match break_after {
                    Some(brk) if brk > line_start => {
                        // Word wrap: the next line starts after the last space.
                        starts.push(brk);
                        let tail = &text[brk..byte];
                        line_start = brk;
                        column = UnicodeWidthStr::width(tail);
                        break_after = tail.rfind(' ').map(|p| brk + p + 1);
                    }
                    _ => {
                        // The word itself is too long for a line: split it.
                        starts.push(byte);
                        line_start = byte;
                        column = 0;
                        break_after = None;
                        break;
                    }
                }
                if column + w <= width || byte <= line_start {
                    break;
                }
            }
        }
        if ch == ' ' {
            break_after = Some(byte + 1);
        }
        column += w;
    }
    let mut lines: Vec<String> = Vec::with_capacity(starts.len());
    for (i, start) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(text.len());
        lines.push(text[*start..end].to_string());
    }
    // The cursor falls on the last line that starts at or before it, at the
    // display width of what precedes it inside that line.
    let cursor = cursor.min(text.len());
    let mut position = (0usize, 0usize);
    for (i, start) in starts.iter().enumerate() {
        if *start <= cursor {
            position = (i, UnicodeWidthStr::width(&text[*start..cursor]));
        } else {
            break;
        }
    }
    if cursor >= text.len() {
        // At the very end, a line exactly full needs a cell of its own for
        // the cursor, or it is drawn past the edge and never seen.
        let last = lines.len() - 1;
        let last_width = UnicodeWidthStr::width(lines[last].as_str());
        if last_width >= width {
            lines.push(String::new());
            position = (lines.len() - 1, 0);
        } else {
            position = (last, last_width);
        }
    }
    (lines, position)
}

fn selector(
    app: &App,
    theme: &Theme,
    key: &str,
    focused: bool,
    value: String,
    note: Option<String>,
) -> Line<'static> {
    selector_labeled(theme, label(app, key), focused, value, note)
}

fn selector_labeled(
    theme: &Theme,
    label_text: String,
    focused: bool,
    value: String,
    note: Option<String>,
) -> Line<'static> {
    let name_style = if focused {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg_dim)
    };
    let value_style = if focused {
        Style::default().fg(theme.bg).bg(theme.accent)
    } else {
        Style::default().fg(theme.fg)
    };
    let mut spans = vec![
        Span::styled(label_text, name_style),
        Span::styled(
            if focused { "◂ " } else { "  " },
            Style::default().fg(theme.accent),
        ),
        Span::styled(format!(" {value} "), value_style),
        Span::styled(
            if focused { " ▸" } else { "" },
            Style::default().fg(theme.accent),
        ),
    ];
    if let Some(note) = note {
        spans.push(Span::styled(
            format!("  {note}"),
            Style::default().fg(theme.fg_dim),
        ));
    }
    Line::from(spans)
}

fn option_label(app: &App, option: &ModelOption) -> String {
    match option.name.as_str() {
        "background" => tr!(app, "genapp-background").to_string(),
        "reasoning_effort" => tr!(app, "genapp-reasoning-effort").to_string(),
        _ => option.label.clone(),
    }
}

/// The cost of the call as the card shows it: one or more lines, because the
/// sentence is long and a single line was cut off at the right edge. A figure
/// that is only a lower bound (the call asks for a shape or a quality the
/// known tariff does not cover) is said as «from», never as the price.
fn cost_lines(
    app: &App,
    theme: &Theme,
    modal: &GenerationApprovalModal,
    view: &View,
    inner: usize,
) -> Vec<Line<'static>> {
    let mut paragraphs: Vec<(String, Style)> = Vec::new();
    match &view.cost {
        Some(cost) => {
            let from = if cost.floor {
                format!("{} ", tr!(app, "genapp-cost-from"))
            } else {
                String::new()
            };
            let sign = if cost.basis == CostBasis::Estimated {
                "≈ "
            } else {
                ""
            };
            let how = match &cost.detail {
                Some(detail) => {
                    let key = if detail.count == 1 {
                        "genapp-cost-price-page-one"
                    } else {
                        "genapp-cost-price-page"
                    };
                    i18n::t(
                        &app.lang,
                        key,
                        &[
                            ("count", &detail.count),
                            ("quality", &detail.quality),
                            ("width", &detail.width),
                            ("height", &detail.height),
                        ],
                    )
                    .to_string()
                }
                None => cost.how.clone(),
            };
            let style = if cost.floor {
                // A floor is not the price: it reads as a caution, not a quote.
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.success)
                    .add_modifier(Modifier::BOLD)
            };
            paragraphs.push((format!("{from}{sign}{}  ({how})", money(cost.usd)), style));
        }
        None => {
            // The family knows this quality has no published figure: say
            // exactly what is unknown instead of a generic message.
            let unknown = view.price_page.as_ref().and_then(|price| {
                price.usd_per_image.is_none().then(|| {
                    i18n::t(
                        &app.lang,
                        "genapp-cost-price-page-unknown",
                        &[
                            ("quality", &price.quality),
                            ("width", &price.width),
                            ("height", &price.height),
                        ],
                    )
                    .to_string()
                })
            });
            if let Some(text) = unknown {
                // The closest published figure at or below the asked quality
                // is a floor the card can show as «from» — never as the price.
                let floor = view
                    .resolved
                    .as_ref()
                    .ok()
                    .and_then(|r| modal.proposal.known_floor(r));
                match floor {
                    Some(usd) => {
                        paragraphs.push((
                            format!("{} ≈ {}", tr!(app, "genapp-cost-from"), money(usd)),
                            Style::default()
                                .fg(theme.warning)
                                .add_modifier(Modifier::BOLD),
                        ));
                        paragraphs.push((text, Style::default().fg(theme.fg_dim)));
                    }
                    None => paragraphs.push((text, Style::default().fg(theme.warning))),
                }
            } else {
                let status = modal
                    .prices
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let provider_is_fal = view
                    .resolved
                    .as_ref()
                    .map(|r| r.provider == GenerationProvider::Fal)
                    .unwrap_or(false);
                let text = match (&status, provider_is_fal) {
                    (PriceStatus::Loading, true) => tr!(app, "genapp-cost-loading").to_string(),
                    (PriceStatus::Failed(why), true) => {
                        i18n::t(&app.lang, "genapp-cost-failed", &[("why", why)]).to_string()
                    }
                    (_, true) => tr!(app, "genapp-cost-unknown").to_string(),
                    (_, false) => tr!(app, "genapp-cost-not-published").to_string(),
                };
                paragraphs.push((text, Style::default().fg(theme.warning)));
            }
        }
    }
    // The label takes the first line; the rest indent under the text, so a
    // long sentence occupies several lines instead of being cut off.
    let name = Span::styled(label(app, "genapp-cost"), Style::default().fg(theme.fg_dim));
    let wrap_width = inner.saturating_sub(22).max(1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (pi, (text, style)) in paragraphs.iter().enumerate() {
        for (ci, chunk) in wrap_with_cursor(text, 0, wrap_width).0.iter().enumerate() {
            if pi == 0 && ci == 0 {
                lines.push(Line::from(vec![
                    name.clone(),
                    Span::styled(chunk.clone(), *style),
                ]));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("{}{chunk}", " ".repeat(22)),
                    *style,
                )));
            }
        }
    }
    lines
}

fn build_lines(
    app: &App,
    theme: &Theme,
    modal: &GenerationApprovalModal,
    width: u16,
) -> (Vec<Line<'static>>, Option<(u16, u16)>) {
    let view = modal.view();
    let proposal = &modal.proposal;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let dim = Style::default().fg(theme.fg_dim);
    let inner = width.saturating_sub(4) as usize;

    // What it will do, in the model's words.
    lines.push(Line::from(Span::styled(
        tr!(app, "genapp-will-do").to_string(),
        dim,
    )));
    let what = if modal.description.is_empty() {
        i18n::t(
            &app.lang,
            "genapp-no-description",
            &[("tool", &modal.tool_name)],
        )
        .to_string()
    } else {
        modal.description.clone()
    };
    for chunk in wrap_with_cursor(&what, 0, inner).0 {
        lines.push(Line::from(Span::styled(
            format!("  {chunk}"),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::default());

    // The prompt.
    let prompt_focused = modal.focus == Field::Prompt;
    lines.push(Line::from(Span::styled(
        tr!(app, "genapp-prompt").to_string(),
        if prompt_focused {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            dim
        },
    )));
    let (wrapped, (cursor_row, cursor_col)) = wrap_with_cursor(
        &proposal.prompt,
        modal.prompt_cursor,
        inner.saturating_sub(2),
    );
    let prompt_top = lines.len();
    for text in &wrapped {
        lines.push(Line::from(vec![
            Span::styled(
                if prompt_focused { "▌ " } else { "│ " },
                Style::default().fg(theme.accent),
            ),
            Span::styled(text.clone(), Style::default().fg(theme.fg)),
        ]));
    }
    lines.push(Line::default());

    // The choices.
    let resolved = view.resolved.as_ref();
    let model_label = view
        .choices
        .iter()
        .find(|c| c.value.eq_ignore_ascii_case(&proposal.model))
        .map(|c| c.label.clone())
        .unwrap_or_else(|| proposal.model.clone());
    let provider_note = resolved
        .ok()
        .map(|r| format!("{} · {}", r.provider.as_str(), r.endpoint));
    // The three slots, as the approved mock draws them: "1 Ember · cost".
    let tiers = modal.tiers.tiers_for_kind(proposal.kind);
    if !tiers.is_empty() {
        let active = modal.active_tier();
        let mut spans = vec![Span::styled(label(app, "genapp-slot"), dim)];
        for (index, tier) in tiers.iter().enumerate() {
            let style = if Some(index) == active {
                Style::default()
                    .fg(theme.bg)
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg_dim)
            };
            spans.push(Span::styled(
                format!(" {} {} ", index + 1, tier.display_label()),
                style,
            ));
            spans.push(Span::raw(" "));
        }
        lines.push(Line::from(spans));
    }
    let model_row = lines.len();
    lines.push(selector(
        app,
        theme,
        "genapp-model",
        modal.focus == Field::Model,
        model_label,
        provider_note,
    ));
    let mut field_rows: Vec<(Field, usize)> = vec![(Field::Model, model_row)];
    let default_word = tr!(app, "genapp-default").to_string();
    let effort_key = if proposal.kind == GenerationKind::Image {
        "genapp-quality"
    } else {
        "genapp-resolution"
    };
    if modal.fields().contains(&Field::Effort) {
        let shown = proposal.effort.clone().unwrap_or_else(|| {
            let tier_default = resolved.ok().and_then(|r| r.default_effort.clone());
            match tier_default {
                Some(d) => format!("{default_word} ({d})"),
                None => default_word.clone(),
            }
        });
        field_rows.push((Field::Effort, lines.len()));
        lines.push(selector(
            app,
            theme,
            effort_key,
            modal.focus == Field::Effort,
            shown,
            None,
        ));
    }
    if modal.fields().contains(&Field::Aspect) {
        let shown = proposal
            .aspect_ratio
            .clone()
            .unwrap_or_else(|| default_word.clone());
        field_rows.push((Field::Aspect, lines.len()));
        lines.push(selector(
            app,
            theme,
            "genapp-aspect",
            modal.focus == Field::Aspect,
            shown,
            None,
        ));
    }
    if modal.fields().contains(&Field::Duration) {
        let shown = proposal
            .duration_secs
            .map(|d| format!("{d} s"))
            .unwrap_or_else(|| default_word.clone());
        field_rows.push((Field::Duration, lines.len()));
        lines.push(selector(
            app,
            theme,
            "genapp-duration",
            modal.focus == Field::Duration,
            shown,
            None,
        ));
    }
    if proposal.kind == GenerationKind::Image {
        field_rows.push((Field::Count, lines.len()));
        lines.push(selector(
            app,
            theme,
            "genapp-count",
            modal.focus == Field::Count,
            proposal.count.to_string(),
            None,
        ));
    }
    // The model's own switches (thinking, prompt expansion, audio…).
    let on_off = |on: bool| {
        i18n::t_simple(&app.lang, if on { "genapp-on" } else { "genapp-off" }).to_string()
    };
    for (index, option) in view.options.iter().enumerate() {
        let shown = match proposal.option_setting(&option.name) {
            Some(serde_json::Value::Bool(on)) => on_off(*on),
            Some(serde_json::Value::String(choice)) => choice.clone(),
            Some(other) => other.to_string(),
            None => match option.default.as_deref() {
                Some("true") => format!("{default_word} ({})", on_off(true)),
                Some("false") => format!("{default_word} ({})", on_off(false)),
                Some(other) => format!("{default_word} ({other})"),
                None => default_word.clone(),
            },
        };
        lines.push(selector_labeled(
            theme,
            format!("{:<20}", option_label(app, option)),
            modal.focus == Field::Option(index),
            shown,
            None,
        ));
    }

    // Where the file goes.
    let file_focused = modal.focus == Field::File;
    let file_row = lines.len();
    lines.push(Line::from(vec![
        Span::styled(
            label(app, "genapp-file"),
            if file_focused {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                dim
            },
        ),
        Span::styled(
            proposal.output_path.clone(),
            if file_focused {
                Style::default()
                    .fg(theme.fg)
                    .add_modifier(Modifier::UNDERLINED)
            } else {
                Style::default().fg(theme.fg)
            },
        ),
    ]));

    // The material the model attached (read-only here): the slots and the
    // file-valued switches. The card shows the path, never the bytes — the
    // tool inlines a local file only when it runs, after this approval.
    let mut material: Vec<String> = proposal
        .inputs
        .iter()
        .map(|(slot, values)| format!("{}: {}", slot_name(*slot), values.join(", ")))
        .collect();
    if let Some(options) = proposal
        .extras
        .get("model_options")
        .and_then(serde_json::Value::as_object)
    {
        for (name, value) in options {
            if !name.ends_with("_url") && !name.ends_with("_urls") {
                continue;
            }
            let shown = match value {
                serde_json::Value::String(one) => one.clone(),
                serde_json::Value::Array(items) => items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => continue,
            };
            if !shown.trim().is_empty() {
                material.push(format!("{name}: {shown}"));
            }
        }
    }
    if !material.is_empty() {
        lines.push(Line::from(vec![
            Span::styled(label(app, "genapp-material"), dim),
            Span::styled(material.join(" · "), Style::default().fg(theme.fg)),
        ]));
    }
    lines.push(Line::default());

    for warning in &view.warnings {
        lines.push(Line::from(Span::styled(
            format!("⚠ {warning}"),
            Style::default().fg(theme.warning),
        )));
    }
    // An input the chosen endpoint has no field for would be dropped and
    // paid for all the same: say so here, before the person approves.
    if let Ok(resolved) = &view.resolved {
        for (slot, count) in
            blazer_common::generation::fal_input::dropped_slots(&resolved.endpoint, &proposal.inputs)
        {
            let text = i18n::t(
                &app.lang,
                "genapp-material-dropped",
                &[
                    ("model", &resolved.display_name),
                    ("slot", &blazer_common::generation::proposal::slot_arg_name(slot)),
                    ("count", &count),
                ],
            )
            .to_string();
            for chunk in wrap_with_cursor(&text, 0, inner).0 {
                lines.push(Line::from(Span::styled(
                    format!("⚠ {chunk}"),
                    Style::default().fg(theme.warning),
                )));
            }
        }
    }
    if let Err(reason) = &view.resolved {
        lines.push(Line::from(Span::styled(
            i18n::t(&app.lang, "genapp-cannot", &[("reason", reason)]).to_string(),
            Style::default().fg(theme.error),
        )));
    }
    if let Some(error) = &modal.error {
        lines.push(Line::from(Span::styled(
            i18n::t(&app.lang, "genapp-cannot", &[("reason", error)]).to_string(),
            Style::default().fg(theme.error),
        )));
    }
    lines.extend(cost_lines(app, theme, modal, &view, inner));
    lines.push(Line::from(Span::styled(
        tr!(app, "genapp-always-asks").to_string(),
        dim,
    )));
    // Where the provider cannot take a cancellation, saying nothing here would
    // promise a stop that does not exist: the generation keeps running and is
    // billed in full.
    if matches!(&view.resolved, Ok(resolved) if !resolved.provider.can_cancel()) {
        lines.push(Line::from(Span::styled(
            tr!(app, "genapp-cannot-stop").to_string(),
            Style::default().fg(theme.warning),
        )));
    }

    // Where the terminal cursor goes, relative to the lines above.
    let cursor = match modal.focus {
        Field::Prompt => Some(((cursor_row + prompt_top) as u16, (cursor_col + 2) as u16)),
        Field::File => Some((
            file_row as u16,
            (20 + modal.file_cursor.min(proposal.output_path.len())) as u16,
        )),
        _ => {
            let _ = &field_rows;
            None
        }
    };
    (lines, cursor)
}

fn slot_name(slot: GenerationSlot) -> &'static str {
    match slot {
        GenerationSlot::Src => "image",
        GenerationSlot::RefImg => "references",
        GenerationSlot::Start => "first frame",
        GenerationSlot::End => "last frame",
        GenerationSlot::RefVid => "reference videos",
        GenerationSlot::RefAud => "reference audio",
        GenerationSlot::Lipsync => "lip-sync audio",
        GenerationSlot::Continue => "continue from",
        GenerationSlot::Video => "video",
        _ => "input",
    }
}

pub fn render_generation_approval_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    if let Some(AppModal::GenerationApproval(m)) = app.modal.as_mut() {
        m.ensure_typical();
    }
    let modal = match app.modal.as_ref() {
        Some(AppModal::GenerationApproval(m)) => m.clone(),
        _ => return,
    };
    let outer = centered_rect(86, 90, f.area());
    let (lines, cursor) = build_lines(app, theme, &modal, outer.width);
    let area = super::modals::shrink_to_content(outer, lines.len() as u16);
    app.modal_rendered_area = Some(area);
    f.render_widget(Clear, area);
    // The operation named in the person's language (the gen-op-* keys the
    // tiers modal uses too), not the Spanish-only label the tool result reads.
    // It is the operation that will really run: a call whose inferred
    // operation would drop an input titles the one it moved to.
    let operation = modal
        .view()
        .resolved
        .ok()
        .map(|r| r.operation)
        .unwrap_or(modal.proposal.operation);
    let op = i18n::t_simple(
        &app.lang,
        super::app_generation_tiers_modal::operation_key(operation),
    )
    .to_string();
    let title = match modal.proposal.kind {
        GenerationKind::Image => {
            i18n::t(&app.lang, "genapp-title-image", &[("operation", &op)]).to_string()
        }
        GenerationKind::Video => {
            i18n::t(&app.lang, "genapp-title-video", &[("operation", &op)]).to_string()
        }
    };
    let enter = tr!(app, "genapp-key-generate").to_string();
    let esc = tr!(app, "genapp-key-cancel").to_string();
    let tab = tr!(app, "genapp-key-next").to_string();
    let back = tr!(app, "genapp-key-prev").to_string();
    let arrows = tr!(app, "genapp-key-change").to_string();
    let slots = tr!(app, "genapp-key-slot").to_string();
    let block = hints::picker_block(
        title,
        &[
            ("Enter", enter.as_str()),
            ("Esc", esc.as_str()),
            // Tab and ↓ move one way, Shift+Tab and ↑ the other: the card was
            // the only one with a BackTab that said nothing about it.
            ("Tab/↓", tab.as_str()),
            ("Shift+Tab/↑", back.as_str()),
            ("←→", arrows.as_str()),
            ("1-3", slots.as_str()),
        ],
        area.width,
        theme,
    );
    f.render_widget(Paragraph::new(lines).block(block), area);
    if let Some((row, column)) = cursor {
        let x = area.x + 1 + column;
        let y = area.y + 1 + row;
        if y < area.y + area.height.saturating_sub(1) && x < area.x + area.width.saturating_sub(1) {
            f.set_cursor_position((x, y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};
    use serde_json::json;

    fn call() -> serde_json::Value {
        json!({
            "prompt": "Minimal vector logo of a phoenix",
            "output_path": "assets/phoenix.png",
            "model": "ember",
            "description": "Logo for the Fénix Deck project",
        })
    }

    fn modal() -> GenerationApprovalModal {
        GenerationApprovalModal::new(
            "t1".into(),
            "s1".into(),
            "generate_image",
            &call(),
            GenerationTiersConfig::default(),
        )
        .unwrap()
    }

    fn app_with(modal: GenerationApprovalModal) -> App {
        let mut app = App::default();
        app.modal = Some(AppModal::GenerationApproval(modal));
        app
    }

    fn open(app: &App) -> &GenerationApprovalModal {
        match app.modal.as_ref() {
            Some(AppModal::GenerationApproval(m)) => m,
            _ => panic!("the card is not open"),
        }
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle_generation_approval_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// The run loop gives the card the keyboard through the prompt guard
    /// before its keys are dispatched; a test that presses keys directly has
    /// to do the same, or Enter correctly approves nothing.
    fn arm_card(app: &mut App) {
        let id = app.pending_prompt_id();
        let now = std::time::Instant::now();
        app.prompt_guard.observe(id.as_deref(), now);
        app.prompt_guard.force_arm();
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    #[test]
    fn the_card_opens_on_the_prompt_with_the_models_own_words() {
        let m = modal();
        assert_eq!(m.focus, Field::Prompt);
        assert_eq!(m.description, "Logo for the Fénix Deck project");
    }

    #[test]
    fn typing_edits_the_prompt_and_the_edit_is_what_gets_approved() {
        let mut app = app_with(modal());
        type_text(&mut app, " on charcoal");
        let args = open(&app).approved_args().unwrap();
        assert_eq!(
            args["prompt"],
            "Minimal vector logo of a phoenix on charcoal"
        );
        assert_eq!(
            args["output_path"], "assets/phoenix.png",
            "what was not touched is intact"
        );
    }

    #[test]
    fn ctrl_backspace_deletes_a_word_and_backspace_a_letter() {
        let mut app = app_with(modal());
        app.handle_generation_approval_key(KeyEvent::new(
            KeyCode::Backspace,
            KeyModifiers::CONTROL,
        ));
        assert_eq!(open(&app).proposal.prompt, "Minimal vector logo of a ");
        press(&mut app, KeyCode::Backspace);
        assert_eq!(open(&app).proposal.prompt, "Minimal vector logo of a");
    }

    #[test]
    fn tab_walks_the_fields_that_exist_for_this_model() {
        let mut app = app_with(modal());
        let fields = open(&app).fields();
        assert_eq!(fields.first(), Some(&Field::Prompt));
        assert_eq!(fields.last(), Some(&Field::File));
        assert!(fields.contains(&Field::Model) && fields.contains(&Field::Count));
        for _ in 0..fields.len() {
            press(&mut app, KeyCode::Tab);
        }
        assert_eq!(open(&app).focus, Field::Prompt, "a full lap comes back");
    }

    #[test]
    fn the_arrows_change_the_model_and_drop_settings_the_new_one_lacks() {
        let mut m = modal();
        m.proposal.model = "sunburst".into();
        m.proposal.effort = Some("high".into());
        assert!(
            m.fields().contains(&Field::Effort),
            "GPT Image 2.5 has a quality setting"
        );
        m.focus = Field::Model;
        let mut app = app_with(m);
        // Walk until the model has no quality setting (Muse).
        for _ in 0..12 {
            press(&mut app, KeyCode::Right);
            if open(&app).proposal.model.eq_ignore_ascii_case("muse")
                || open(&app).proposal.model.eq_ignore_ascii_case("ember")
            {
                break;
            }
        }
        let m = open(&app);
        let resolved = m.proposal.resolve(&m.tiers, &m.catalog).unwrap();
        if m.proposal.option_values(&resolved).efforts.is_empty() {
            assert_eq!(
                m.proposal.effort, None,
                "Muse takes no quality setting, so the old one is dropped"
            );
        }
    }

    #[test]
    fn the_effort_cycle_starts_at_the_models_default() {
        let mut m = modal();
        m.proposal.model = "sunburst".into();
        m.focus = Field::Effort;
        assert_eq!(m.proposal.effort, None);
        m.cycle_effort(1);
        assert!(m.proposal.effort.is_some());
        m.cycle_effort(-1);
        assert_eq!(m.proposal.effort, None, "back to default");
    }

    #[test]
    fn a_digit_picks_the_slot_outside_the_text_fields_and_types_inside_them() {
        let mut app = app_with(modal());
        // On the prompt, a 3 is text.
        press(&mut app, KeyCode::Char('3'));
        assert!(open(&app).proposal.prompt.ends_with('3'));
        // On the model row, it chooses the third slot.
        press(&mut app, KeyCode::Tab);
        assert_eq!(open(&app).focus, Field::Model);
        press(&mut app, KeyCode::Char('3'));
        let m = open(&app);
        assert_eq!(m.active_tier(), Some(2), "{}", m.proposal.model);
        assert!(m.proposal.model.eq_ignore_ascii_case("blaze"));
    }

    #[test]
    fn alt_digit_picks_the_slot_even_from_the_prompt() {
        let mut app = app_with(modal());
        app.handle_generation_approval_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT));
        let m = open(&app);
        assert_eq!(m.active_tier(), Some(1));
        assert_eq!(
            m.proposal.prompt, "Minimal vector logo of a phoenix",
            "nothing typed"
        );
    }

    #[test]
    fn the_card_draws_the_three_slots_with_the_active_one_marked() {
        let mut m = modal();
        m.pick_tier(1);
        let screen = draw(&mut app_with(m), 120, 44);
        assert!(
            screen.contains("1 Ember") && screen.contains("2 Bolt") && screen.contains("3 Blaze"),
            "{screen}"
        );
    }

    fn video_call() -> serde_json::Value {
        json!({
            "prompt": "a paper boat on a puddle",
            "output_path": "output/boat.mp4",
            "model": "wan",
            "duration": 5,
            "description": "Test clip",
        })
    }

    // «Hay muchas opciones, por ejemplo en Wan el thinking del propio modelo»:
    // the model's own switches are on the card, and what is chosen is what runs.
    #[test]
    fn a_models_own_switches_are_on_the_card_and_travel_with_the_approved_call() {
        let mut m = GenerationApprovalModal::new(
            "t".into(),
            "s".into(),
            "generate_video",
            &video_call(),
            GenerationTiersConfig::default(),
        )
        .unwrap();
        let fields = m.fields();
        let thinking = fields
            .iter()
            .copied()
            .find(
                |f| matches!(f, Field::Option(i) if m.view().options[*i].name == "enable_thinking"),
            )
            .expect("Wan's thinking switch is offered");
        let Field::Option(index) = thinking else {
            unreachable!()
        };
        let screen = draw(&mut app_with(m.clone()), 120, 50);
        assert!(screen.contains("Thinking"), "{screen}");
        m.cycle_option(index, 1);
        assert_eq!(
            m.proposal.option_setting("enable_thinking"),
            Some(&json!(true)),
            "default → on"
        );
        m.cycle_option(index, 1);
        assert_eq!(
            m.proposal.option_setting("enable_thinking"),
            Some(&json!(false)),
            "on → off"
        );
        m.cycle_option(index, 1);
        assert_eq!(
            m.proposal.option_setting("enable_thinking"),
            None,
            "off → back to the model's default"
        );
        m.cycle_option(index, 1);
        let args = m.approved_args().unwrap();
        assert_eq!(args["model_options"]["enable_thinking"], true);
    }

    #[test]
    fn switching_to_a_model_without_the_switch_forgets_it() {
        let mut m = GenerationApprovalModal::new(
            "t".into(),
            "s".into(),
            "generate_video",
            &video_call(),
            GenerationTiersConfig::default(),
        )
        .unwrap();
        m.proposal
            .set_option_setting("enable_thinking", Some(json!(true)));
        m.proposal.model = "fal-ai/ltx-video".to_string();
        m.normalise_after_model_change();
        assert_eq!(m.proposal.option_setting("enable_thinking"), None);
        assert!(m.approved_args().unwrap().get("model_options").is_none());
    }

    #[test]
    fn the_count_stays_between_one_and_four() {
        let mut m = modal();
        for _ in 0..10 {
            m.cycle_count(1);
        }
        assert_eq!(m.proposal.count, 4);
        for _ in 0..10 {
            m.cycle_count(-1);
        }
        assert_eq!(m.proposal.count, 1);
    }

    #[test]
    fn an_empty_prompt_or_file_cannot_be_approved() {
        let mut m = modal();
        m.proposal.prompt = "   ".into();
        assert!(m.approved_args().is_err());
        let mut m = modal();
        m.proposal.output_path.clear();
        assert!(m.approved_args().is_err());
    }

    #[test]
    fn pasted_text_lands_in_the_focused_field_without_line_breaks() {
        let mut app = app_with(modal());
        assert!(app.generation_approval_paste("with\nline breaks"));
        assert!(open(&app).proposal.prompt.ends_with("with line breaks"));
    }

    #[test]
    fn enter_sends_the_edited_call_to_the_agent_and_closes_the_card() {
        let mut app = App::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sid = app.active_session_id.clone().unwrap();
        app.sessions.get_mut(&sid).unwrap().agent_host_tx = Some(tx);
        let m = GenerationApprovalModal::new(
            "tool-9".into(),
            sid,
            "generate_image",
            &call(),
            GenerationTiersConfig::default(),
        )
        .unwrap();
        app.modal = Some(AppModal::GenerationApproval(m));
        type_text(&mut app, "!");
        arm_card(&mut app);
        press(&mut app, KeyCode::Enter);
        assert!(app.modal.is_none());
        match rx.try_recv().expect("a message to the agent") {
            HostMessage::ApproveToolWithPayload { tool_id, payload } => {
                assert_eq!(tool_id, "tool-9");
                assert_eq!(payload["prompt"], "Minimal vector logo of a phoenix!");
            }
            other => panic!("expected an approval with the edited call, got {other:?}"),
        }
    }

    #[test]
    fn escape_rejects_the_generation() {
        let mut app = App::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sid = app.active_session_id.clone().unwrap();
        app.sessions.get_mut(&sid).unwrap().agent_host_tx = Some(tx);
        let m = GenerationApprovalModal::new(
            "tool-9".into(),
            sid,
            "generate_image",
            &call(),
            GenerationTiersConfig::default(),
        )
        .unwrap();
        app.modal = Some(AppModal::GenerationApproval(m));
        press(&mut app, KeyCode::Esc);
        assert!(app.modal.is_none());
        assert!(matches!(rx.try_recv(), Ok(HostMessage::RejectTool { .. })));
    }

    #[test]
    fn enter_on_an_empty_prompt_keeps_the_card_open_and_says_why() {
        let mut m = modal();
        m.proposal.prompt.clear();
        m.prompt_cursor = 0;
        let mut app = app_with(m);
        arm_card(&mut app);
        press(&mut app, KeyCode::Enter);
        let m = open(&app);
        assert!(
            m.error.as_deref().unwrap_or("").contains("prompt"),
            "{:?}",
            m.error
        );
    }

    #[test]
    fn long_text_wraps_and_the_cursor_follows() {
        let (lines, (row, col)) = wrap_with_cursor("abcdefghij", 7, 4);
        assert_eq!(lines, vec!["abcd", "efgh", "ij"]);
        assert_eq!((row, col), (1, 3));
        let (lines, pos) = wrap_with_cursor("abcd", 4, 4);
        assert_eq!(lines.len(), 2, "a full line puts the cursor on a fresh one");
        assert_eq!(pos, (1, 0));
    }

    #[test]
    fn the_prompt_wraps_at_word_boundaries_and_splits_only_a_word_too_long() {
        // Words stay whole; the break falls on the space.
        let (lines, _) = wrap_with_cursor("one two three four", 0, 11);
        assert_eq!(lines, vec!["one two ", "three four"], "{lines:?}");
        // A word that cannot fit a line whole is split, and only that one.
        let (lines, _) = wrap_with_cursor("aa bbbbbbbb cc", 0, 5);
        assert_eq!(lines, vec!["aa ", "bbbbb", "bbb ", "cc"], "{lines:?}");
        // The cursor follows its word down to the next line.
        let text = "one two three";
        let cursor = text.find("three").unwrap();
        let (lines, (row, col)) = wrap_with_cursor(text, cursor, 7);
        assert_eq!(lines, vec!["one two ", "three"], "{lines:?}");
        assert_eq!((row, col), (1, 0), "the cursor starts the word's line");
        let (lines, (row, col)) = wrap_with_cursor(text, cursor + 2, 7);
        assert_eq!((row, col), (1, 2), "{lines:?}");
    }

    #[test]
    fn the_wrap_measures_accents_emoji_and_wide_characters_as_the_terminal_does() {
        use unicode_width::UnicodeWidthStr;
        // «é» is one cell, an emoji two, a CJK ideograph two.
        let text = "café 🎉 x";
        let cursor = text.find('🎉').unwrap();
        // Width 7: «café » (5 cells) and the emoji (2) fit on one line.
        let (lines, (row, col)) = wrap_with_cursor(text, cursor, 7);
        assert_eq!(lines, vec!["café 🎉 ", "x"], "{lines:?}");
        assert_eq!((row, col), (0, 5));
        // Width 6: the emoji no longer fits and moves whole to the next line.
        let (lines, (row, col)) = wrap_with_cursor(text, cursor, 6);
        assert_eq!(lines, vec!["café ", "🎉 x"], "{lines:?}");
        assert_eq!((row, col), (1, 0), "the cursor follows the emoji down");
        // A wide character never lands half-drawn on a line edge.
        let (lines, _) = wrap_with_cursor("ab世紀cd", 0, 4);
        assert!(
            lines.iter().all(|l| UnicodeWidthStr::width(l.as_str()) <= 4),
            "{lines:?}"
        );
        assert_eq!(lines, vec!["ab世", "紀cd"], "{lines:?}");
    }

    fn draw(app: &mut App, w: u16, h: u16) -> String {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal
            .draw(|f| render_generation_approval_modal(f, app, &theme))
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
    fn the_card_says_what_it_will_do_shows_the_prompt_and_asks_with_a_legend() {
        let mut app = app_with(modal());
        let screen = draw(&mut app, 110, 40);
        assert!(
            screen.contains("Logo for the Fénix Deck project"),
            "the model's own sentence: {screen}"
        );
        assert!(
            screen.contains("Minimal vector logo of a phoenix"),
            "{screen}"
        );
        assert!(screen.contains("assets/phoenix.png"), "{screen}");
        assert!(
            screen.contains("Enter") && screen.contains("Esc"),
            "legend: {screen}"
        );
        assert!(
            screen.contains("Muse"),
            "the tier shows the model behind it: {screen}"
        );
    }

    #[test]
    fn a_call_that_names_no_description_still_says_which_tool_is_asking() {
        let mut args = call();
        args.as_object_mut().unwrap().remove("description");
        let m = GenerationApprovalModal::new(
            "t".into(),
            "s".into(),
            "generate_image",
            &args,
            GenerationTiersConfig::default(),
        )
        .unwrap();
        let screen = draw(&mut app_with(m), 110, 40);
        assert!(screen.contains("generate_image"), "{screen}");
    }

    #[test]
    fn the_card_is_all_spanish_including_the_background_and_the_price_sentence() {
        let _guard = blazer_common::generation::pricing::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pricing::forget_fal_prices();
        let rate = pricing::parse_fal_pricing(&json!({"prices": [
            {"endpoint_id": "openai/gpt-image-2.6/flare/text-to-image", "unit_price": 1.0, "unit": "units"}
        ]}));
        pricing::seed_fal_prices_for_tests(&rate);
        let mut args = call();
        args["model"] = json!("flare");
        let m = GenerationApprovalModal::new(
            "t".into(),
            "s".into(),
            "generate_image",
            &args,
            GenerationTiersConfig::default(),
        )
        .unwrap();
        let mut app = app_with(m);
        app.lang = i18n::lang_es();
        let screen = draw(&mut app, 120, 50);
        pricing::forget_fal_prices();
        assert!(
            screen.contains("Fondo"),
            "background is translated: {screen}"
        );
        assert!(
            !screen.contains("Background"),
            "no English label is left: {screen}"
        );
        assert!(
            screen.contains("Esfuerzo de razonamiento"),
            "the new 2.6 switch is translated too: {screen}"
        );
        // The price sentence is Spanish and comes from the .ftl. It occupies
        // two lines now (encargo 274: it was cut off at the right edge), so
        // each half is asserted where it lands.
        assert!(
            screen.contains("1 imagen en calidad high")
                && screen.contains("según la página de precios de"),
            "the price sentence is Spanish and comes from the .ftl: {screen}"
        );
        assert!(
            screen.contains("fal — imágenes más grandes"),
            "the sentence continues on the next line: {screen}"
        );
        for english in ["image at", "per fal's price page", "bigger images"] {
            assert!(!screen.contains(english), "{english} leaked: {screen}");
        }
    }

    #[test]
    fn the_cost_line_shows_a_forecast_once_fals_rate_is_known() {
        let _guard = blazer_common::generation::pricing::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pricing::forget_fal_prices();
        let m = modal();
        let resolved = m.proposal.resolve(&m.tiers, &m.catalog).unwrap();
        let rate = pricing::parse_fal_pricing(&json!({"prices": [
            {"endpoint_id": resolved.endpoint, "unit_price": 0.011, "unit": "image"}
        ]}));
        pricing::seed_fal_prices_for_tests(&rate);
        let screen = draw(&mut app_with(m), 110, 40);
        pricing::forget_fal_prices();
        assert!(screen.contains("$0.011"), "{screen}");
        assert!(
            screen.contains('≈'),
            "a forecast is marked as one: {screen}"
        );
    }

    /// One canned HTTP answer on a local port, for the price list.
    fn pretend_fal_pricing(body: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/v1/models/pricing",
            listener.local_addr().unwrap()
        );
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        url
    }

    // The whole path the screen takes: open the card, fetch fal's list in the
    // background (as fal really words it: «images», plural), draw the forecast.
    #[tokio::test(flavor = "multi_thread")]
    async fn opening_the_card_fetches_the_rate_and_shows_the_forecast() {
        let _guard = blazer_common::generation::pricing::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pricing::forget_fal_prices();
        let url = pretend_fal_pricing(
            r#"{"prices":[{"endpoint_id":"meta/muse-image-2","unit_price":0.01,"unit":"images","currency":"USD"}],"next_cursor":null,"has_more":false}"#,
        );
        std::env::set_var("BLAZER_FAL_PRICING_URL", &url);
        std::env::set_var("FAL_KEY", "test-key-not-real");
        let mut args = call();
        args["model"] = json!("muse"); // by name, so the user's own slot settings do not matter here
        let card =
            GenerationApprovalModal::open("t".into(), "s".into(), "generate_image", &args).unwrap();
        for _ in 0..100 {
            if *card.prices.lock().unwrap() != PriceStatus::Loading {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        std::env::remove_var("BLAZER_FAL_PRICING_URL");
        std::env::remove_var("FAL_KEY");
        assert_eq!(*card.prices.lock().unwrap(), PriceStatus::Ready);
        let screen = draw(&mut app_with(card), 110, 44);
        pricing::forget_fal_prices();
        assert!(
            screen.contains("$0.0100") || screen.contains("$0.010"),
            "{screen}"
        );
        assert!(
            !screen.contains("desconocido") && !screen.contains("unknown"),
            "{screen}"
        );
    }

    // A rate that cannot become a forecast (per megapixel, no size known) is not
    // the end of it: fal's own estimate of a typical call stands in, labelled.
    #[tokio::test(flavor = "multi_thread")]
    async fn when_the_rate_gives_no_forecast_fals_average_call_is_used_and_labelled() {
        let _guard = blazer_common::generation::pricing::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pricing::forget_fal_prices();
        let rates = pretend_fal_pricing(
            r#"{"prices":[{"endpoint_id":"meta/muse-image-2","unit_price":0.02,"unit":"megapixels","currency":"USD"}]}"#,
        );
        let average = pretend_fal_pricing(
            r#"{"estimate_type":"historical_api_price","total_cost":0.0412,"currency":"USD"}"#,
        );
        std::env::set_var("BLAZER_FAL_PRICING_URL", &rates);
        std::env::set_var("BLAZER_FAL_ESTIMATE_URL", &average);
        std::env::set_var("FAL_KEY", "test-key-not-real");
        let mut args = call();
        args["model"] = json!("muse");
        let mut card =
            GenerationApprovalModal::open("t".into(), "s".into(), "generate_image", &args).unwrap();
        for _ in 0..100 {
            card.ensure_typical();
            if !card.typical.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        std::env::remove_var("BLAZER_FAL_PRICING_URL");
        std::env::remove_var("BLAZER_FAL_ESTIMATE_URL");
        std::env::remove_var("FAL_KEY");
        let screen = draw(&mut app_with(card), 120, 44);
        pricing::forget_fal_prices();
        assert!(screen.contains("$0.0412"), "{screen}");
        assert!(
            screen.contains('≈') && screen.contains("average"),
            "labelled as an average: {screen}"
        );
    }

    #[test]
    fn without_a_rate_the_cost_says_so_instead_of_showing_zero() {
        let _guard = blazer_common::generation::pricing::TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pricing::forget_fal_prices();
        let m = modal();
        *m.prices.lock().unwrap() = PriceStatus::Failed("fal pricing answered 401".into());
        let screen = draw(&mut app_with(m), 110, 40);
        assert!(!screen.contains("$0.00"), "{screen}");
        assert!(screen.contains("401"), "{screen}");
    }

    /// Going back a field worked with Shift+Tab and with ↑, and the card — the
    /// only modal with an explicit BackTab — said nothing about it.
    #[test]
    fn the_legend_names_going_back_a_field() {
        for (lang, expected) in [
            (crate::tui::i18n::lang_es(), "campo anterior"),
            (crate::tui::i18n::lang_en(), "previous field"),
        ] {
            let mut app = app_with(modal());
            app.lang = lang.clone();
            let screen = draw(&mut app, 120, 44);
            assert!(
                screen.contains("Shift+Tab/↑") && screen.contains(expected),
                "{lang}: the card legend must name {expected:?}:\n{screen}"
            );
        }
    }

    /// The card owns every key while it is open, but not this one: Ctrl+L is
    /// how the person fixes a card whose own drawing went out of step, and the
    /// card swallowed it.
    #[test]
    fn the_generation_card_leaves_the_repaint_chord_alone() {
        let mut app = app_with(modal());
        let consumed = app.handle_generation_approval_key(KeyEvent::new(
            KeyCode::Char('l'),
            KeyModifiers::CONTROL,
        ));
        assert!(!consumed, "the repaint chord has to reach the run loop");
        assert_eq!(open(&app).focus, Field::Prompt, "and stay where it was");
    }

    /// Encargo 275: the click that takes the person back to the terminal used
    /// to close this card through the generic «click outside means Esc» path,
    /// which has no branch for it — the card disappeared without an answer and
    /// the paid call was left in front of the plain permission window. A click
    /// outside must not close this card nor answer for the person.
    #[test]
    fn a_click_outside_the_card_does_not_close_it() {
        let mut app = app_with(modal());
        app.modal_rendered_area = Some(ratatui::layout::Rect::new(10, 5, 60, 30));
        app.handle_click(2, 2);
        assert!(
            matches!(app.modal, Some(AppModal::GenerationApproval(_))),
            "a click outside must leave the card open"
        );
    }

    /// Encargo 275 (6): a card that appears while the person is typing must
    /// not be approved by the Enter that was meant for the message — the same
    /// guard `note_key_for_prompt_guard` gives the plain prompt.
    #[test]
    fn an_enter_meant_for_the_chat_does_not_approve_a_card_that_just_appeared() {
        use std::time::{Duration, Instant};
        let mut app = App::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sid = app.active_session_id.clone().unwrap();
        app.sessions.get_mut(&sid).unwrap().agent_host_tx = Some(tx);
        // The person is typing a message: keys land before the card exists.
        let t0 = Instant::now();
        app.note_key_for_prompt_guard(t0);
        // The card appears mid-sentence.
        let m = GenerationApprovalModal::new(
            "tool-9".into(),
            sid,
            "generate_image",
            &call(),
            GenerationTiersConfig::default(),
        )
        .unwrap();
        app.modal = Some(AppModal::GenerationApproval(m));
        // The frame tick sees it inside the quiet window: not armed yet.
        let id = app.pending_prompt_id();
        app.prompt_guard
            .observe(id.as_deref(), t0 + Duration::from_millis(300));
        // The Enter that was meant for the chat.
        app.note_key_for_prompt_guard(t0 + Duration::from_millis(400));
        press(&mut app, KeyCode::Enter);
        assert!(
            matches!(app.modal, Some(AppModal::GenerationApproval(_))),
            "the card is still open, unanswered"
        );
        assert!(
            rx.try_recv().is_err(),
            "nothing was approved with an Enter meant for the message"
        );
    }
}
