//! `/generacion`: the TUI's generation tiers (Ember, Bolt, Blaze for image
//! and for video), each a model and a default effort.
//!
//! The efforts offered are the ones the chosen model accepts (read from its
//! bundled fal schema): Flare offers quality levels, Muse offers none, a
//! video model offers its resolutions. Saving writes `~/.blazer/generation.json`;
//! a conversation already running hears about the change as a note on its
//! next turn (see `Agent::note_generation_tier_changes`).

use super::app_selector_inbox::SelectorOutcome;
use super::i18n;
use super::modals::hints;
use super::modals::{centered_rect, AppModal};
use super::theme::Theme;
use super::App;
use blazer_common::generation::{
    tier_options, GenerationCatalog, GenerationKind, GenerationProvider, GenerationTierConfig,
    GenerationTiersConfig,
};
use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Modifier, Style},
    widgets::{Clear, Paragraph},
    Frame,
};

/// The first entry of every effort list: the value that means "no effort".
/// It is an internal token, compared by identity; what the reader sees for it
/// is the `generation-no-effort` label.
const NO_EFFORT: &str = "(ninguno)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TierColumn {
    Model,
    Effort,
}

#[derive(Clone, Debug)]
pub struct GenerationTiersModal {
    pub tiers: GenerationTiersConfig,
    /// 0..3 image tiers, 3..6 video tiers.
    pub selected: usize,
    pub column: TierColumn,
    /// Free text being typed as the model (a fal endpoint or
    /// `openrouter:<model>`), committed on Enter or when leaving the row.
    pub typing: Option<String>,
    pub error: Option<String>,
    /// A fal id being typed to add the model to `generation-models.json`.
    /// `Some("")` is the empty box, opened with `+`.
    pub import: Option<String>,
    /// The id has been sent and its schemas are being downloaded.
    pub importing: bool,
    /// What the last add did, said under the tiers.
    pub note: Option<String>,
    /// The provider models the person can pick, each with the kind it paints
    /// or films (lote 195): `openrouter:<model>` ids, resolved from what the
    /// provider declares. An image row offers the image ones and a video row
    /// the video ones — never a chat model, never a whisper, and never the
    /// other medium's. The families of the generation catalogue come first,
    /// because those are the ones the schemas describe.
    pub provider_models: Vec<(GenerationKind, String)>,
}

fn kind_of(row: usize) -> GenerationKind {
    if row < 3 {
        GenerationKind::Image
    } else {
        GenerationKind::Video
    }
}

fn family_ids(kind: GenerationKind) -> Vec<String> {
    GenerationCatalog::load()
        .families_for(kind)
        .map(|f| f.id.clone())
        .collect()
}

/// The translation key for one operation, so the sentence that says what a new
/// model can do reads in the person's language.
pub(crate) fn operation_key(
    operation: blazer_common::generation::GenerationOperation,
) -> &'static str {
    use blazer_common::generation::GenerationOperation::*;
    match operation {
        CreateImage => "gen-op-t2i",
        EditImage => "gen-op-edit",
        TextToVideo => "gen-op-t2v",
        ImageToVideo => "gen-op-i2v",
        ReferenceToVideo => "gen-op-ref",
        EditVideo => "gen-op-v2v",
        ContinueVideo => "gen-op-continue",
    }
}

/// «crear imagen · editar imagen», in the person's language.
fn operations_text(
    lang: &unic_langid::LanguageIdentifier,
    family: &blazer_common::generation::ModelFamily,
) -> String {
    family
        .operations()
        .iter()
        .map(|operation| i18n::t_simple(lang, operation_key(*operation)).to_string())
        .collect::<Vec<_>>()
        .join(" · ")
}

impl GenerationTiersModal {
    pub fn new(
        tiers: GenerationTiersConfig,
        provider_models: Vec<(GenerationKind, String)>,
    ) -> Self {
        Self {
            tiers,
            selected: 0,
            column: TierColumn::Model,
            typing: None,
            error: None,
            import: None,
            importing: false,
            note: None,
            provider_models,
        }
    }

    /// What the model column of a row of this kind offers: the generation
    /// families that paint (or film), then the provider models the same kind
    /// declared (lote 195). A family id is what `GenerationCatalog::resolve`
    /// takes; a provider model is `openrouter:<id>`.
    fn model_options(&self, kind: GenerationKind) -> Vec<String> {
        let mut options = family_ids(kind);
        for (model_kind, id) in &self.provider_models {
            if *model_kind == kind && !options.iter().any(|known| known == id) {
                options.push(id.clone());
            }
        }
        options
    }

    pub fn rows(&self) -> usize {
        self.tiers.image.len() + self.tiers.video.len()
    }

    pub fn tier(&self, row: usize) -> Option<&GenerationTierConfig> {
        if row < self.tiers.image.len() {
            self.tiers.image.get(row)
        } else {
            self.tiers.video.get(row - self.tiers.image.len())
        }
    }

    fn tier_mut(&mut self, row: usize) -> Option<&mut GenerationTierConfig> {
        let images = self.tiers.image.len();
        if row < images {
            self.tiers.image.get_mut(row)
        } else {
            self.tiers.video.get_mut(row - images)
        }
    }

    /// The efforts the row's model accepts, with "(ninguno)" first.
    pub fn effort_options(&self, row: usize) -> Vec<String> {
        let Some(tier) = self.tier(row) else {
            return vec![];
        };
        let mut options = vec![NO_EFFORT.to_string()];
        options.extend(tier_options(tier, kind_of(row)).efforts);
        options
    }

    pub fn move_row(&mut self, delta: i32) {
        self.commit_typing();
        let n = self.rows() as i32;
        if n > 0 {
            self.selected = (self.selected as i32 + delta).rem_euclid(n) as usize;
        }
    }

    pub fn toggle_column(&mut self) {
        self.commit_typing();
        self.column = match self.column {
            TierColumn::Model => TierColumn::Effort,
            TierColumn::Effort => TierColumn::Model,
        };
    }

    /// ←/→ on the focused cell.
    pub fn cycle(&mut self, delta: i32) {
        self.commit_typing();
        let row = self.selected;
        match self.column {
            TierColumn::Model => {
                // Only what paints here (or only what films), families and
                // provider models alike: an image row that could be walked
                // into a video model would be the same reparto mistake the
                // chat picker had (lote 195).
                let options = self.model_options(kind_of(row));
                if options.is_empty() {
                    return;
                }
                let Some(current) = self.tier(row).map(|t| t.model.clone()) else {
                    return;
                };
                let at = options.iter().position(|o| *o == current);
                let n = options.len() as i32;
                let next = match at {
                    Some(i) => (i as i32 + delta).rem_euclid(n) as usize,
                    None => 0,
                };
                self.set_model(row, options[next].clone());
            }
            TierColumn::Effort => {
                let options = self.effort_options(row);
                let current = self
                    .tier(row)
                    .and_then(|t| t.default_effort.clone())
                    .unwrap_or_else(|| NO_EFFORT.to_string());
                let at = options.iter().position(|o| *o == current).unwrap_or(0) as i32;
                let next = &options[(at + delta).rem_euclid(options.len() as i32) as usize];
                if let Some(tier) = self.tier_mut(row) {
                    tier.default_effort = (next != NO_EFFORT).then(|| next.clone());
                }
            }
        }
    }

    /// A new model keeps the default effort only if the new model accepts it:
    /// Flare's "medium" means nothing to Muse.
    fn set_model(&mut self, row: usize, model: String) {
        let provider = if model.starts_with("openrouter:") {
            GenerationProvider::OpenRouter
        } else {
            // The row's medium says which family a name means («muse» paints
            // and films); the plain `find` is the fallback for a name that
            // only the other medium knows.
            let catalog = GenerationCatalog::load();
            catalog
                .find_for(&model, kind_of(row))
                .or_else(|| catalog.find(&model))
                .map(|f| f.provider.clone())
                .unwrap_or(GenerationProvider::Fal)
        };
        if let Some(tier) = self.tier_mut(row) {
            tier.model = model;
            tier.provider = provider;
        }
        let accepted = self.effort_options(row);
        if let Some(tier) = self.tier_mut(row) {
            if tier
                .default_effort
                .as_ref()
                .is_some_and(|e| !accepted.contains(e))
            {
                tier.default_effort = None;
            }
        }
    }

    pub fn type_char(&mut self, c: char) {
        // A fal id is typed into the import box once `+` opened it. Everything
        // is kept, `/` and `.` included, so the id arrives as fal publishes it.
        if let Some(text) = self.import.as_mut() {
            text.push(c);
            return;
        }
        // `+` cannot be the start of an endpoint or a model id, so it is free
        // to mean "add a model". The hint line says so.
        if c == '+' {
            self.import = Some(String::new());
            self.error = None;
            self.note = None;
            return;
        }
        self.column = TierColumn::Model;
        self.typing.get_or_insert_with(String::new).push(c);
    }

    /// Paste into the model cell, or into the import box when it is open. An
    /// endpoint is one token with no spaces, and a paste often drags a newline
    /// or a trailing space along.
    pub fn paste(&mut self, text: &str) {
        let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        if clean.is_empty() {
            return;
        }
        match self.import.as_mut() {
            Some(id) => id.push_str(&clean),
            None => {
                self.column = TierColumn::Model;
                self.typing.get_or_insert_with(String::new).push_str(&clean);
            }
        }
    }

    /// Backspace in the import box. Returns false when the box was not open,
    /// so the key keeps its meaning on the tiers.
    pub fn import_backspace(&mut self) -> bool {
        let Some(text) = self.import.as_mut() else {
            return false;
        };
        text.pop();
        if text.is_empty() {
            self.import = None;
        }
        true
    }

    /// Backspace: delete a typed character, or put the row back to its
    /// default when nothing is being typed.
    pub fn backspace(&mut self) {
        if let Some(text) = self.typing.as_mut() {
            text.pop();
            if text.is_empty() {
                self.typing = None;
            }
            return;
        }
        let row = self.selected;
        let defaults = GenerationTiersConfig::default();
        let default = if row < 3 {
            defaults.image.get(row)
        } else {
            defaults.video.get(row - 3)
        };
        if let (Some(default), Some(tier)) = (default.cloned(), self.tier_mut(row)) {
            *tier = default;
        }
    }

    pub fn commit_typing(&mut self) {
        if let Some(text) = self.typing.take() {
            let text = text.trim().to_string();
            if !text.is_empty() {
                self.set_model(self.selected, text);
            }
        }
    }
}

impl App {
    pub(super) fn open_generation_tiers_modal(&mut self) {
        let provider_models = self.generation_provider_models();
        self.modal = Some(AppModal::GenerationTiers(GenerationTiersModal::new(
            GenerationTiersConfig::load(),
            provider_models,
        )));
    }

    /// The image and video models a provider serves, as the generation tiers
    /// can take them: `openrouter:<model>`, with the kind each one declared
    /// (lote 195). A chat model, a whisper or a voice never lands here — the
    /// rows are for painting and filming.
    ///
    /// Server mode asks the server's table (the same one the pickers read);
    /// direct mode reads the catalogue's OpenRouter entry, which is the one
    /// generation endpoint that is not a fal family.
    fn generation_provider_models(&self) -> Vec<(GenerationKind, String)> {
        use blazer_common::llm::ModelKind;

        fn push(out: &mut Vec<(GenerationKind, String)>, kind: ModelKind, model: &str) {
            let generation_kind = match kind {
                ModelKind::Image => GenerationKind::Image,
                ModelKind::Video => GenerationKind::Video,
                _ => return,
            };
            let id = format!("openrouter:{model}");
            if !out.iter().any(|(_, known)| known == &id) {
                out.push((generation_kind, id));
            }
        }

        let mut out: Vec<(GenerationKind, String)> = Vec::new();
        if self.resolved_connection_mode_snapshot() == "server" {
            if let Some(state) = self.server_backend_state.as_ref() {
                for provider in &state.providers {
                    if blazer_common::models_dev::normalize_provider_id(&provider.id)
                        != "openrouter"
                    {
                        continue;
                    }
                    for (model, kind) in &provider.model_types {
                        if provider.untyped_models.iter().any(|known| known == model) {
                            continue;
                        }
                        push(&mut out, *kind, model);
                    }
                }
            }
            return out;
        }
        let cwd = std::env::current_dir().ok();
        let catalog = blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref());
        // The catalogue's OpenRouter entry (a hand-written `providers.json` is
        // the person's word), then what its own `/models` declared, which the
        // refresh wrote into `[connection]`. Only for an OpenRouter connection:
        // a model of another endpoint has no `openrouter:` id to be named by.
        let declared = self.connection_snapshot.declared_model_facts();
        let connection = self.session_connection_snapshot();
        let is_openrouter = Self::current_client_direct_provider_id_for(&connection)
            .map(|id| blazer_common::models_dev::normalize_provider_id(&id) == "openrouter")
            .unwrap_or(false)
            || connection
                .base_url
                .as_deref()
                .is_some_and(|url| url.contains("openrouter"));
        if is_openrouter {
            for (model, outputs) in &declared.model_output_modalities {
                let inputs = declared.model_input_modalities.get(model);
                if let Some(kind) = ModelKind::from_declared_modalities(
                    inputs.map(Vec::as_slice),
                    Some(outputs.as_slice()),
                ) {
                    push(&mut out, kind, model);
                }
            }
        }
        for entry in catalog.iter().filter(|entry| {
            blazer_common::models_dev::normalize_provider_id(&entry.id) == "openrouter"
        }) {
            for (model, outputs) in &entry.model_output_modalities {
                let inputs = entry.model_input_modalities.get(model);
                if let Some(kind) = ModelKind::from_declared_modalities(
                    inputs.map(Vec::as_slice),
                    Some(outputs.as_slice()),
                ) {
                    push(&mut out, kind, model);
                }
            }
        }
        out
    }

    /// Keys while the modal is open; true when consumed.
    pub(super) fn handle_generation_tiers_key(&mut self, key: crossterm::event::KeyEvent) -> bool {
        use crossterm::event::KeyCode;
        // While a fal id is being typed, the box owns Enter, Esc and Backspace:
        // Escaping out of it must not save and close the tiers.
        if matches!(&self.modal, Some(AppModal::GenerationTiers(modal)) if modal.import.is_some()) {
            return match key.code {
                KeyCode::Enter => self.start_generation_model_import(),
                KeyCode::Esc => {
                    if let Some(AppModal::GenerationTiers(modal)) = self.modal.as_mut() {
                        modal.import = None;
                        modal.error = None;
                    }
                    true
                }
                KeyCode::Backspace => {
                    if let Some(AppModal::GenerationTiers(modal)) = self.modal.as_mut() {
                        modal.import_backspace();
                    }
                    true
                }
                // Moving the selection would take the person away from the box
                // they are typing in.
                KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right | KeyCode::Tab => true,
                _ => false,
            };
        }
        let Some(AppModal::GenerationTiers(modal)) = self.modal.as_mut() else {
            return false;
        };
        match key.code {
            KeyCode::Up => modal.move_row(-1),
            KeyCode::Down => modal.move_row(1),
            KeyCode::Left => modal.cycle(-1),
            KeyCode::Right => modal.cycle(1),
            KeyCode::Enter | KeyCode::Tab => modal.toggle_column(),
            KeyCode::Backspace => modal.backspace(),
            KeyCode::Esc => return self.close_and_save_generation_tiers(),
            _ => return false,
        }
        true
    }

    /// Text pasted (Ctrl+V, Ctrl+Shift+V, middle click) while a model cell can be
    /// typed into: the generation tiers and the per-task models. True when taken.
    pub(super) fn modal_text_paste(&mut self, text: &str) -> bool {
        match self.modal.as_mut() {
            Some(AppModal::GenerationTiers(modal)) => modal.paste(text),
            Some(AppModal::TaskModels(modal)) => modal.paste(text),
            _ => return false,
        }
        true
    }

    pub(super) fn generation_tiers_type_char(&mut self, c: char) {
        if let Some(AppModal::GenerationTiers(modal)) = self.modal.as_mut() {
            modal.type_char(c);
        }
    }

    /// Send the fal id in the import box: the schemas are downloaded and the
    /// model lands in `generation-models.json`. The answer comes back through
    /// the selector inbox, like every other round trip, so the TUI keeps
    /// drawing while fal answers.
    pub(super) fn start_generation_model_import(&mut self) -> bool {
        let Some(AppModal::GenerationTiers(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.importing {
            return true;
        }
        let Some(id) = modal.import.as_ref().map(|text| text.trim().to_string()) else {
            return true;
        };
        if id.is_empty() {
            modal.import = None;
            return true;
        }
        modal.importing = true;
        modal.error = None;
        modal.note = None;
        let lang = self.lang.clone();
        self.spawn_selector(async move {
            let outcome = match blazer_common::generation::add_fal_model(&id).await {
                Ok(family) => Ok(i18n::t(
                    &lang,
                    "generation-model-added",
                    &[
                        ("id", &family.id),
                        ("operations", &operations_text(&lang, &family)),
                    ],
                )
                .to_string()),
                Err(error) => {
                    // What went wrong comes typed, so the sentence on screen is
                    // in the language of the screen (lote 219).
                    let said = error.text(i18n::code(&lang));
                    Err(
                        i18n::t(&lang, "generation-model-add-failed", &[("error", &said)])
                            .to_string(),
                    )
                }
            };
            SelectorOutcome::GenerationModelImported { outcome }
        });
        true
    }

    /// Esc saves and closes, like `/models`: every change is reversible with
    /// Backspace, and a modal that dropped your choices would be worse.
    pub(super) fn close_and_save_generation_tiers(&mut self) -> bool {
        let Some(AppModal::GenerationTiers(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.commit_typing();
        let tiers = modal.tiers.clone();
        let saved = GenerationTiersConfig::home_path()
            .ok_or_else(|| {
                i18n::t_simple(&self.lang, "provider-custom-error-no-home").into_owned()
            })
            .and_then(|path| {
                tiers
                    .save_to(&path)
                    .map(|()| path)
                    .map_err(|e| e.to_string())
            });
        match saved {
            Ok(path) => {
                self.modal = None;
                self.push_system_message(
                    i18n::t(
                        &self.lang,
                        "generation-tiers-saved",
                        &[("path", &path.display().to_string())],
                    )
                    .into_owned(),
                );
            }
            Err(error) => {
                if let Some(AppModal::GenerationTiers(modal)) = self.modal.as_mut() {
                    modal.error = Some(error);
                }
            }
        }
        true
    }
}

pub fn render_generation_tiers_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(76, 62, f.area());
    app.modal_rendered_area = Some(area);
    let Some(AppModal::GenerationTiers(modal)) = app.modal.as_ref() else {
        return;
    };
    f.render_widget(Clear, area);
    let type_word = hints::word(&app.lang, hints::label::TYPE);
    let legend = hints::Legend::new(
        &app.lang,
        &[
            ("↑↓", hints::label::LEVEL),
            ("←→", hints::label::CHANGE),
            // Tab changes the column as well, and the box the «+» opens has
            // keys of its own — neither was written down (2026-12-03).
            ("Enter/Tab", hints::label::MODEL_AND_EFFORT),
            (type_word.as_str(), hints::label::ANOTHER_MODEL),
            ("+", hints::label::ADD_FROM_FAL),
            ("⌫", hints::label::AS_DEFAULT),
            ("Esc", hints::label::SAVE),
        ],
    );
    let block = hints::picker_block(
        i18n::t_simple(&app.lang, "generation-tiers-title").to_string(),
        &legend.hints(),
        area.width,
        theme,
    );
    f.render_widget(block, area);
    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 2,
    });

    let mut constraints = vec![Constraint::Length(1), Constraint::Length(1)];
    for _ in 0..modal.rows() {
        constraints.push(Constraint::Length(2));
    }
    constraints.extend([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Min(0),
    ]);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    f.render_widget(
        Paragraph::new(i18n::t_simple(&app.lang, "generation-tiers-subtitle").to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    for row in 0..modal.rows() {
        let Some(tier) = modal.tier(row) else {
            continue;
        };
        let kind = kind_of(row);
        let options = tier_options(tier, kind);
        let selected = row == modal.selected;
        let kind_label = if kind == GenerationKind::Image {
            i18n::t_simple(&app.lang, "generation-kind-image")
        } else {
            i18n::t_simple(&app.lang, "generation-kind-video")
        };
        let model_cell = match (&modal.typing, selected) {
            (Some(text), true) => format!("{text}▏"),
            _ => options.display_name.clone(),
        };
        let effort_cell = match tier.default_effort.clone() {
            Some(effort) => effort,
            None => i18n::t_simple(&app.lang, "generation-no-effort").to_string(),
        };
        let focus = |column: TierColumn, text: String| {
            if selected && modal.column == column {
                format!("[{text}]")
            } else {
                text
            }
        };
        let line = format!(
            "{}{}",
            if selected { "> " } else { "  " },
            i18n::t(
                &app.lang,
                "generation-tier-line",
                &[
                    ("kind", &format!("{:<6}", kind_label)),
                    ("family", &format!("{:<16}", tier.display_label())),
                    (
                        "model",
                        &format!("{:<34}", focus(TierColumn::Model, model_cell))
                    ),
                    ("effort", &focus(TierColumn::Effort, effort_cell)),
                ]
            )
        );
        let style = if selected {
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg)
        };
        let detail = if options.known {
            let efforts = if options.efforts.is_empty() {
                i18n::t_simple(&app.lang, "generation-no-effort-adjust").to_string()
            } else {
                i18n::t(
                    &app.lang,
                    "generation-accepts",
                    &[("efforts", &options.efforts.join(" · "))],
                )
                .to_string()
            };
            format!("    {} · {}", options.provider, efforts)
        } else {
            format!(
                "    {} · {}",
                options.provider,
                i18n::t_simple(&app.lang, "generation-options-at-call")
            )
        };
        let text = ratatui::text::Text::from(vec![
            ratatui::text::Line::styled(line, style),
            ratatui::text::Line::styled(detail, Style::default().fg(theme.fg_dim)),
        ]);
        f.render_widget(Paragraph::new(text), chunks[2 + row]);
    }

    // Geometry for the pointer: a tier is its two lines, drawn straight into
    // its chunk (two cells, a marker and a detail line), so there is no `List`
    // to ask. Recording what this layout already knows is what hover and a
    // click need (lote 73).
    if let Some(first) = chunks.get(2) {
        let visible = chunks
            .iter()
            .skip(2)
            .take(modal.rows())
            .take_while(|chunk| chunk.height > 0)
            .count();
        app.modal_list = Some(crate::tui::list_view::ListGeometry {
            top: first.y,
            item_height: 2,
            offset: 0,
            len: modal.rows(),
            visible,
        });
    }

    let foot = 2 + modal.rows();
    f.render_widget(
        Paragraph::new(i18n::t_simple(&app.lang, "generation-typing-hint").to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[foot],
    );
    // The fal id box, or the line that says how to open it.
    let add_line = match (&modal.import, modal.importing) {
        (Some(id), true) => {
            i18n::t(&app.lang, "generation-add-downloading", &[("id", id)]).to_string()
        }
        (Some(id), false) => format!(
            "{} {id}▏  {}",
            i18n::t_simple(&app.lang, "generation-add-prompt"),
            i18n::t_simple(&app.lang, "generation-add-keys")
        ),
        (None, _) => i18n::t_simple(&app.lang, "generation-add-hint").to_string(),
    };
    f.render_widget(
        Paragraph::new(add_line).style(if modal.import.is_some() {
            Style::default().fg(theme.primary)
        } else {
            Style::default().fg(theme.fg_dim)
        }),
        chunks[foot + 1],
    );
    if let Some(note) = modal.note.clone() {
        f.render_widget(
            Paragraph::new(note).style(Style::default().fg(theme.fg)),
            chunks[foot + 2],
        );
    }
    if let Some(error) = modal.error.clone() {
        f.render_widget(
            Paragraph::new(error).style(Style::default().fg(theme.error)),
            chunks[foot + 2],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `BLAZER_GENERATION_FILE` is process-wide, and two tests here point it at
    /// their own temp file. Without this lock one of them removed the variable
    /// while the other was saving, the Esc wrote to the default path, and the
    /// client suite went red for an interleaving that has nothing to do with
    /// what it was testing (seen 11-12, lote 195).
    static TIERS_FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn modal() -> GenerationTiersModal {
        GenerationTiersModal::new(GenerationTiersConfig::default(), Vec::new())
    }

    /// The model requested on 23-11, as an added family.
    fn added_family() -> blazer_common::generation::ModelFamily {
        blazer_common::generation::ModelFamily {
            id: "microsoft/mai-image-2.7".into(),
            display_name: "Mai Image 2.7".into(),
            provider: GenerationProvider::Fal,
            kind: GenerationKind::Image,
            endpoints: [
                (
                    blazer_common::generation::GenerationOperation::CreateImage,
                    "microsoft/mai-image-2.7/text-to-image".to_string(),
                ),
                (
                    blazer_common::generation::GenerationOperation::EditImage,
                    "microsoft/mai-image-2.7/edit".to_string(),
                ),
            ]
            .into_iter()
            .collect(),
            aliases: vec!["mai-image-2.7".into()],
            price: None,
            price_by_quality: Default::default(),
        }
    }

    fn screen_of(app: &mut App, width: u16, height: u16) -> String {
        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| render_generation_tiers_modal(f, app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    // Tab changes the column as well as Enter, and the box the «+» opens has
    // keys of its own (Enter imports the id, Esc closes the box). Neither was
    // written down anywhere (2026-12-03).
    #[test]
    fn the_legend_names_tab_and_the_keys_of_the_add_box() {
        let mut app = App::default();
        app.open_generation_tiers_modal();
        let screen = screen_of(&mut app, 150, 44);
        assert!(
            screen.contains("Enter/Tab") && screen.contains("modelo/esfuerzo"),
            "the legend says Enter and Tab do the same:\n{screen}"
        );

        app.generation_tiers_type_char('+');
        app.generation_tiers_type_char('f');
        let screen = screen_of(&mut app, 150, 44);
        assert!(
            screen.contains("[Enter] importar") && screen.contains("[Esc] cancelar"),
            "the fal id box says what Enter and Esc do there:\n{screen}"
        );
    }

    // `+` opens the box; everything after it is the fal id, not the tier's
    // model. Typing the id into the tier cell would have set a model that does
    // not exist in the catalogue (the report of 23-11: the phone call that
    // ended in hand-editing JSON).
    #[test]
    fn plus_opens_the_import_box_and_the_id_never_lands_in_the_tier() {
        let mut m = modal();
        for c in "+microsoft/mai-image-2.7".chars() {
            m.type_char(c);
        }
        assert_eq!(m.import.as_deref(), Some("microsoft/mai-image-2.7"));
        assert_eq!(m.typing, None, "the tier's model cell was not touched");
        assert_eq!(
            m.tier(0).unwrap(),
            &GenerationTiersConfig::default().image[0]
        );
    }

    // Esc in the box closes the box. It must not reach the tiers, where Esc
    // means "save and close".
    #[test]
    fn escaping_out_of_the_import_box_leaves_the_tiers_open() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let _env = TIERS_FILE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("generation.json");
        std::env::set_var("BLAZER_GENERATION_FILE", &file);
        let mut app = App::default();
        app.open_generation_tiers_modal();
        app.generation_tiers_type_char('+');
        for c in "microsoft/mai-image-2.7".chars() {
            app.generation_tiers_type_char(c);
        }
        assert!(app.handle_generation_tiers_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        std::env::remove_var("BLAZER_GENERATION_FILE");
        let Some(AppModal::GenerationTiers(modal)) = app.modal.as_ref() else {
            panic!("the tiers modal must stay open");
        };
        assert_eq!(modal.import, None, "the box closed");
        assert!(!file.exists(), "nothing was saved by that Esc");
    }

    #[test]
    fn emptying_the_box_closes_it_without_restoring_a_default() {
        let mut m = modal();
        m.type_char('+');
        assert_eq!(m.import.as_deref(), Some(""));
        assert!(m.import_backspace());
        assert_eq!(m.import, None);
        assert_eq!(
            m.tier(0).unwrap(),
            &GenerationTiersConfig::default().image[0],
            "⌫ on the tiers restores a default; closing the box must not"
        );
        assert!(!m.import_backspace(), "with no box the key is the tiers'");
    }

    #[test]
    fn the_new_models_operations_are_said_in_the_persons_language() {
        let family = added_family();
        assert_eq!(
            operations_text(&i18n::lang_es(), &family),
            "crear imagen · editar imagen"
        );
        assert_eq!(
            operations_text(&i18n::lang_en(), &family),
            "create image · edit image"
        );
    }

    // The answer arrives on the selector inbox, like every other round trip;
    // the person typed the id here, so the sentence belongs here.
    #[test]
    fn the_answer_from_fal_lands_in_the_modal_it_was_typed_in() {
        let mut app = App::default();
        app.open_generation_tiers_modal();
        if let Some(AppModal::GenerationTiers(modal)) = app.modal.as_mut() {
            modal.import = Some("microsoft/mai-image-2.7".into());
            modal.importing = true;
        }
        app.selector_inbox
            .lock()
            .unwrap()
            .push(SelectorOutcome::GenerationModelImported {
                outcome: Ok("Añadido microsoft/mai-image-2.7".into()),
            });
        assert!(app.poll_selector_inbox());
        let Some(AppModal::GenerationTiers(modal)) = app.modal.as_ref() else {
            panic!("the modal stays open");
        };
        assert!(!modal.importing);
        assert_eq!(modal.import, None, "the box emptied itself");
        assert_eq!(
            modal.note.as_deref(),
            Some("Añadido microsoft/mai-image-2.7")
        );
        assert_eq!(modal.error, None);
    }

    #[test]
    fn a_refused_id_is_an_error_in_the_modal_and_not_a_transcript_line() {
        let mut app = App::default();
        app.open_generation_tiers_modal();
        if let Some(AppModal::GenerationTiers(modal)) = app.modal.as_mut() {
            modal.import = Some("microsoft/nope".into());
            modal.importing = true;
        }
        app.selector_inbox
            .lock()
            .unwrap()
            .push(SelectorOutcome::GenerationModelImported {
                outcome: Err("fal no publica ningún endpoint para «microsoft/nope»".into()),
            });
        assert!(app.poll_selector_inbox());
        let Some(AppModal::GenerationTiers(modal)) = app.modal.as_ref() else {
            panic!("the modal stays open");
        };
        assert!(!modal.importing);
        assert_eq!(
            modal.import.as_deref(),
            Some("microsoft/nope"),
            "the typed id stays so it can be corrected"
        );
        assert!(modal
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("microsoft/nope"));
    }

    #[test]
    fn a_family_from_json_appears_in_the_generation_list_without_recompiling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(
            &path,
            r#"{"families": [{
                "id": "banana",
                "display_name": "Nano Banana Pro",
                "provider": "fal",
                "kind": "image",
                "endpoints": {"create_image": "fal-ai/nano-banana-pro/text-to-image"}
            }]}"#,
        )
        .unwrap();
        std::env::set_var("BLAZER_GENERATION_MODELS_FILE", &path);
        let ids = family_ids(GenerationKind::Image);
        std::env::remove_var("BLAZER_GENERATION_MODELS_FILE");
        assert!(
            ids.contains(&"banana".to_string()),
            "the file is read when /generacion opens: {ids:?}"
        );
    }

    #[test]
    fn muse_offers_no_effort_and_flare_offers_its_qualities() {
        let m = modal();
        assert_eq!(
            m.effort_options(0),
            vec![NO_EFFORT.to_string()],
            "Ember is Muse"
        );
        assert!(
            m.effort_options(1).contains(&"medium".to_string()),
            "Bolt is Flare"
        );
        assert!(
            m.effort_options(3).contains(&"720p".to_string())
                && m.effort_options(4).contains(&"1080p".to_string()),
            "video efforts are resolutions"
        );
    }

    #[test]
    fn changing_the_model_drops_an_effort_the_new_one_does_not_take() {
        let mut m = modal();
        m.selected = 1; // Bolt: Flare, medium
        m.column = TierColumn::Model;
        // Cycle until Muse.
        for _ in 0..family_ids(GenerationKind::Image).len() {
            if m.tier(1).unwrap().model == "muse" {
                break;
            }
            m.cycle(1);
        }
        assert_eq!(m.tier(1).unwrap().model, "muse");
        assert_eq!(
            m.tier(1).unwrap().default_effort,
            None,
            "Muse has no medium"
        );
    }

    #[test]
    fn effort_cycles_within_what_the_model_accepts() {
        let mut m = modal();
        m.selected = 2; // Blaze: Sunburst, high
        m.column = TierColumn::Effort;
        m.cycle(1);
        assert_eq!(m.tier(2).unwrap().default_effort.as_deref(), Some("xhigh"));
        m.cycle(-2);
        assert_eq!(m.tier(2).unwrap().default_effort.as_deref(), Some("medium"));
    }

    #[test]
    fn a_typed_openrouter_model_sets_its_provider_and_backspace_restores_the_default() {
        let mut m = modal();
        m.selected = 3;
        for c in "openrouter:google/veo-3.1".chars() {
            m.type_char(c);
        }
        m.commit_typing();
        let tier = m.tier(3).unwrap();
        assert_eq!(tier.model, "openrouter:google/veo-3.1");
        assert_eq!(tier.provider, GenerationProvider::OpenRouter);
        m.backspace();
        assert_eq!(
            m.tier(3).unwrap(),
            &GenerationTiersConfig::default().video[0]
        );
    }

    /// One name can mean two models (lote 242: «muse» paints and films). On a
    /// video row a typed name must reach the video family, not the image one
    /// the plain `find` returns first.
    #[test]
    fn a_typed_name_reaches_the_family_of_the_rows_own_medium() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generation-models.json");
        std::fs::write(
            &path,
            r#"{"families": [{
                "id": "cine-flash",
                "display_name": "Cine Flash",
                "provider": "openrouter",
                "kind": "video",
                "endpoints": {"text_to_video": "acme/cine-flash/text-to-video"},
                "aliases": ["sunburst"]
            }]}"#,
        )
        .unwrap();
        std::env::set_var("BLAZER_GENERATION_MODELS_FILE", &path);
        let mut m = modal();
        m.selected = 3; // a video row
        for c in "sunburst".chars() {
            m.type_char(c);
        }
        m.commit_typing();
        std::env::remove_var("BLAZER_GENERATION_MODELS_FILE");
        let tier = m.tier(3).unwrap();
        assert_eq!(tier.model, "sunburst");
        assert_eq!(
            tier.provider,
            GenerationProvider::OpenRouter,
            "on a video row the name resolves among the video families"
        );
    }

    #[test]
    fn a_pasted_endpoint_lands_in_the_model_cell_without_its_trailing_newline() {
        let mut app = App::default();
        app.open_generation_tiers_modal();
        assert!(app.modal_text_paste("fal-ai/ltx-video\n"));
        let Some(AppModal::GenerationTiers(modal)) = app.modal.as_mut() else {
            panic!("modal closed")
        };
        assert_eq!(modal.typing.as_deref(), Some("fal-ai/ltx-video"));
        modal.commit_typing();
        assert_eq!(modal.tiers.image[0].model, "fal-ai/ltx-video");
    }

    #[test]
    fn paste_does_nothing_outside_the_modals_with_a_model_cell() {
        let mut app = App::default();
        assert!(!app.modal_text_paste("anything"));
    }

    // The report: «escribí un endpoint en Ember y salía Wan». The whole path, as
    // the keys take it: select the video Ember row, type, Esc — then load the
    // file back the way the next generation does and resolve «ember» with it.
    #[test]
    fn typing_an_endpoint_on_the_video_ember_row_and_pressing_esc_makes_ember_use_it() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let _env = TIERS_FILE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("generation.json");
        std::env::set_var("BLAZER_GENERATION_FILE", &file);
        let mut app = App::default();
        app.open_generation_tiers_modal();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for _ in 0..3 {
            assert!(app.handle_task_models_key(key(KeyCode::Down)));
        }
        for c in "fal-ai/ltx-video".chars() {
            app.generation_tiers_type_char(c);
        }
        assert!(
            app.handle_task_models_key(key(KeyCode::Esc)),
            "Esc is taken by the modal"
        );
        let saved = std::fs::read_to_string(&file).expect("Esc wrote the file");
        let loaded = GenerationTiersConfig::load();
        std::env::remove_var("BLAZER_GENERATION_FILE");
        assert!(saved.contains("fal-ai/ltx-video"), "{saved}");
        assert_eq!(loaded.video[0].model, "fal-ai/ltx-video");
        assert!(app.modal.is_none(), "the modal closed");
    }
}

/// Lote 195: the generation rows offer the models of their own medium.
#[cfg(test)]
mod reparto_por_tipo_tests {
    use super::*;

    fn modal_with_provider_models() -> GenerationTiersModal {
        GenerationTiersModal::new(
            GenerationTiersConfig::default(),
            vec![
                (GenerationKind::Image, "openrouter:paint/one".into()),
                (GenerationKind::Video, "openrouter:film/two".into()),
            ],
        )
    }

    /// Walking the model column of an image row never lands on the video model
    /// and the other way round: the provider models join the families, but
    /// only the ones of the row's medium.
    #[test]
    fn the_model_column_of_a_row_offers_only_its_medium() {
        let image = modal_with_provider_models().model_options(GenerationKind::Image);
        assert!(
            image.contains(&"openrouter:paint/one".to_string()),
            "what paints is offered to a row that paints: {image:?}"
        );
        assert!(
            !image.contains(&"openrouter:film/two".to_string()),
            "and what films is not: {image:?}"
        );

        let video = modal_with_provider_models().model_options(GenerationKind::Video);
        assert!(video.contains(&"openrouter:film/two".to_string()));
        assert!(!video.contains(&"openrouter:paint/one".to_string()));
    }

    /// Cycling the first image row all the way round never sets a video model.
    #[test]
    fn cycling_an_image_row_never_reaches_the_video_model() {
        let mut modal = modal_with_provider_models();
        let options = modal.model_options(GenerationKind::Image).len();
        assert!(options > 1, "the default tiers have several image rows");
        for _ in 0..options {
            modal.cycle(1);
            let model = modal.tier(0).map(|tier| tier.model.clone()).unwrap_or_default();
            assert_ne!(
                model, "openrouter:film/two",
                "an image row was walked into the video model"
            );
        }
    }

    /// A model the person typed by hand is still theirs: the reparto filters
    /// what is OFFERED, and the cell keeps what was written in it.
    #[test]
    fn a_hand_typed_model_stays_in_its_row() {
        let mut modal = modal_with_provider_models();
        for c in "fal-ai/ltx-video".chars() {
            modal.type_char(c);
        }
        modal.commit_typing();
        assert_eq!(
            modal.tier(0).map(|tier| tier.model.clone()).unwrap_or_default(),
            "fal-ai/ltx-video",
            "the person's word wins over the row's kind"
        );
    }
}
