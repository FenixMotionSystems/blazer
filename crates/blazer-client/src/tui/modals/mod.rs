pub mod hints;
pub mod keys;

use crate::tr;
use crate::tui::agents_config_io::{NewProfile, ProfileEntry};
use crate::tui::modals::hints::{fit_hints, hint_line, Hint};
use crate::tui::models::*;
use crate::tui::theme::Theme;
use crate::tui::tools_ui::ToolModal;
use crate::tui::utils::*;
use crate::tui::App;
use blazer_core::SessionIndexEntry;
use crate::tui::i18n;
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};

/// Modal for displaying tool details with diff view
#[derive(Clone)]
pub enum AppModal {
    Tool(ToolModal),
    ModelPicker(ModelPickerModal),
    EffortPicker(EffortPickerModal),
    ProviderPicker(ProviderPickerModal),
    ProviderCustom(ProviderCustomModal),
    SessionPicker(SessionPickerModal),
    McpActionPicker(McpActionPickerModal),
    McpRegistryPicker(McpRegistryPickerModal),
    ImagePreview(String),
    SwarmSpawnApproval(SwarmSpawnApprovalModal),
    RewindPicker(crate::tui::app_rewind_picker::RewindPickerModal),
    Tools(crate::tui::app_tools::ToolsModal),
    AgentsList(AgentsListModal),
    AgentNew(AgentNewModal),
    AgentDeleteConfirm {
        name: String,
        return_to: Box<AgentsListModal>,
    },
    Sync(crate::tui::app_sync_modal::SyncModal),
    ChatGpt(crate::tui::app_chatgpt_modal::ChatGptModal),
    Help(HelpModal),
    Status(crate::tui::app_status_modal::StatusModal),
    ThemePicker(ThemePickerModal),
    TaskModels(TaskModelsModal),
    GenerationTiers(crate::tui::app_generation_tiers_modal::GenerationTiersModal),
    GenerationApproval(crate::tui::app_generation_approval::GenerationApprovalModal),
    Cost(crate::tui::app_cost_modal::CostModal),
    KeyEntry(crate::tui::app_key_entry::KeyEntryModal),
    RemotePrompt(crate::tui::app_remote::RemotePromptModal),
    /// A message from another machine, held until the person says yes or no.
    PeerHeld(crate::tui::app_peers::PeerHeldModal),
}

impl AppModal {
    /// Whether this screen covers the conversation (decision of 13-12, tanda
    /// A9): the three the owner named — model, sessions, provider — and the
    /// two that paint over the whole terminal, a tool's card and an image.
    /// The small menus (effort, theme, the MCP pickers) let the person still
    /// read the box they are dictating into, so they do not count.
    pub fn covers_the_conversation(&self) -> bool {
        matches!(
            self,
            AppModal::ModelPicker(_)
                | AppModal::SessionPicker(_)
                | AppModal::ProviderPicker(_)
                | AppModal::Tool(_)
                | AppModal::ImagePreview(_)
        )
    }
}

/// P13 — theme picker with live preview. Themes themselves live in
/// `app.available_themes` (this only tracks list state); the picker
/// previews the theme under the cursor as you move, persists on Enter,
/// and restores `original_theme_name` on Esc.
#[derive(Clone)]
pub struct ThemePickerModal {
    pub title: String,
    pub subtitle: String,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub original_theme_name: String,
}

/// One field in the custom provider form. Order here defines Tab traversal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderCustomField {
    Id,
    Label,
    BaseUrl,
    Model,
    Format,
    Auth,
    ApiKey,
    ApiKeyEnv,
}

impl ProviderCustomField {
    pub const ALL: &'static [ProviderCustomField] = &[
        ProviderCustomField::Id,
        ProviderCustomField::Label,
        ProviderCustomField::BaseUrl,
        ProviderCustomField::Model,
        ProviderCustomField::Format,
        ProviderCustomField::Auth,
        ProviderCustomField::ApiKey,
        ProviderCustomField::ApiKeyEnv,
    ];

    pub fn next(self) -> ProviderCustomField {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> ProviderCustomField {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        let n = Self::ALL.len();
        Self::ALL[(idx + n - 1) % n]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderCustomAuth {
    None,
    Inline,
    Env,
}

impl ProviderCustomAuth {
    pub fn label(self, lang: &unic_langid::LanguageIdentifier) -> String {
        let key = match self {
            Self::None => "provider-custom-auth-none",
            Self::Inline => "provider-custom-auth-inline",
            Self::Env => "provider-custom-auth-env",
        };
        i18n::t_simple(lang, key).to_string()
    }

    /// `allow_env` is false in server mode: the variable would be read on the
    /// server, not here — the same reason the web dropped it (2026-07-20).
    pub fn cycle(self, delta: isize, allow_env: bool) -> Self {
        let options: &[Self] = if allow_env {
            &[Self::None, Self::Inline, Self::Env]
        } else {
            &[Self::None, Self::Inline]
        };
        let idx = options.iter().position(|v| *v == self).unwrap_or(0);
        let n = options.len() as isize;
        options[(idx as isize + delta).rem_euclid(n) as usize]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderCustomFormat {
    OpenAiCompat,
    /// OpenAI's `/responses` wire format. The core has had its own client for
    /// it all along; the form just never offered it.
    OpenAiResponses,
    AnthropicCompat,
}

impl ProviderCustomFormat {
    pub fn label(self, lang: &unic_langid::LanguageIdentifier) -> String {
        let key = match self {
            Self::OpenAiCompat => "provider-custom-format-openai",
            Self::OpenAiResponses => "provider-custom-format-responses",
            Self::AnthropicCompat => "provider-custom-format-anthropic",
        };
        i18n::t_simple(lang, key).to_string()
    }

    pub fn provider_kind(self) -> &'static str {
        match self {
            Self::OpenAiCompat => "openai_compat",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicCompat => "anthropic_compat",
        }
    }

    pub fn cycle(self, delta: isize) -> Self {
        let options = [
            Self::OpenAiCompat,
            Self::OpenAiResponses,
            Self::AnthropicCompat,
        ];
        let idx = options.iter().position(|v| *v == self).unwrap_or(0);
        let n = options.len() as isize;
        options[(idx as isize + delta).rem_euclid(n) as usize]
    }
}

/// One field in the create-profile form. Order here defines Tab traversal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentFormField {
    Name,
    Base,
    Provider,
    Model,
    Description,
    SystemPrompt,
    /// The levels the chosen model declares (`low`/`high`/`max`…), or the
    /// generic ones when the catalogue says nothing. The usual reason to keep
    /// two profiles on the same model is exactly this field.
    ReasoningEffort,
    MaxIterations,
}

impl AgentFormField {
    pub const ALL: &'static [AgentFormField] = &[
        AgentFormField::Name,
        AgentFormField::Base,
        AgentFormField::Provider,
        AgentFormField::Model,
        AgentFormField::Description,
        AgentFormField::SystemPrompt,
        AgentFormField::ReasoningEffort,
        AgentFormField::MaxIterations,
    ];

    pub fn next(self) -> AgentFormField {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> AgentFormField {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        let n = Self::ALL.len();
        Self::ALL[(idx + n - 1) % n]
    }
}

#[derive(Clone, Debug)]
pub struct AgentsListModal {
    pub profiles: Vec<ProfileEntry>,
    /// Index into `profiles`, always one of the rows the filter leaves visible.
    pub selected: usize,
    /// What has been typed to narrow the list: every space-separated word has
    /// to appear somewhere in the row (name, base, provider or model), the same
    /// rule the other pickers follow.
    pub filter: String,
    /// Optional message shown in the footer (e.g. "Profile 'x' created at ...").
    pub status: Option<String>,
}

impl AgentsListModal {
    pub fn new(profiles: Vec<ProfileEntry>) -> Self {
        Self {
            profiles,
            selected: 0,
            filter: String::new(),
            status: None,
        }
    }

    /// The rows the filter lets through, in order.
    pub fn visible(&self) -> Vec<usize> {
        let fragments: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        self.profiles
            .iter()
            .enumerate()
            .filter(|(_, profile)| {
                let haystack = format!(
                    "{} {} {} {} {}",
                    profile.display(),
                    profile.name,
                    profile.base,
                    profile.provider.as_deref().unwrap_or_default(),
                    profile.model.as_deref().unwrap_or_default(),
                )
                .to_lowercase();
                fragments.iter().all(|fragment| haystack.contains(fragment))
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// Put the cursor back on a row the filter leaves visible: the first one
    /// when what it pointed at is gone.
    pub fn settle(&mut self) {
        let visible = self.visible();
        if !visible.contains(&self.selected) {
            self.selected = visible.first().copied().unwrap_or(0);
        }
    }

    pub fn move_up(&mut self) {
        let visible = self.visible();
        if let Some(previous) = visible
            .iter()
            .position(|index| *index == self.selected)
            .and_then(|position| position.checked_sub(1))
            .and_then(|position| visible.get(position))
        {
            self.selected = *previous;
        } else if let Some(first) = visible.first() {
            self.selected = *first;
        }
    }

    pub fn move_down(&mut self) {
        let visible = self.visible();
        if let Some(next) = visible
            .iter()
            .position(|index| *index == self.selected)
            .and_then(|position| visible.get(position + 1))
        {
            self.selected = *next;
        }
    }

    /// The profile under the cursor, or nothing when the filter hid every row:
    /// an action must never land on a profile nobody can see.
    pub fn selected_name(&self) -> Option<String> {
        if !self.visible().contains(&self.selected) {
            return None;
        }
        self.profiles.get(self.selected).map(|p| p.name.clone())
    }
}

#[derive(Clone, Debug)]
pub struct AgentNewModal {
    pub focused_field: AgentFormField,
    pub name: String,
    pub base_index: usize,
    pub base_options: Vec<String>,
    /// A saved base the builtins this binary carries no longer include (renamed
    /// or dropped since the profile was written). It stays as one more option,
    /// like `model_extra`, so saving does not silently replace it with the
    /// first of the list.
    pub base_extra: Option<String>,
    pub provider_index: usize,
    /// First entry is `"(inherit)"` representing None.
    pub provider_options: Vec<String>,
    /// The providers the runtime will actually accept, without the
    /// `"(inherit)"` sentinel. An existing profile may name one that has
    /// since disappeared: it stays visible in `provider_options` so it can be
    /// seen and replaced, but saving reports it against this list.
    pub runtime_provider_options: Vec<String>,
    /// Provider id -> known models for that provider (from the same cached
    /// catalog the `/model` picker reads: `ServerBackendProviderView.models`
    /// in server mode, `DirectProviderCatalogEntry.models` in direct mode).
    /// Used to build the Model dropdown for whichever provider is selected.
    pub models_by_provider: Vec<(String, Vec<String>)>,
    /// Provider id -> the label the Proveedores screen shows for it. The form
    /// names a provider the way that screen does, «Etiqueta (id)», and the
    /// filter finds it by either — a list of thirty ids was neither readable
    /// nor searchable (2026-12-03).
    pub provider_labels: Vec<(String, String)>,
    /// The provider the session is on. With «Provider: (inherit)» selected,
    /// the Model field offers this provider's models: an inherited profile
    /// runs on the same provider, so listing nothing forced the person to
    /// type a model the catalogue already knew.
    pub inherited_provider: Option<String>,
    /// Selected index into `current_model_options()` when the selected
    /// provider has a known model list (dropdown mode).
    pub model_index: usize,
    /// Free-typed model name, used when the selected provider has no known
    /// model list (free-text mode) — see `model_is_dropdown_mode`.
    pub model_text: String,
    /// A saved model the current provider's list does not contain. It stays as
    /// one more option so it is seen and saved back rather than replaced by
    /// «(heredar)» on the first Tab+Enter.
    pub model_extra: Option<String>,
    pub description: String,
    pub system_prompt: String,
    /// Selected index into `current_effort_options()`: 0 is «(heredar)», the
    /// same sentinel the provider and model use.
    pub effort_index: usize,
    /// A saved effort the model's ladder does not list, kept as an option for
    /// the same reason as `model_extra`.
    pub effort_extra: Option<String>,
    /// Provider id -> (model id -> the effort levels the catalogue lists for
    /// it). Built once when the form opens, from the same catalogue the
    /// `/effort` picker reads, so choosing a model can offer its own ladder
    /// without loading the catalogue per keystroke.
    pub efforts_by_provider: Vec<(String, Vec<(String, Vec<String>)>)>,
    pub max_iterations: String,
    /// Where the next character goes in the focused field. The form used to
    /// only append and pop, so there was no cursor to see and no way to edit
    /// the middle of a description (2026-12-03). See `FieldCursor`.
    pub cursor: crate::tui::text_utils::FieldCursor,
    pub error: Option<String>,
    /// `Some(original_name)` when this modal is editing an existing profile
    /// (opened via `[e]` in the list) rather than creating a new one. The
    /// name field is read-only in this mode — renaming would mean moving a
    /// TOML section, which the editor doesn't expose.
    pub editing: Option<String>,
    /// What has been typed while a selector has the focus. It narrows that
    /// selector instead of writing into the value: Base, Provider, Model and
    /// Effort are lists, and a list of thirty providers could only be walked
    /// one arrow at a time (2026-12-03).
    pub filter: String,
    /// Index into `filtered_selector_options(focused_field)` — the option the
    /// highlight sits on, which is the one Enter takes.
    pub highlight: usize,
}

impl AgentNewModal {
    pub fn new(
        base_options: Vec<String>,
        provider_options: Vec<String>,
        models_by_provider: Vec<(String, Vec<String>)>,
    ) -> Self {
        // Inject "(inherit)" sentinel as provider option #0.
        let runtime_provider_options = provider_options.clone();
        let mut providers = vec!["(inherit)".to_string()];
        providers.extend(provider_options);
        Self {
            focused_field: AgentFormField::Name,
            name: String::new(),
            base_index: 0,
            base_options,
            base_extra: None,
            provider_index: 0,
            provider_options: providers,
            runtime_provider_options,
            models_by_provider,
            provider_labels: Vec::new(),
            inherited_provider: None,
            model_index: 0,
            model_text: String::new(),
            model_extra: None,
            description: String::new(),
            system_prompt: String::new(),
            effort_index: 0,
            effort_extra: None,
            efforts_by_provider: Vec::new(),
            max_iterations: String::new(),
            cursor: crate::tui::text_utils::FieldCursor::default(),
            error: None,
            editing: None,
            filter: String::new(),
            highlight: 0,
        }
    }

    /// The text of the focused field, when the focus is on one that takes
    /// typed text. A selector, or the read-only name of an existing profile,
    /// has none — and then the cursor keys are not the field's to take.
    fn focused_text_mut(&mut self) -> Option<&mut String> {
        match self.focused_field {
            AgentFormField::Name if self.editing.is_none() => Some(&mut self.name),
            AgentFormField::Model if !self.model_is_dropdown_mode() => Some(&mut self.model_text),
            AgentFormField::Description => Some(&mut self.description),
            AgentFormField::SystemPrompt => Some(&mut self.system_prompt),
            AgentFormField::MaxIterations => Some(&mut self.max_iterations),
            _ => None,
        }
    }

    /// Run one cursor operation on the focused field, if it takes text.
    /// Returns whether the key belonged to a field.
    fn with_cursor(
        &mut self,
        op: impl FnOnce(&mut crate::tui::text_utils::FieldCursor, &mut String),
    ) -> bool {
        let mut cursor = self.cursor.clone();
        let Some(text) = self.focused_text_mut() else {
            return false;
        };
        op(&mut cursor, text);
        self.cursor = cursor;
        true
    }

    /// Put the cursor at the end of the field that now has the focus: entering
    /// a field with the cursor at its start made the first character typed land
    /// in front of what was already there.
    pub fn park_cursor(&mut self) {
        let mut cursor = self.cursor.clone();
        match self.focused_text_mut() {
            Some(text) => cursor.to_end(text),
            None => cursor.to_start(),
        }
        self.cursor = cursor;
    }

    pub fn cursor_left(&mut self) -> bool {
        self.with_cursor(|cursor, text| cursor.left(text))
    }

    pub fn cursor_right(&mut self) -> bool {
        self.with_cursor(|cursor, text| cursor.right(text))
    }

    pub fn cursor_word_left(&mut self) -> bool {
        self.with_cursor(|cursor, text| cursor.word_left(text))
    }

    pub fn cursor_word_right(&mut self) -> bool {
        self.with_cursor(|cursor, text| cursor.word_right(text))
    }

    pub fn cursor_home(&mut self) -> bool {
        self.with_cursor(|cursor, _| cursor.to_start())
    }

    pub fn cursor_end(&mut self) -> bool {
        self.with_cursor(|cursor, text| cursor.to_end(text))
    }

    /// The Delete key: the character after the cursor.
    pub fn delete_forward(&mut self) -> bool {
        self.with_cursor(|cursor, text| {
            cursor.delete(text);
        })
    }

    /// Give the form the effort ladders of the providers it offers, so the
    /// Effort field can be a selector of exactly what the chosen model takes.
    /// Applied after the fields are prefilled, it re-resolves the current pick
    /// by value: the ladder of the saved effort may well be the new one.
    pub fn with_effort_ladders(
        mut self,
        efforts_by_provider: Vec<(String, Vec<(String, Vec<String>)>)>,
    ) -> Self {
        let effort = self.selected_effort();
        self.efforts_by_provider = efforts_by_provider;
        self.set_effort(effort);
        self
    }

    /// Tell the form which provider the session is on, so «(inherit)» can
    /// offer that provider's models. When the form already carries a free-text
    /// model that turns out to be in that list (editing an inherited profile),
    /// it moves back to the dropdown instead of being sent as a loose string.
    /// Whatever was selected stays selected: both the model and the effort are
    /// re-resolved by value, because the ladder they were picked from may be a
    /// different one now that the provider is known.
    pub fn with_inherited_provider(mut self, provider: Option<String>) -> Self {
        let model = self.selected_model();
        let effort = self.selected_effort();
        self.inherited_provider = provider;
        if self.model_is_dropdown_mode() {
            self.set_model(model.as_deref());
        }
        self.set_effort(effort);
        self
    }

    /// The labels the Proveedores screen shows for each provider, so the
    /// selector can name a provider the same way and the filter find it by
    /// either the name or the id. Re-resolved by value, like the other
    /// `with_*` builders: what is selected stays selected.
    pub fn with_provider_labels(mut self, provider_labels: Vec<(String, String)>) -> Self {
        self.provider_labels = provider_labels;
        self.park_highlight();
        self
    }

    /// The options of `field` when it is one of the four selectors, `None` when
    /// it is a field that takes typed text (or the read-only name of an
    /// existing profile).
    pub fn selector_options(&self, field: AgentFormField) -> Option<Vec<String>> {
        match field {
            AgentFormField::Base => Some(self.current_base_options()),
            AgentFormField::Provider => Some(self.provider_options.clone()),
            AgentFormField::Model if self.model_is_dropdown_mode() => {
                Some(self.current_model_options())
            }
            AgentFormField::ReasoningEffort => Some(self.current_effort_options()),
            _ => None,
        }
    }

    /// True when the field with the focus is a list rather than a box to type
    /// in: what is typed narrows it and the arrows walk it.
    pub fn focused_is_selector(&self) -> bool {
        self.selector_options(self.focused_field).is_some()
    }

    /// The label of a provider, when the catalogue gave it one that says more
    /// than the id does.
    pub fn provider_label(&self, provider: &str) -> Option<&str> {
        self.provider_labels
            .iter()
            .find(|(id, _)| id == provider)
            .map(|(_, label)| label.trim())
            .filter(|label| !label.is_empty() && !label.eq_ignore_ascii_case(provider))
    }

    /// `selector_options(field)` narrowed by what has been typed. Every
    /// space-separated word has to appear in the option — its value or, for a
    /// provider, its label — the same rule the other pickers follow.
    pub fn filtered_selector_options(&self, field: AgentFormField) -> Vec<String> {
        let Some(options) = self.selector_options(field) else {
            return Vec::new();
        };
        let fragments: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        if fragments.is_empty() {
            return options;
        }
        options
            .into_iter()
            .filter(|value| {
                let mut haystack = value.to_lowercase();
                if field == AgentFormField::Provider {
                    if let Some(label) = self.provider_label(value) {
                        haystack.push(' ');
                        haystack.push_str(&label.to_lowercase());
                    }
                }
                fragments.iter().all(|fragment| haystack.contains(fragment))
            })
            .collect()
    }

    /// How one option of a selector reads on screen: a provider shows its
    /// label and, in brackets, the id the profile saves; the «(inherit)»
    /// sentinel keeps the word the locale file gives it.
    pub fn selector_display(&self, field: AgentFormField, value: &str, inherit: &str) -> String {
        if value == "(inherit)" {
            return inherit.to_string();
        }
        if field == AgentFormField::Provider {
            if let Some(label) = self.provider_label(value) {
                return format!("{label} ({value})");
            }
        }
        value.to_string()
    }

    /// Where the value of `field` sits in its own option list. It is the index
    /// every selector keeps, so it is also where the highlight parks.
    fn selector_index(&self, field: AgentFormField) -> Option<usize> {
        match field {
            AgentFormField::Base => Some(self.base_index),
            AgentFormField::Provider => Some(self.provider_index),
            AgentFormField::Model if self.model_is_dropdown_mode() => Some(self.model_index),
            AgentFormField::ReasoningEffort => Some(self.effort_index),
            _ => None,
        }
    }

    /// Put the value of the focused selector where `index` says. The model and
    /// the effort belong to the provider and the model, so changing either
    /// starts them over — the same reset ←/→ does.
    fn set_selector_index(&mut self, field: AgentFormField, index: usize) {
        match field {
            AgentFormField::Base => self.base_index = index,
            AgentFormField::Provider => {
                if index != self.provider_index {
                    self.provider_index = index;
                    self.model_index = 0;
                    self.model_extra = None;
                    self.effort_index = 0;
                }
            }
            AgentFormField::Model => {
                if index != self.model_index {
                    self.model_index = index;
                    self.effort_index = 0;
                }
            }
            AgentFormField::ReasoningEffort => self.effort_index = index,
            _ => {}
        }
    }

    /// Put the highlight on the option the field holds, so the arrows start
    /// from where the person is instead of from the top of the list.
    fn park_highlight(&mut self) {
        let len = self.filtered_selector_options(self.focused_field).len();
        let index = self.selector_index(self.focused_field).unwrap_or(0);
        self.highlight = index.min(len.saturating_sub(1));
    }

    /// ↑/↓ in a selector. With something typed they walk what the filter left
    /// — Enter takes the one under the highlight. With nothing typed they do
    /// what ←/→ does, because a highlight nobody can see is a cursor nobody
    /// can follow. Returns whether the focused field is a selector at all, so
    /// a text field keeps its arrows.
    pub fn move_highlight(&mut self, delta: isize) -> bool {
        if !self.focused_is_selector() {
            return false;
        }
        if self.filter.is_empty() {
            return self.cycle_dropdown(delta);
        }
        let len = self.filtered_selector_options(self.focused_field).len();
        if len == 0 {
            self.highlight = 0;
            return true;
        }
        let last = (len - 1) as isize;
        self.highlight = (self.highlight as isize + delta).clamp(0, last) as usize;
        true
    }

    /// Enter in a selector: take the highlighted match and drop the filter.
    /// False when nothing is being filtered — then there is nothing pending
    /// and Enter goes on to save the form, as the footer promises.
    pub fn commit_highlight(&mut self) -> bool {
        if self.filter.is_empty() {
            return false;
        }
        let field = self.focused_field;
        let Some(options) = self.selector_options(field) else {
            return false;
        };
        let filtered = self.filtered_selector_options(field);
        let Some(value) = filtered.get(self.highlight) else {
            // Everything the filter left behind matches nothing: Enter has
            // nothing to take, and must not save a form the person is still
            // narrowing down.
            return true;
        };
        let Some(index) = options.iter().position(|option| option == value) else {
            return false;
        };
        self.set_selector_index(field, index);
        self.filter.clear();
        self.park_highlight();
        true
    }

    /// Esc with something typed: unwind the filter and keep the form open.
    /// True when there was a filter to drop, so the key does not also close
    /// the form.
    pub fn clear_filter(&mut self) -> bool {
        if self.filter.is_empty() {
            return false;
        }
        self.filter.clear();
        self.park_highlight();
        true
    }

    /// What one selector draws in its single line: `< etiqueta >` while
    /// nothing is being filtered, and `filtro▏ · etiqueta (i/n)` while it is —
    /// the filter, the option the highlight is on and how many are left.
    pub fn selector_line(&self, field: AgentFormField, inherit: &str) -> String {
        let Some(options) = self.selector_options(field) else {
            return String::new();
        };
        if self.filter.is_empty() {
            let held = self
                .selector_index(field)
                .and_then(|index| options.get(index));
            return match held.or_else(|| options.first()) {
                Some(value) => format!("< {} >", self.selector_display(field, value, inherit)),
                None => format!("< {inherit} >"),
            };
        }
        let filtered = self.filtered_selector_options(field);
        match filtered.get(self.highlight) {
            Some(value) => format!(
                "{}▏ · {} ({}/{})",
                self.filter,
                self.selector_display(field, value, inherit),
                self.highlight + 1,
                filtered.len()
            ),
            None => format!("{}▏ · (0/0)", self.filter),
        }
    }

    /// Point the Model field at `model`: a listed option, the saved value as
    /// an extra option when the provider has a list that does not include it,
    /// or free text when the provider has no list at all.
    fn set_model(&mut self, model: Option<&str>) {
        self.model_index = 0;
        self.model_extra = None;
        self.model_text.clear();
        let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) else {
            return;
        };
        if let Some(pos) = self
            .current_model_options()
            .iter()
            .position(|option| option == model)
        {
            self.model_index = pos;
        } else if self.model_is_dropdown_mode() {
            self.model_extra = Some(model.to_string());
            self.model_index = self.current_model_options().len() - 1;
        } else {
            self.model_text = model.to_string();
        }
    }

    /// Put the effort selector on `effort`. A value the model's ladder does not
    /// list — an older profile, a catalogue that changed — becomes one more
    /// option instead of being silently dropped on save.
    pub fn set_effort(&mut self, effort: Option<String>) {
        self.effort_index = 0;
        self.effort_extra = None;
        let effort = effort
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let Some(effort) = effort else {
            return;
        };
        if let Some(pos) = self
            .current_effort_options()
            .iter()
            .position(|option| option == &effort)
        {
            self.effort_index = pos;
        } else {
            self.effort_extra = Some(effort);
            self.effort_index = self.current_effort_options().len() - 1;
        }
    }

    /// Build a modal prefilled from an existing profile record, for the
    /// `[e] edit` flow. `base_options`/`provider_options`/`models_by_provider`
    /// are gathered the same way as for `new` (same catalogs). The Name field
    /// starts read-only (`editing` is set) and focus starts on Base rather
    /// than Name.
    pub fn new_for_edit(
        base_options: Vec<String>,
        provider_options: Vec<String>,
        models_by_provider: Vec<(String, Vec<String>)>,
        existing: &NewProfile,
    ) -> Self {
        let mut m = Self::new(base_options, provider_options, models_by_provider);
        m.name = existing
            .display_name
            .clone()
            .unwrap_or_else(|| existing.name.clone());
        m.editing = Some(existing.name.clone());
        m.focused_field = AgentFormField::Base;

        m.set_base(&existing.base);
        if let Some(provider) = existing.provider.as_deref() {
            match m.provider_options.iter().position(|p| p == provider) {
                Some(pos) => m.provider_index = pos,
                // The provider is gone from this runtime. Show it so the
                // person can see what the profile points at; saving will
                // explain it is not available and list the ones that are.
                None => {
                    m.provider_options.push(provider.to_string());
                    m.provider_index = m.provider_options.len() - 1;
                }
            }
        }
        // Model: prefer a dropdown slot matching the existing value; the saved
        // value itself when the list does not have it; free text when the
        // provider has no list at all (see `set_model`).
        m.set_model(existing.model.as_deref());
        m.description = existing.description.clone().unwrap_or_default();
        m.system_prompt = existing.system_prompt.clone().unwrap_or_default();
        m.set_effort(existing.reasoning_effort.clone());
        m.max_iterations = existing
            .max_iterations
            .map(|n| n.to_string())
            .unwrap_or_default();
        // The form opens on Base, so the highlight — what Enter would take and
        // ↑/↓ walk — starts on the base the profile already has.
        m.park_highlight();
        m
    }

    pub fn focus_next(&mut self) {
        self.focused_field = self.focused_field.next();
        if self.editing.is_some() && self.focused_field == AgentFormField::Name {
            self.focused_field = self.focused_field.next();
        }
        // The filter belongs to the field it was typed in: carrying it over
        // would hide most of the next list for a word nobody typed there.
        self.filter.clear();
        self.park_highlight();
        self.park_cursor();
    }

    pub fn focus_prev(&mut self) {
        self.focused_field = self.focused_field.prev();
        if self.editing.is_some() && self.focused_field == AgentFormField::Name {
            self.focused_field = self.focused_field.prev();
        }
        self.filter.clear();
        self.park_highlight();
        self.park_cursor();
    }

    pub fn cycle_dropdown(&mut self, delta: isize) -> bool {
        // ←/→ still change the value (the field titles say so), and a pick
        // made that way has nothing left to filter.
        self.filter.clear();
        let handled = self.cycle_dropdown_value(delta);
        if handled {
            self.park_highlight();
        }
        handled
    }

    fn cycle_dropdown_value(&mut self, delta: isize) -> bool {
        match self.focused_field {
            AgentFormField::Base => {
                let options = self.current_base_options();
                if options.is_empty() {
                    return true;
                }
                let n = options.len() as isize;
                let new = (self.base_index as isize + delta).rem_euclid(n) as usize;
                self.base_index = new;
                true
            }
            AgentFormField::Provider => {
                if self.provider_options.is_empty() {
                    return true;
                }
                let n = self.provider_options.len() as isize;
                let new = (self.provider_index as isize + delta).rem_euclid(n) as usize;
                self.provider_index = new;
                // The model dropdown depends on the selected provider — reset
                // it so a stale index from the previous provider's option list
                // doesn't silently point at the wrong model. The effort follows
                // that model, so it goes back to «(inherit)» with it.
                self.model_index = 0;
                self.model_extra = None;
                self.effort_index = 0;
                true
            }
            AgentFormField::Model => {
                let options = self.current_model_options();
                if options.len() <= 1 {
                    // Only "(inherit)" available — nothing to cycle; free-text
                    // entry is the way to set a model for this provider.
                    return true;
                }
                let n = options.len() as isize;
                let new = (self.model_index as isize + delta).rem_euclid(n) as usize;
                self.model_index = new;
                // The effort ladder is the model's, so the pick starts over.
                self.effort_index = 0;
                true
            }
            AgentFormField::ReasoningEffort => {
                let n = self.current_effort_options().len() as isize;
                let new = (self.effort_index as isize + delta).rem_euclid(n) as usize;
                self.effort_index = new;
                true
            }
            _ => false,
        }
    }

    pub fn type_char(&mut self, c: char) {
        // A selector is narrowed by what is typed, never written into: the
        // four lists used to ignore the keyboard entirely.
        if self.focused_is_selector() {
            self.filter.push(c);
            self.highlight = 0;
            return;
        }
        if self.focused_field == AgentFormField::MaxIterations && !c.is_ascii_digit() {
            return;
        }
        if self.focused_field == AgentFormField::Model && self.model_is_dropdown_mode() {
            return;
        }
        // Where the cursor is, not at the end: the field is a text field.
        let _ = self.with_cursor(move |cursor, text| cursor.insert(text, c));
    }

    /// Text pasted into the focused field, or into the focused selector's
    /// filter. One line, and only what the field takes: exactly as if each
    /// character had been typed, guards included.
    pub fn paste_text(&mut self, text: &str) {
        for c in crate::tui::paste::paste_line(text).chars() {
            self.type_char(c);
        }
    }

    /// Ctrl+Backspace: the word before the cursor in the focused text field —
    /// or, in a selector, the last word of what is being filtered.
    pub fn delete_word(&mut self) {
        if self.focused_is_selector() {
            if crate::tui::list_filter::edit_filter(
                &mut self.filter,
                crate::tui::list_filter::FilterEdit::DeleteWord,
            ) {
                self.highlight = 0;
            }
            return;
        }
        let _ = self.with_cursor(|cursor, text| {
            cursor.delete_word(text);
        });
    }

    pub fn backspace(&mut self) {
        if self.focused_is_selector() {
            if self.filter.pop().is_some() {
                self.highlight = 0;
            }
            return;
        }
        let _ = self.with_cursor(|cursor, text| {
            cursor.backspace(text);
        });
    }

    pub fn selected_base(&self) -> Option<String> {
        let options = self.current_base_options();
        options
            .get(self.base_index)
            .or_else(|| options.first())
            .cloned()
    }

    /// The builtins this binary carries, plus the base the profile already had
    /// when that one is not among them.
    pub fn current_base_options(&self) -> Vec<String> {
        let mut out = self.base_options.clone();
        if let Some(extra) = self.base_extra.as_deref() {
            if !out.iter().any(|option| option == extra) {
                out.push(extra.to_string());
            }
        }
        out
    }

    /// Point the Base field at `base`: a listed option, or the saved value as
    /// one more option when this binary does not have it.
    fn set_base(&mut self, base: &str) {
        self.base_index = 0;
        self.base_extra = None;
        let base = base.trim();
        if base.is_empty() {
            return;
        }
        if let Some(pos) = self
            .base_options
            .iter()
            .position(|option| option == base)
        {
            self.base_index = pos;
        } else {
            self.base_extra = Some(base.to_string());
            self.base_index = self.current_base_options().len() - 1;
        }
    }

    /// Returns None when `(inherit)` is selected.
    pub fn selected_provider(&self) -> Option<&str> {
        let p = self.provider_options.get(self.provider_index)?;
        if p == "(inherit)" {
            None
        } else {
            Some(p.as_str())
        }
    }

    /// Model options for the CURRENTLY selected provider — or the inherited
    /// one when «(inherit)» is selected: `"(inherit)"` plus that provider's
    /// known models (empty when the provider has none cached).
    pub fn current_model_options(&self) -> Vec<String> {
        let mut out = self.provider_model_options();
        if let Some(extra) = self.model_extra.as_deref() {
            if !out.iter().any(|option| option == extra) {
                out.push(extra.to_string());
            }
        }
        out
    }

    /// The provider's own list, without the saved value the list lacks: this
    /// is what decides whether the field is a selector or free text, so an
    /// extra option cannot turn a list-less provider into a dropdown.
    fn provider_model_options(&self) -> Vec<String> {
        let mut out = vec!["(inherit)".to_string()];
        let provider = self
            .selected_provider()
            .or(self.inherited_provider.as_deref());
        if let Some(provider) = provider {
            if let Some(entry) = self
                .models_by_provider
                .iter()
                .find(|entry| entry.0.as_str() == provider)
            {
                out.extend(entry.1.iter().cloned());
            }
        }
        out
    }

    /// True when the selected provider has a known model list to cycle
    /// through (Base/Provider-style dropdown). False means the Model field is
    /// free text instead (see field docs on `model_text`).
    pub fn model_is_dropdown_mode(&self) -> bool {
        self.provider_model_options().len() > 1
    }

    /// Returns None for "(inherit)"/empty free text — meaning "use the
    /// provider's default model".
    pub fn selected_model(&self) -> Option<String> {
        if self.model_is_dropdown_mode() {
            let options = self.current_model_options();
            let m = options.get(self.model_index)?;
            if m == "(inherit)" {
                None
            } else {
                Some(m.clone())
            }
        } else {
            let t = self.model_text.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
    }

    /// The effort levels the chosen model declares, `None` when the catalogue
    /// says nothing about it (or no model is chosen yet).
    pub fn model_effort_ladder(&self) -> Option<Vec<String>> {
        let provider = self
            .selected_provider()
            .or(self.inherited_provider.as_deref())?;
        let model = self.selected_model()?;
        let (_, models) = self
            .efforts_by_provider
            .iter()
            .find(|(id, _)| id == provider)?;
        let (_, values) = models.iter().find(|(id, _)| id == &model)?;
        Some(values.clone())
    }

    /// Effort options for the CURRENT model, `"(inherit)"` first. When the
    /// catalogue does not list the model's levels, the generic ones `/effort`
    /// accepts are offered — a closed list either way, never a box to type in.
    pub fn current_effort_options(&self) -> Vec<String> {
        let mut out = vec!["(inherit)".to_string()];
        match self.model_effort_ladder() {
            Some(values) => out.extend(values),
            None => out.extend(GENERIC_EFFORT_LEVELS.iter().map(|value| value.to_string())),
        }
        if let Some(extra) = self.effort_extra.as_deref() {
            if !out.iter().any(|option| option == extra) {
                out.push(extra.to_string());
            }
        }
        out
    }

    /// The effort to store. `None` for «(heredar)»: the profile writes no key
    /// and keeps following whatever the agent was set to.
    pub fn selected_effort(&self) -> Option<String> {
        let options = self.current_effort_options();
        let value = options.get(self.effort_index)?;
        if value == "(inherit)" {
            None
        } else {
            Some(value.clone())
        }
    }
}

/// The reasoning-effort vocabulary the request accepts, for a model the
/// catalogue does not describe. The same levels `/effort` offers there.
const GENERIC_EFFORT_LEVELS: &[&str] =
    &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The catalogue key a `/models` row goes by: its name on screen and in the
/// title of a borrowed picker.
pub fn task_slot_key(slot: crate::tui::task_models::TaskSlot) -> &'static str {
    match slot {
        crate::tui::task_models::TaskSlot::Title => "task-slot-title",
        crate::tui::task_models::TaskSlot::WebFilter => "task-slot-web-filter",
        crate::tui::task_models::TaskSlot::Vision => "task-slot-vision",
        crate::tui::task_models::TaskSlot::Recap => "task-slot-recap",
        crate::tui::task_models::TaskSlot::Review => "task-slot-review",
        crate::tui::task_models::TaskSlot::Compaction => "task-slot-compaction",
        crate::tui::task_models::TaskSlot::Decision => "task-slot-decision",
        crate::tui::task_models::TaskSlot::Default => "task-slot-default",
    }
}

/// The row name in the interface language. Every slot now reads from the
/// catalogue: the rows that predate the i18n migration («Título», «Filtro web»,
/// «Visión») kept their Spanish names in an English interface for too long.
pub fn task_slot_display(app: &App, slot: crate::tui::task_models::TaskSlot) -> String {
    i18n::t_simple(&app.lang, task_slot_key(slot)).to_string()
}

/// The `/models` per-task modal: three rows (Título, Filtro web, Visión), two
/// columns (provider, model). Which mode the modal was opened in is carried as
/// a bool plus a header string — the option lists arrive prebuilt
/// (`task_model_options`), so this struct never learns where they came from.
#[derive(Clone, Debug)]
pub struct TaskModelsModal {
    pub rows: Vec<crate::tui::task_models::TaskSlot>,
    pub selected: usize,
    /// Per-row index into `provider_options[row]`; 0 is `"(heredado)"` (unset).
    pub provider_index: Vec<usize>,
    /// Per-row index into the dropdown model list; only used when the selected
    /// provider has a cached model list (see `model_is_dropdown_mode`).
    pub model_index: Vec<usize>,
    /// Per-row free-typed model name, used when the selected provider has no
    /// known model list — same fallback as `AgentNewModal`.
    pub model_text: Vec<String>,
    /// Per-row saved model the provider's list does not contain, kept as one
    /// more option of the row's selector for the same reason as
    /// `AgentNewModal::model_extra`: otherwise the row read «(heredado)» and
    /// the next save dropped the model.
    pub model_extra: Vec<Option<String>>,
    pub provider_options: Vec<Vec<String>>,
    pub models_by_provider: Vec<Vec<(String, Vec<String>)>>,
    pub is_server: bool,
    pub header: String,
    pub error: Option<String>,
}

impl TaskModelsModal {
    pub fn new(
        is_server: bool,
        header: String,
        options: Vec<(Vec<String>, Vec<(String, Vec<String>)>)>,
    ) -> Self {
        let rows = crate::tui::task_models::TaskSlot::ALL.to_vec();
        let mut provider_options = Vec::with_capacity(rows.len());
        let mut models_by_provider = Vec::with_capacity(rows.len());
        for i in 0..rows.len() {
            let (providers, models) = options
                .get(i)
                .cloned()
                .unwrap_or_else(|| (vec!["(heredado)".to_string()], vec![]));
            provider_options.push(providers);
            models_by_provider.push(models);
        }
        let n = rows.len();
        Self {
            rows,
            selected: 0,
            provider_index: vec![0; n],
            model_index: vec![0; n],
            model_text: vec![String::new(); n],
            model_extra: vec![None; n],
            provider_options,
            models_by_provider,
            is_server,
            header,
            error: None,
        }
    }

    pub fn select_previous(&mut self) {
        if !self.rows.is_empty() {
            self.selected = (self.selected + self.rows.len() - 1) % self.rows.len();
        }
    }

    pub fn select_next(&mut self) {
        if !self.rows.is_empty() {
            self.selected = (self.selected + 1) % self.rows.len();
        }
    }

    pub fn cycle_provider(&mut self, delta: i32) {
        let Some(options) = self.provider_options.get(self.selected) else {
            return;
        };
        if options.is_empty() {
            return;
        }
        let n = options.len() as i32;
        let new = (self.provider_index[self.selected] as i32 + delta).rem_euclid(n) as usize;
        self.provider_index[self.selected] = new;
        // The model dropdown depends on the selected provider — reset it so a
        // stale index from the previous provider's list can't silently point at
        // an unrelated model (same reasoning as `AgentNewModal::cycle_dropdown`).
        self.model_index[self.selected] = 0;
        self.model_text[self.selected].clear();
        if let Some(extra) = self.model_extra.get_mut(self.selected) {
            *extra = None;
        }
    }

    /// Backspace on a row: back to `(heredado)` — nothing is destroyed, the
    /// row simply stops asking (and saving removes the stored key entirely).
    pub fn clear_selected_row(&mut self) {
        self.provider_index[self.selected] = 0;
        self.model_index[self.selected] = 0;
        self.model_text[self.selected].clear();
        if let Some(extra) = self.model_extra.get_mut(self.selected) {
            *extra = None;
        }
    }

    /// Type into the model cell, only when the selected provider has no cached
    /// model list (free-text mode).
    pub fn type_char(&mut self, c: char) {
        if !self.model_is_dropdown_mode() {
            self.model_text[self.selected].push(c);
        }
    }

    /// Paste into the model cell (same condition as typing). A model id is one
    /// token: whitespace and line breaks that came with the paste are dropped.
    pub fn paste(&mut self, text: &str) {
        if !self.model_is_dropdown_mode() {
            let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            self.model_text[self.selected].push_str(&clean);
        }
    }

    /// The selected provider id for a row. `None` for the two words this modal
    /// invents — «(heredado)» and the recap's «(apagado)» — because neither is
    /// a provider and neither may be stored as one.
    pub fn provider_for(&self, row: usize) -> Option<String> {
        self.provider_options
            .get(row)?
            .get(self.provider_index[row])
            .filter(|id| !crate::tui::task_models::is_row_sentinel(id))
            .cloned()
    }

    /// The provider column's entry for a row exactly as it stands, sentinel
    /// included: what the row IS, which is what a borrowed picker marks as
    /// current. `provider_for` cannot answer that — it drops the sentinels.
    pub fn provider_label_for(&self, row: usize) -> Option<String> {
        self.provider_options
            .get(row)?
            .get(*self.provider_index.get(row)?)
            .cloned()
    }

    /// The selected provider id for the highlighted row.
    /// Test-only: the modal's own code asks `provider_for`, and nothing else
    /// wants the highlighted row's provider by name.
    #[cfg(test)]
    pub fn selected_provider(&self) -> Option<String> {
        self.provider_for(self.selected)
    }

    pub fn current_model_options_for(&self, row: usize) -> Vec<String> {
        let provider = self.provider_for(row);
        let mut out = self.model_options_for_provider(row, provider.as_deref());
        if let Some(extra) = self.model_extra.get(row).and_then(Option::as_deref) {
            if !out.iter().any(|option| option == extra) {
                out.push(extra.to_string());
            }
        }
        out
    }

    /// The model list a row would offer for `provider` (`None` = inherited),
    /// whether or not that is the row's current provider.
    pub fn model_options_for_provider(&self, row: usize, provider: Option<&str>) -> Vec<String> {
        let mut out = vec!["(heredado)".to_string()];
        if let Some(provider) = provider {
            if let Some(options) = self.models_by_provider.get(row) {
                if let Some((_, models)) = options.iter().find(|(id, _)| id == provider) {
                    out.extend(models.iter().cloned());
                }
            }
        }
        out
    }

    /// Put a provider and a model into a row, the way a borrow of the pickers
    /// leaves it. `model` that is not in the provider's cached list becomes one
    /// more option of the selector when the provider has a list, and free text
    /// when it does not — the same two cases as `AgentNewModal::set_model`.
    pub fn set_row(&mut self, row: usize, provider: Option<&str>, model: Option<&str>) {
        let Some(providers) = self.provider_options.get(row) else {
            return;
        };
        self.provider_index[row] = provider
            .and_then(|wanted| providers.iter().position(|id| id == wanted))
            .unwrap_or(0);
        self.model_index[row] = 0;
        self.model_text[row].clear();
        if let Some(extra) = self.model_extra.get_mut(row) {
            *extra = None;
        }
        if let Some(model) = model {
            let offered = self.model_options_for_provider(row, provider);
            match offered.iter().position(|id| id == model) {
                Some(position) => self.model_index[row] = position,
                None if offered.len() > 1 => {
                    self.model_extra[row] = Some(model.to_string());
                    self.model_index[row] = self.current_model_options_for(row).len() - 1;
                }
                None => self.model_text[row] = model.to_string(),
            }
        }
    }

    pub fn model_is_dropdown_mode_for(&self, row: usize) -> bool {
        self.current_model_options_for(row).len() > 1
    }

    pub fn model_is_dropdown_mode(&self) -> bool {
        self.model_is_dropdown_mode_for(self.selected)
    }

    /// The chosen model for a row: the dropdown slot when there is one, else
    /// the free text. `None` means "no preference" (inherited).
    pub fn selected_model_for(&self, row: usize) -> Option<String> {
        if self.model_is_dropdown_mode_for(row) {
            let options = self.current_model_options_for(row);
            let model = options.get(self.model_index[row])?;
            if model == crate::tui::task_models::INHERITED {
                None
            } else {
                Some(model.clone())
            }
        } else {
            let text = self.model_text[row].trim();
            if text.is_empty() {
                None
            } else {
                Some(text.to_string())
            }
        }
    }

    /// The chosen model for the highlighted row.
    /// Test-only: the picker fills the row from `selected_model_for`.
    #[cfg(test)]
    pub fn selected_model(&self) -> Option<String> {
        self.selected_model_for(self.selected)
    }

    /// What the model cell of a row displays: the picked value, or a dash when
    /// the row inherits.
    ///
    /// The dash is not a lie: it says «nothing pinned here», which is true both
    /// for «(heredado)» and for the recap's «(apagado)». What it never does is
    /// print a model that is not the one selected — a row sitting on a sentinel
    /// whose index is not 0 (the recap's «off», when the recap is on) must not
    /// show the model it was on before.
    pub fn model_cell(&self, row: usize) -> String {
        if self.provider_index[row] == 0
            || self
                .provider_label_for(row)
                .is_some_and(|label| crate::tui::task_models::is_row_sentinel(&label))
        {
            return "—".to_string();
        }
        if self.model_is_dropdown_mode_for(row) {
            self.current_model_options_for(row)
                .get(self.model_index[row])
                .cloned()
                .unwrap_or_else(|| "—".to_string())
        } else if self.model_text[row].trim().is_empty() {
            "—".to_string()
        } else {
            self.model_text[row].trim().to_string()
        }
    }
}

/// Render `/rewind`: the conversation's messages, and then the question of what
/// goes back — only the conversation, or the files too.
pub fn render_rewind_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(70, 70, f.area());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_ref() {
        Some(AppModal::RewindPicker(m)) => m.clone(),
        _ => return,
    };

    f.render_widget(Clear, area);

    if let Some(entry) = modal.confirming_entry() {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(format!(" {} ", tr!(app, "rewind-scope-title")))
            .border_style(Style::default().fg(theme.primary));
        f.render_widget(block, area);

        let inner = area.inner(ratatui::layout::Margin {
            vertical: 1,
            horizontal: 2,
        });
        let removed = modal
            .entries
            .iter()
            .filter(|candidate| candidate.index >= entry.index)
            .count();
        // The question is three rows and a list of three answers: the list is
        // the second chunk, so it says where its rows landed and the pointer
        // answers there like everywhere else.
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3), // the message and what will go
                Constraint::Length(crate::tui::app_rewind_picker::RewindScope::ALL.len() as u16),
                Constraint::Min(0), // the hint
            ])
            .split(inner);
        f.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    summarize_rewind_entry(entry),
                    Style::default()
                        .fg(theme.primary)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(Span::raw(
                    tr!(app, "rewind-scope-summary", count = removed).to_string(),
                )),
            ])
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: false }),
            chunks[0],
        );

        let items: Vec<ListItem> = [
            "rewind-scope-conversation",
            "rewind-scope-conversation-and-files",
            "rewind-scope-files-only",
        ]
        .iter()
        .enumerate()
        .map(|(index, key)| {
            let selected = index == modal.scope;
            let style = if selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg)
            };
            ListItem::new(Line::from(Span::styled(
                format!(
                    " {} {}",
                    if selected { "●" } else { "○" },
                    i18n::t_simple(&app.lang, key)
                ),
                style,
            )))
            .style(style)
        })
        .collect();

        app.modal_list = Some(crate::tui::list_view::draw(
            f,
            chunks[1],
            items,
            1,
            modal.scope,
            &mut app.modal_scroll,
            &mut app.modal_list_seen,
        ));

        f.render_widget(
            Paragraph::new(tr!(app, "rewind-scope-hint").to_string())
                .style(Style::default().fg(theme.fg_dim)),
            chunks[2],
        );
        return;
    }

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", tr!(app, "rewind-modal-title")))
        .border_style(Style::default().fg(theme.primary));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Min(0),    // List
            Constraint::Length(1), // Hint footer
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(tr!(app, "rewind-subtitle").to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let items: Vec<ListItem> = modal
        .entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let is_selected = index == modal.selected;
            let row_style = if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg)
            };
            // The mark and the role are dimmed on a plain row; on the
            // SELECTED one they take the row's own foreground — gray over the
            // selection background does not read (lote 252).
            let meta_style = if is_selected {
                Style::default().fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg_dim)
            };
            let (mark, key) = match entry.role {
                blazer_common::MessageRole::User => ("›", "rewind-role-user"),
                _ => ("‹", "rewind-role-assistant"),
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{} {:>3} ", mark, entry.index), meta_style),
                Span::styled(
                    format!("{} ", i18n::t_simple(&app.lang, key)),
                    meta_style,
                ),
                Span::raw(summarize_rewind_entry(entry)),
            ]))
            .style(row_style)
        })
        .collect();

    // Through the shared list, so the pointer answers on the row it is over
    // and a click chooses that message, as Enter does (lote 73).
    app.modal_list = Some(crate::tui::list_view::draw(
        f,
        chunks[1],
        items,
        1,
        modal.selected,
        &mut app.modal_scroll,
        &mut app.modal_list_seen,
    ));

    f.render_widget(
        Paragraph::new(tr!(app, "rewind-nav-hint").to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[2],
    );
}

/// One line for a message: its first line, cut, with the rest marked as
/// dropped.
fn summarize_rewind_entry(entry: &crate::tui::app_rewind_picker::RewindEntry) -> String {
    let first = entry
        .text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let line = crate::tui::utils::truncate_inline(first, 96);
    let more = entry.text.lines().filter(|l| !l.trim().is_empty()).count() > 1;
    if more {
        format!("{line} …")
    } else {
        line
    }
}

/// Render `/tools`: one row per switch, with its state read live so a flipped
/// switch never shows the old value.
pub fn render_tools_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(70, 60, f.area());
    app.modal_rendered_area = Some(area);

    let selected = match app.modal.as_ref() {
        Some(AppModal::Tools(modal)) => modal.selected,
        _ => return,
    };
    let switches = app.tools_switches();

    f.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", tr!(app, "tools-title")))
        .border_style(Style::default().fg(theme.primary));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(tr!(app, "tools-subtitle").to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let items: Vec<ListItem> = switches
        .iter()
        .enumerate()
        .map(|(index, switch)| {
            let state_key = if switch.on {
                "tools-state-on"
            } else {
                "tools-state-off"
            };
            let line = i18n::t(
                &app.lang,
                "tools-line",
                &[
                    ("mark", &if switch.on { "●" } else { "○" }),
                    (
                        "label",
                        &i18n::t_simple(&app.lang, switch.label_key).to_string(),
                    ),
                    ("state", &i18n::t_simple(&app.lang, state_key).to_string()),
                ],
            );
            ListItem::new(Line::from(Span::raw(line.to_string()))).style(if index == selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg)
            })
        })
        .collect();

    // The shared list: the pointer marks a switch and a click flips it, as
    // Enter does (lote 73).
    app.modal_list = Some(crate::tui::list_view::draw(
        f,
        chunks[1],
        items,
        1,
        selected,
        &mut app.modal_scroll,
        &mut app.modal_list_seen,
    ));

    f.render_widget(
        Paragraph::new(tr!(app, "tools-nav-hint").to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[2],
    );
}

/// Where a picker sends what was chosen. The provider and model lists are
/// shared between the session's active model (`/provider`, `/model`) and a
/// `/models` row, which is why the choice cannot be applied by the picker
/// itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickerTarget {
    /// The session's active provider/model.
    Active,
    /// The `/models` row that opened the picker.
    TaskRow,
}

#[derive(Clone)]
pub struct ModelPickerModal {
    pub title: String,
    pub subtitle: String,
    pub all_models: Vec<String>,
    /// Human label per entry of `all_models`, same length and order. `None`
    /// means the catalog has nothing for that id, so the id is all we can show.
    pub model_labels: Vec<Option<String>>,
    /// What each entry of `all_models` is known to take and do, same length and
    /// order (`vision`, `audio`, `video`, `tools`, `reasoning`). Empty for a
    /// model nobody describes — a row that says nothing, rather than one that
    /// claims «no» (lote 190).
    ///
    /// Filled when the picker opens, like `model_labels`: the catalogue load
    /// behind it is not something a frame can afford.
    pub model_capabilities: Vec<Vec<String>>,
    /// What this selector is for (lote 195): only models of this kind are
    /// offered — chat for `/model` and the agents, image or video for the
    /// generation tiers, transcription for the ear, speech for the voice. A
    /// model nobody describes is offered by the chat selector only, marked
    /// «unknown type»: hiding a model that probably chats is worse than
    /// offering a guess the row admits to.
    pub kind: blazer_common::llm::ModelKind,
    /// The kind of each entry of `all_models`, same length and order. `None`
    /// means nobody describes it (no hand-written kind, no catalogue entry
    /// that states one, no declaration from the provider).
    pub model_kinds: Vec<Option<blazer_common::llm::ModelKind>>,
    /// «Show all»: the way out when the kind resolved for a model is wrong —
    /// a provider that declares nothing, or a model newer than every table.
    /// The list is then the whole provider list, each row with its kind.
    pub show_all: bool,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
    pub target: PickerTarget,
    /// The effort step, when the model the person just applied has a ladder to
    /// choose from (lote 191, decision 7). The same modal keeps the keyboard,
    /// so choosing a level does not close one selector and open another; Esc
    /// steps back to the model list.
    pub effort: Option<ModelPickerEffortStep>,
}

/// The ladder of the model the picker has just applied, as its second step.
#[derive(Clone, Debug)]
pub struct ModelPickerEffortStep {
    pub provider_id: String,
    pub model: String,
    /// The line that names the pair and the effort in force, in the words
    /// `/effort` uses for the same pair.
    pub subtitle: String,
    /// Same rows the standalone `/effort` selector draws, same order.
    pub options: Vec<EffortPickerOption>,
    /// Index into `options`.
    pub selected: usize,
}

impl ModelPickerModal {
    /// How many models the kind left out: what «mostrar todos» would add.
    pub fn hidden_by_kind(&self) -> usize {
        self.all_models.len() - self.offered_indices().len()
    }

    /// The indices this selector may offer: its own kind, plus the unknown
    /// ones for chat. `show_all` returns the whole list.
    pub fn offered_indices(&self) -> Vec<usize> {
        (0..self.all_models.len())
            .filter(|index| {
                self.show_all
                    || self
                        .kind
                        .offers(self.model_kinds.get(*index).copied().flatten())
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HelpCategory {
    Comando,
    Modo,
    Atajo,
    Herramienta,
    Concepto,
}

impl HelpCategory {
    pub fn tag_key(&self) -> &'static str {
        match self {
            HelpCategory::Comando => "help-cat-comando",
            HelpCategory::Modo => "help-cat-modo",
            HelpCategory::Atajo => "help-cat-atajo",
            HelpCategory::Herramienta => "help-cat-herramienta",
            HelpCategory::Concepto => "help-cat-concepto",
        }
    }

    pub fn filter_token(&self) -> &'static str {
        match self {
            HelpCategory::Comando => "comando",
            HelpCategory::Modo => "modo",
            HelpCategory::Atajo => "atajo",
            HelpCategory::Herramienta => "herramienta",
            HelpCategory::Concepto => "concepto",
        }
    }
}

#[derive(Clone)]
pub struct HelpEntry {
    pub category: HelpCategory,
    pub title_key: &'static str,
    pub summary_key: &'static str,
    pub detail_key: &'static str,
    /// The order this entry launches, written down here and never guessed from
    /// a translated title. A title naming two orders in one line used to be
    /// read as the first token, so the `/take` row ran another order.
    pub command: Option<&'static str>,
}

#[derive(Clone)]
pub struct HelpModal {
    pub all: Vec<HelpEntry>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
    pub detail_open: bool,
    /// The order that asked before running, and is waiting for the second
    /// Ctrl+E. `None` unless an order that throws something away is armed: the
    /// help of 03-12 runs only on request, and something irreversible asks
    /// twice.
    pub pending_run: Option<String>,
}

pub fn help_entries() -> Vec<HelpEntry> {
    vec![
        // Commands
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-dictation-title",
            summary_key: "help-cmd-dictation-summary",
            detail_key: "help-cmd-dictation-detail",
            command: Some("/dictation"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-clear-title",
            summary_key: "help-cmd-clear-summary",
            detail_key: "help-cmd-clear-detail",
            command: Some("/clear"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-new-title",
            summary_key: "help-cmd-new-summary",
            detail_key: "help-cmd-new-detail",
            command: Some("/new"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-sessions-title",
            summary_key: "help-cmd-sessions-summary",
            detail_key: "help-cmd-sessions-detail",
            command: Some("/sessions"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-compact-title",
            summary_key: "help-cmd-compact-summary",
            detail_key: "help-cmd-compact-detail",
            command: Some("/compact"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-mcp-title",
            summary_key: "help-cmd-mcp-summary",
            detail_key: "help-cmd-mcp-detail",
            command: Some("/mcp"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-mode-title",
            summary_key: "help-cmd-mode-summary",
            detail_key: "help-cmd-mode-detail",
            command: Some("/mode"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-model-title",
            summary_key: "help-cmd-model-summary",
            detail_key: "help-cmd-model-detail",
            command: Some("/model"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-effort-title",
            summary_key: "help-cmd-effort-summary",
            detail_key: "help-cmd-effort-detail",
            command: Some("/effort"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-generation-title",
            summary_key: "help-cmd-generation-summary",
            detail_key: "help-cmd-generation-detail",
            command: Some("/generation"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-search-title",
            summary_key: "help-cmd-search-summary",
            detail_key: "help-cmd-search-detail",
            command: Some("/search"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-provider-title",
            summary_key: "help-cmd-provider-summary",
            detail_key: "help-cmd-provider-detail",
            command: Some("/provider"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-server-title",
            summary_key: "help-cmd-server-summary",
            detail_key: "help-cmd-server-detail",
            command: Some("/server"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-login-title",
            summary_key: "help-cmd-login-summary",
            detail_key: "help-cmd-login-detail",
            command: Some("/login"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-link-title",
            summary_key: "help-cmd-link-summary",
            detail_key: "help-cmd-link-detail",
            command: Some("/link"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-sync-title",
            summary_key: "help-cmd-sync-summary",
            detail_key: "help-cmd-sync-detail",
            command: Some("/sync"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-thinking-title",
            summary_key: "help-cmd-thinking-summary",
            detail_key: "help-cmd-thinking-detail",
            command: Some("/thinking"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-attach-title",
            summary_key: "help-cmd-attach-summary",
            detail_key: "help-cmd-attach-detail",
            command: Some("/attach"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-rewind-title",
            summary_key: "help-cmd-rewind-summary",
            detail_key: "help-cmd-rewind-detail",
            command: Some("/rewind"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-fork-title",
            summary_key: "help-cmd-fork-summary",
            detail_key: "help-cmd-fork-detail",
            command: Some("/fork"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-btw-title",
            summary_key: "help-cmd-btw-summary",
            detail_key: "help-cmd-btw-detail",
            command: Some("/btw"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-take-title",
            summary_key: "help-cmd-take-summary",
            detail_key: "help-cmd-take-detail",
            command: Some("/take"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-peers-title",
            summary_key: "help-cmd-peers-summary",
            detail_key: "help-cmd-peers-detail",
            command: Some("/peers"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-tools-title",
            summary_key: "help-cmd-tools-summary",
            detail_key: "help-cmd-tools-detail",
            command: Some("/tools"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-coauthor-title",
            summary_key: "help-cmd-coauthor-summary",
            detail_key: "help-cmd-coauthor-detail",
            command: Some("/coauthor"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-ask-title",
            summary_key: "help-cmd-ask-summary",
            detail_key: "help-cmd-ask-detail",
            command: Some("/ask"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-computer-use-title",
            summary_key: "help-cmd-computer-use-summary",
            detail_key: "help-cmd-computer-use-detail",
            command: Some("/computer-use"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-goal-title",
            summary_key: "help-cmd-goal-summary",
            detail_key: "help-cmd-goal-detail",
            command: Some("/goal"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-extras-title",
            summary_key: "help-cmd-extras-summary",
            detail_key: "help-cmd-extras-detail",
            command: Some("/extras"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-permissions-title",
            summary_key: "help-cmd-permissions-summary",
            detail_key: "help-cmd-permissions-detail",
            command: Some("/permisos"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-browser-title",
            summary_key: "help-cmd-browser-summary",
            detail_key: "help-cmd-browser-detail",
            command: Some("/browser"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-script-title",
            summary_key: "help-cmd-script-summary",
            detail_key: "help-cmd-script-detail",
            command: Some("/script"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-lang-title",
            summary_key: "help-cmd-lang-summary",
            detail_key: "help-cmd-lang-detail",
            command: Some("/lang"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-remote-title",
            summary_key: "help-cmd-remote-summary",
            detail_key: "help-cmd-remote-detail",
            command: Some("/remote"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-deck-title",
            summary_key: "help-cmd-deck-summary",
            detail_key: "help-cmd-deck-detail",
            command: Some("/deck"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-help-title",
            summary_key: "help-cmd-help-summary",
            detail_key: "help-cmd-help-detail",
            command: Some("/help"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-exa-title",
            summary_key: "help-cmd-exa-summary",
            detail_key: "help-cmd-exa-detail",
            command: Some("/exa"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-sk-title",
            summary_key: "help-cmd-sk-summary",
            detail_key: "help-cmd-sk-detail",
            command: Some("/sk"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-status-title",
            summary_key: "help-cmd-status-summary",
            detail_key: "help-cmd-status-detail",
            command: Some("/status"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-recap-title",
            summary_key: "help-cmd-recap-summary",
            detail_key: "help-cmd-recap-detail",
            command: Some("/recap"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-review-title",
            summary_key: "help-cmd-review-summary",
            detail_key: "help-cmd-review-detail",
            command: Some("/review"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-key-title",
            summary_key: "help-cmd-key-summary",
            detail_key: "help-cmd-key-detail",
            command: Some("/key"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-cost-title",
            summary_key: "help-cmd-cost-summary",
            detail_key: "help-cmd-cost-detail",
            command: Some("/cost"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-todo-title",
            summary_key: "help-cmd-todo-summary",
            detail_key: "help-cmd-todo-detail",
            command: Some("/todo"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-skills-title",
            summary_key: "help-cmd-skills-summary",
            detail_key: "help-cmd-skills-detail",
            command: Some("/skills"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-skill-title",
            summary_key: "help-cmd-skill-summary",
            detail_key: "help-cmd-skill-detail",
            command: Some("/skill"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-probe-title",
            summary_key: "help-cmd-probe-summary",
            detail_key: "help-cmd-probe-detail",
            command: Some("/probe"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-usage-title",
            summary_key: "help-cmd-usage-summary",
            detail_key: "help-cmd-usage-detail",
            command: Some("/usage"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-context-title",
            summary_key: "help-cmd-context-summary",
            detail_key: "help-cmd-context-detail",
            command: Some("/context"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-maxoutput-title",
            summary_key: "help-cmd-maxoutput-summary",
            detail_key: "help-cmd-maxoutput-detail",
            command: Some("/maxoutput"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-toolmode-title",
            summary_key: "help-cmd-toolmode-summary",
            detail_key: "help-cmd-toolmode-detail",
            command: Some("/toolmode"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-models-title",
            summary_key: "help-cmd-models-summary",
            detail_key: "help-cmd-models-detail",
            command: Some("/models"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-agents-title",
            summary_key: "help-cmd-agents-summary",
            detail_key: "help-cmd-agents-detail",
            command: Some("/agents"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-workspace-title",
            summary_key: "help-cmd-workspace-summary",
            detail_key: "help-cmd-workspace-detail",
            command: Some("/workspace"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-theme-title",
            summary_key: "help-cmd-theme-summary",
            detail_key: "help-cmd-theme-detail",
            command: Some("/theme"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-apiformat-title",
            summary_key: "help-cmd-apiformat-summary",
            detail_key: "help-cmd-apiformat-detail",
            command: Some("/apiformat"),
        },
        HelpEntry {
            category: HelpCategory::Comando,
            title_key: "help-cmd-matrix-title",
            summary_key: "help-cmd-matrix-summary",
            detail_key: "help-cmd-matrix-detail",
            command: Some("/matrix"),
        },
        // Modes
        HelpEntry {
            category: HelpCategory::Modo,
            title_key: "help-mode-chat-title",
            summary_key: "help-mode-chat-summary",
            detail_key: "help-mode-chat-detail",
            command: Some("/mode chat"),
        },
        HelpEntry {
            category: HelpCategory::Modo,
            title_key: "help-mode-ask-title",
            summary_key: "help-mode-ask-summary",
            detail_key: "help-mode-ask-detail",
            command: Some("/mode ask"),
        },
        HelpEntry {
            category: HelpCategory::Modo,
            title_key: "help-mode-edit-title",
            summary_key: "help-mode-edit-summary",
            detail_key: "help-mode-edit-detail",
            command: Some("/mode edit"),
        },
        HelpEntry {
            category: HelpCategory::Modo,
            title_key: "help-mode-auto-title",
            summary_key: "help-mode-auto-summary",
            detail_key: "help-mode-auto-detail",
            command: Some("/mode auto"),
        },
        HelpEntry {
            category: HelpCategory::Modo,
            title_key: "help-mode-plan-title",
            summary_key: "help-mode-plan-summary",
            detail_key: "help-mode-plan-detail",
            command: Some("/mode plan"),
        },
        HelpEntry {
            category: HelpCategory::Modo,
            title_key: "help-mode-yolo-title",
            summary_key: "help-mode-yolo-summary",
            detail_key: "help-mode-yolo-detail",
            command: Some("/mode yolo"),
        },
        // Shortcuts
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-click-title",
            summary_key: "help-key-ctrl-click-summary",
            detail_key: "help-key-ctrl-click-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-enter-title",
            summary_key: "help-key-enter-summary",
            detail_key: "help-key-enter-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-d-title",
            summary_key: "help-key-ctrl-d-summary",
            detail_key: "help-key-ctrl-d-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-shift-enter-title",
            summary_key: "help-key-shift-enter-summary",
            detail_key: "help-key-shift-enter-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-enter-title",
            summary_key: "help-key-ctrl-enter-summary",
            detail_key: "help-key-ctrl-enter-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-shift-enter-title",
            summary_key: "help-key-ctrl-shift-enter-summary",
            detail_key: "help-key-ctrl-shift-enter-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-alt-up-title",
            summary_key: "help-key-alt-up-summary",
            detail_key: "help-key-alt-up-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-bang-steer-title",
            summary_key: "help-key-bang-steer-summary",
            detail_key: "help-key-bang-steer-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-bang-reminder-title",
            summary_key: "help-key-bang-reminder-summary",
            detail_key: "help-key-bang-reminder-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-esc-title",
            summary_key: "help-key-esc-summary",
            detail_key: "help-key-esc-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-c-title",
            summary_key: "help-key-ctrl-c-summary",
            detail_key: "help-key-ctrl-c-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-up-down-title",
            summary_key: "help-key-up-down-summary",
            detail_key: "help-key-up-down-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-up-down-title",
            summary_key: "help-key-ctrl-up-down-summary",
            detail_key: "help-key-ctrl-up-down-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-r-title",
            summary_key: "help-key-ctrl-r-summary",
            detail_key: "help-key-ctrl-r-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-s-title",
            summary_key: "help-key-ctrl-s-summary",
            detail_key: "help-key-ctrl-s-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-1-2-3-title",
            summary_key: "help-key-1-2-3-summary",
            detail_key: "help-key-1-2-3-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-alt-w-title",
            summary_key: "help-key-alt-w-summary",
            detail_key: "help-key-alt-w-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-tab-title",
            summary_key: "help-key-tab-summary",
            detail_key: "help-key-tab-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-shift-tab-title",
            summary_key: "help-key-shift-tab-summary",
            detail_key: "help-key-shift-tab-detail",
            command: None,
        },
        // The panels' chord since 07-12: Shift+Tab rotates the mode now, and
        // what it used to do for the sub-agents lives here.
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-tab-title",
            summary_key: "help-key-ctrl-tab-summary",
            detail_key: "help-key-ctrl-tab-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-alt-digit-title",
            summary_key: "help-key-alt-digit-summary",
            detail_key: "help-key-alt-digit-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-t-title",
            summary_key: "help-key-ctrl-t-summary",
            detail_key: "help-key-ctrl-t-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-shift-t-title",
            summary_key: "help-key-ctrl-shift-t-summary",
            detail_key: "help-key-ctrl-shift-t-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-a-title",
            summary_key: "help-key-ctrl-a-summary",
            detail_key: "help-key-ctrl-a-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-x-title",
            summary_key: "help-key-ctrl-x-summary",
            detail_key: "help-key-ctrl-x-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-z-title",
            summary_key: "help-key-ctrl-z-summary",
            detail_key: "help-key-ctrl-z-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-y-title",
            summary_key: "help-key-ctrl-y-summary",
            detail_key: "help-key-ctrl-y-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-v-title",
            summary_key: "help-key-ctrl-v-summary",
            detail_key: "help-key-ctrl-v-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-alt-v-title",
            summary_key: "help-key-alt-v-summary",
            detail_key: "help-key-alt-v-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-w-title",
            summary_key: "help-key-ctrl-w-summary",
            detail_key: "help-key-ctrl-w-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-delete-title",
            summary_key: "help-key-ctrl-delete-summary",
            detail_key: "help-key-ctrl-delete-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-arrows-title",
            summary_key: "help-key-ctrl-arrows-summary",
            detail_key: "help-key-ctrl-arrows-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-shift-arrows-title",
            summary_key: "help-key-shift-arrows-summary",
            detail_key: "help-key-shift-arrows-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-m-title",
            summary_key: "help-key-ctrl-m-summary",
            detail_key: "help-key-ctrl-m-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-k-title",
            summary_key: "help-key-ctrl-k-summary",
            detail_key: "help-key-ctrl-k-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-l-title",
            summary_key: "help-key-ctrl-l-summary",
            detail_key: "help-key-ctrl-l-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-ctrl-shift-n-title",
            summary_key: "help-key-ctrl-shift-n-summary",
            detail_key: "help-key-ctrl-shift-n-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-backslash-enter-title",
            summary_key: "help-key-backslash-enter-summary",
            detail_key: "help-key-backslash-enter-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-mouse-wheel-title",
            summary_key: "help-key-mouse-wheel-summary",
            detail_key: "help-key-mouse-wheel-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-mouse-click-title",
            summary_key: "help-key-mouse-click-summary",
            detail_key: "help-key-mouse-click-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-mouse-drag-title",
            summary_key: "help-key-mouse-drag-summary",
            detail_key: "help-key-mouse-drag-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Atajo,
            title_key: "help-key-pageup-pagedown-title",
            summary_key: "help-key-pageup-pagedown-summary",
            detail_key: "help-key-pageup-pagedown-detail",
            command: None,
        },
        // Tools
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-read-file-title",
            summary_key: "help-tool-read-file-summary",
            detail_key: "help-tool-read-file-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-write-file-title",
            summary_key: "help-tool-write-file-summary",
            detail_key: "help-tool-write-file-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-edit-file-title",
            summary_key: "help-tool-edit-file-summary",
            detail_key: "help-tool-edit-file-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-list-dir-title",
            summary_key: "help-tool-list-dir-summary",
            detail_key: "help-tool-list-dir-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-move-file-title",
            summary_key: "help-tool-move-file-summary",
            detail_key: "help-tool-move-file-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-copy-file-title",
            summary_key: "help-tool-copy-file-summary",
            detail_key: "help-tool-copy-file-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-grep-title",
            summary_key: "help-tool-grep-summary",
            detail_key: "help-tool-grep-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-glob-title",
            summary_key: "help-tool-glob-summary",
            detail_key: "help-tool-glob-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-bash-title",
            summary_key: "help-tool-bash-summary",
            detail_key: "help-tool-bash-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-git-title",
            summary_key: "help-tool-git-summary",
            detail_key: "help-tool-git-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-web-fetch-title",
            summary_key: "help-tool-web-fetch-summary",
            detail_key: "help-tool-web-fetch-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-web-search-title",
            summary_key: "help-tool-web-search-summary",
            detail_key: "help-tool-web-search-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-sub-agent-title",
            summary_key: "help-tool-sub-agent-summary",
            detail_key: "help-tool-sub-agent-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-swarm-spawn-title",
            summary_key: "help-tool-swarm-spawn-summary",
            detail_key: "help-tool-swarm-spawn-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-swarm-message-title",
            summary_key: "help-tool-swarm-message-summary",
            detail_key: "help-tool-swarm-message-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-lsp-title",
            summary_key: "help-tool-lsp-summary",
            detail_key: "help-tool-lsp-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-ask-user-title",
            summary_key: "help-tool-ask-user-summary",
            detail_key: "help-tool-ask-user-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-oracle-call-title",
            summary_key: "help-tool-oracle-call-summary",
            detail_key: "help-tool-oracle-call-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-todo-create-title",
            summary_key: "help-tool-todo-create-summary",
            detail_key: "help-tool-todo-create-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-todo-read-title",
            summary_key: "help-tool-todo-read-summary",
            detail_key: "help-tool-todo-read-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-memory-save-title",
            summary_key: "help-tool-memory-save-summary",
            detail_key: "help-tool-memory-save-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-memory-read-title",
            summary_key: "help-tool-memory-read-summary",
            detail_key: "help-tool-memory-read-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-skill-write-title",
            summary_key: "help-tool-skill-write-summary",
            detail_key: "help-tool-skill-write-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-mcp-call-title",
            summary_key: "help-tool-mcp-call-summary",
            detail_key: "help-tool-mcp-call-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-activate-goal-title",
            summary_key: "help-tool-activate-goal-summary",
            detail_key: "help-tool-activate-goal-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-ocr-title",
            summary_key: "help-tool-ocr-summary",
            detail_key: "help-tool-ocr-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-super-shell-spawn-title",
            summary_key: "help-tool-super-shell-spawn-summary",
            detail_key: "help-tool-super-shell-spawn-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-screenshot-title",
            summary_key: "help-tool-screenshot-summary",
            detail_key: "help-tool-screenshot-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Herramienta,
            title_key: "help-tool-browser-open-title",
            summary_key: "help-tool-browser-open-summary",
            detail_key: "help-tool-browser-open-detail",
            command: None,
        },
        // Concepts
        HelpEntry {
            category: HelpCategory::Concepto,
            title_key: "help-concept-goal-mode-title",
            summary_key: "help-concept-goal-mode-summary",
            detail_key: "help-concept-goal-mode-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Concepto,
            title_key: "help-concept-mode-vs-goal-title",
            summary_key: "help-concept-mode-vs-goal-summary",
            detail_key: "help-concept-mode-vs-goal-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Concepto,
            title_key: "help-concept-swarm-title",
            summary_key: "help-concept-swarm-summary",
            detail_key: "help-concept-swarm-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Concepto,
            title_key: "help-concept-compaction-title",
            summary_key: "help-concept-compaction-summary",
            detail_key: "help-concept-compaction-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Concepto,
            title_key: "help-concept-providers-routing-title",
            summary_key: "help-concept-providers-routing-summary",
            detail_key: "help-concept-providers-routing-detail",
            command: None,
        },
        HelpEntry {
            category: HelpCategory::Concepto,
            title_key: "help-concept-projects-memory-title",
            summary_key: "help-concept-projects-memory-summary",
            detail_key: "help-concept-projects-memory-detail",
            command: None,
        },
    ]
}

#[derive(Clone)]
pub struct EffortPickerModal {
    pub title: String,
    pub subtitle: String,
    pub options: Vec<EffortPickerOption>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub selected: usize,
    /// What the choice means. The same modal — frame, filter and keys — serves
    /// `/effort` and the orders whose argument is a closed list; this says which
    /// one asked, and so what to do with the answer.
    pub kind: EffortPickerKind,
}

/// What a borrowed `/effort` selector is choosing between.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffortPickerKind {
    /// `/effort`: the reasoning ladder of the active model.
    Effort,
    /// `/toolmode`: how the model is asked for tool calls.
    ToolMode,
    /// `/apiformat`: the wire format the connection speaks.
    ApiFormat,
    /// `/extras`: which connector. Its options follow `CONNECTORS` in order.
    ExtrasConnector,
    /// `/extras <id>`: that connector's on/off value.
    ExtrasToggle { id: String },
    /// `/permisos`: which rule. `entries` runs parallel to `options`.
    PermissionRule { entries: Vec<PermissionRuleEntry> },
    /// `/permisos <regla>`: which list that rule belongs to.
    PermissionKind { level: PermissionLevel, rule: String },
}

/// The two files permission rules live in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionLevel {
    User,
    Project,
}

/// One rule the `/permisos` selector can move, with where it lives and which
/// list it is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRuleEntry {
    pub level: PermissionLevel,
    pub rule: String,
    pub kind: blazer_common::permission_rules::RuleKind,
}

#[derive(Clone, Debug)]
pub struct EffortPickerOption {
    pub label: String,
    pub value: Option<String>,
    pub detail: String,
}

#[derive(Clone)]
pub struct SessionPickerModal {
    pub title: String,
    pub subtitle: String,
    pub entries: Vec<SessionIndexEntry>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
    /// Session id armed by a first Ctrl+D; a second one on the SAME row
    /// deletes it. Two presses rather than a yes/no dialog because the list is
    /// a filter box — every letter types into it, so a `y` prompt would have
    /// to steal a key the user is mid-search with. Storing the id, not the
    /// index, means arrow keys or a new filter disarm it by simply no longer
    /// matching: you cannot arm one row and delete another.
    pub pending_delete: Option<String>,
    /// Ids whose owner lock another process holds right now. Shown as
    /// "en otra ventana" instead of ✓, which only means "finished" otherwise.
    pub held_elsewhere: std::collections::HashSet<String>,
    /// Ctrl+R: the highlighted row's title, being edited in place. The id is
    /// stored with the text so Enter and Esc reach the same row even if the
    /// list is filtered or redrawn while they are pressed.
    pub renaming: Option<SessionRename>,
}

/// One title being typed over a row of the session picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRename {
    pub session_id: String,
    pub input: String,
}

impl SessionPickerModal {
    /// The entry under the cursor, if the filter left anything to point at.
    pub fn highlighted(&self) -> Option<&SessionIndexEntry> {
        let idx = *self.filtered_indices.get(self.selected)?;
        self.entries.get(idx)
    }

    /// Ctrl+D. Arms the highlighted row, or returns its id when that row was
    /// already armed.
    pub fn press_delete(&mut self) -> Option<String> {
        let id = self.highlighted()?.id.clone();
        if self.pending_delete.as_deref() == Some(id.as_str()) {
            self.pending_delete = None;
            return Some(id);
        }
        self.pending_delete = Some(id);
        None
    }
}

#[derive(Clone)]
pub struct McpActionPickerModal {
    pub title: String,
    pub subtitle: String,
    pub items: Vec<McpActionPickerItem>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
}

#[derive(Clone)]
pub struct McpActionPickerItem {
    pub label: String,
    pub detail: String,
    pub action: McpActionPickerKind,
}

#[derive(Clone)]
pub enum McpActionPickerKind {
    ShowStatus,
    OpenRegistry,
    Reload,
    ShowConfigFile,
    PrefillCommand(String),
}

#[derive(Clone)]
pub struct McpRegistryPickerModal {
    pub title: String,
    pub subtitle: String,
    pub entries: Vec<ServerMcpRegistryEntryView>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
}

#[derive(Clone)]
pub struct ProviderPickerModal {
    pub title: String,
    pub subtitle: String,
    pub entries: Vec<ProviderPickerEntry>,
    pub filtered_indices: Vec<usize>,
    pub filter: String,
    pub regex_error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
    /// When Some, the modal is in "enter API key" mode for this provider.
    pub api_key_step: Option<ApiKeyStep>,
    pub target: PickerTarget,
    /// The ids this list shows switched off (lote 163).
    ///
    /// This is the ONE place a provider that is off appears: the switch lives
    /// here, so the row has to be here for the person to find it again —
    /// dimmed, marked with a badge, and refusing to be chosen. Every other
    /// list a provider can be picked from (the models of a provider, an
    /// agent's form, the listing child agents are given) reads a catalogue
    /// that leaves them out.
    pub disabled: Vec<String>,
}

#[derive(Clone)]
pub struct ApiKeyStep {
    pub provider_id: String,
    pub label: String,
    pub api_key_env: Option<String>,
    pub provider_kind: Option<String>,
    pub base_url: Option<String>,
    pub model_name: Option<String>,
    pub source: ProviderPickerSource,
    pub input: String,
    pub cursor: usize,
    /// Whether to show the key as plain text (toggled with Tab)
    pub show_key: bool,
}

#[derive(Clone)]
pub struct ProviderPickerEntry {
    pub label: String,
    pub detail: String,
    pub provider_id: String,
    pub current: bool,
    pub source: ProviderPickerSource,
    /// False when the provider is known to require an API key but none is configured.
    pub api_key_configured: bool,
    /// Env var name that holds the API key, shown as hint during key entry.
    pub api_key_env: Option<String>,
    pub provider_kind: Option<String>,
    pub base_url: Option<String>,
    pub model_name: Option<String>,
    /// Whether this provider is configured in the user's providers.json file.
    pub configured: bool,
}

impl ProviderPickerEntry {
    pub fn requires_api_key(&self) -> bool {
        self.api_key_env
            .as_deref()
            .map(str::trim)
            .is_some_and(|value| !value.is_empty())
    }
}

#[derive(Clone, Debug)]
pub struct ProviderCustomModal {
    pub focused_field: ProviderCustomField,
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub model: String,
    pub format: ProviderCustomFormat,
    pub auth: ProviderCustomAuth,
    pub api_key: String,
    pub api_key_env: String,
    pub show_key: bool,
    pub error: Option<String>,
    /// Direct mode only: there the variable is read in this terminal.
    pub allow_env: bool,
}

impl ProviderCustomModal {
    /// Test-only: the product always says whether the env variable is allowed,
    /// through `with_env`.
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_env(true)
    }

    pub fn with_env(allow_env: bool) -> Self {
        Self {
            focused_field: ProviderCustomField::Id,
            id: String::new(),
            label: String::new(),
            base_url: String::new(),
            model: String::new(),
            format: ProviderCustomFormat::OpenAiCompat,
            auth: ProviderCustomAuth::None,
            api_key: String::new(),
            api_key_env: String::new(),
            show_key: false,
            error: None,
            allow_env,
        }
    }

    /// A field shown greyed out (the key when there is no key or it comes
    /// from a variable, the variable when it does not) is skipped by Tab.
    pub fn field_is_active(&self, field: ProviderCustomField) -> bool {
        match field {
            ProviderCustomField::ApiKey => self.auth == ProviderCustomAuth::Inline,
            ProviderCustomField::ApiKeyEnv => self.auth == ProviderCustomAuth::Env,
            _ => true,
        }
    }

    pub fn focus_next(&mut self) {
        for _ in 0..ProviderCustomField::ALL.len() {
            self.focused_field = self.focused_field.next();
            if self.field_is_active(self.focused_field) {
                return;
            }
        }
    }

    pub fn focus_prev(&mut self) {
        for _ in 0..ProviderCustomField::ALL.len() {
            self.focused_field = self.focused_field.prev();
            if self.field_is_active(self.focused_field) {
                return;
            }
        }
    }

    pub fn cycle_option(&mut self, delta: isize) -> bool {
        match self.focused_field {
            ProviderCustomField::Format => {
                self.format = self.format.cycle(delta);
                true
            }
            ProviderCustomField::Auth => {
                self.auth = self.auth.cycle(delta, self.allow_env);
                true
            }
            _ => false,
        }
    }

    /// The text of the focused field, for word deletion.
    pub fn focused_text(&self) -> Option<&str> {
        Some(match self.focused_field {
            ProviderCustomField::Id => &self.id,
            ProviderCustomField::Label => &self.label,
            ProviderCustomField::BaseUrl => &self.base_url,
            ProviderCustomField::Model => &self.model,
            ProviderCustomField::ApiKey => &self.api_key,
            ProviderCustomField::ApiKeyEnv => &self.api_key_env,
            ProviderCustomField::Format | ProviderCustomField::Auth => return None,
        })
    }

    /// Ctrl+Backspace: the last word of the focused field.
    pub fn delete_word(&mut self) {
        let n = self
            .focused_text()
            .map(crate::tui::text_utils::last_word_char_count)
            .unwrap_or(0);
        for _ in 0..n {
            self.backspace();
        }
    }

    pub fn type_char(&mut self, c: char) {
        match self.focused_field {
            ProviderCustomField::Id => {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    self.id.push(c.to_ascii_lowercase());
                }
            }
            ProviderCustomField::Label => self.label.push(c),
            ProviderCustomField::BaseUrl => {
                if !c.is_whitespace() {
                    self.base_url.push(c);
                }
            }
            ProviderCustomField::Model => {
                if !c.is_whitespace() {
                    self.model.push(c);
                }
            }
            ProviderCustomField::ApiKey => self.api_key.push(c),
            ProviderCustomField::ApiKeyEnv => {
                if c.is_ascii_alphanumeric() || c == '_' {
                    self.api_key_env.push(c);
                }
            }
            ProviderCustomField::Format | ProviderCustomField::Auth => {}
        }
    }

    pub fn paste_text(&mut self, text: &str) {
        for c in text.chars() {
            self.type_char(c);
        }
    }

    pub fn backspace(&mut self) {
        match self.focused_field {
            ProviderCustomField::Id => {
                self.id.pop();
            }
            ProviderCustomField::Label => {
                self.label.pop();
            }
            ProviderCustomField::BaseUrl => {
                self.base_url.pop();
            }
            ProviderCustomField::Model => {
                self.model.pop();
            }
            ProviderCustomField::ApiKey => {
                self.api_key.pop();
            }
            ProviderCustomField::ApiKeyEnv => {
                self.api_key_env.pop();
            }
            ProviderCustomField::Format | ProviderCustomField::Auth => {}
        }
    }
}

impl ProviderPickerModal {
    /// Whether the row for `provider_id` is one the person switched off.
    ///
    /// Asked by the renderer (dim it, badge it), by Enter (refuse it) and by
    /// the switch itself (flip it) — one answer, so the three cannot disagree
    /// about what the same row means.
    pub fn is_disabled(&self, provider_id: &str) -> bool {
        self.disabled.iter().any(|id| id == provider_id)
    }

    pub fn first_addable_pos(&self) -> Option<usize> {
        self.filtered_indices
            .iter()
            .enumerate()
            .find(|(_, &idx)| self.entries[idx].source == ProviderPickerSource::ServerAddable)
            .map(|(pos, _)| pos)
    }

    pub fn rendered_item_index_for_visual(&self, visual_idx: usize) -> Option<usize> {
        if visual_idx >= self.filtered_indices.len() {
            return None;
        }
        Some(
            visual_idx
                + self
                    .first_addable_pos()
                    .filter(|pos| visual_idx >= *pos)
                    .map(|_| 1)
                    .unwrap_or(0),
        )
    }

    fn rendered_item_heights(&self) -> Vec<usize> {
        let first_addable_pos = self.first_addable_pos();
        let mut heights = Vec::with_capacity(
            self.filtered_indices.len() + usize::from(first_addable_pos.is_some()),
        );
        for visual_idx in 0..self.filtered_indices.len() {
            if Some(visual_idx) == first_addable_pos {
                heights.push(1);
            }
            heights.push(2);
        }
        heights
    }

    /// The offset to draw with, and whether the selected row is inside the
    /// window. The offset follows the selection only when the selection (or the
    /// list) changed since the last frame; otherwise it stays where the wheel
    /// left it — see `list_view`.
    pub fn settle_list_scroll(
        &mut self,
        list_height: u16,
        seen: &mut Option<(usize, usize)>,
    ) -> (usize, bool) {
        let heights = self.rendered_item_heights();
        if heights.is_empty() || list_height == 0 {
            self.scroll = 0;
            return (0, false);
        }
        let key = (self.selected, self.filtered_indices.len());
        if *seen != Some(key) {
            self.clamp_list_scroll(list_height);
            *seen = Some(key);
        }
        let viewport = list_height as usize;
        // The furthest the list may scroll: until its last item ends at the
        // bottom edge, never into blank space.
        let mut max_offset = heights.len() - 1;
        let mut filled = heights[max_offset];
        while max_offset > 0 && filled + heights[max_offset - 1] <= viewport {
            max_offset -= 1;
            filled += heights[max_offset];
        }
        self.scroll = self.scroll.min(max_offset);
        let selected_item = self
            .rendered_item_index_for_visual(self.selected)
            .unwrap_or_default();
        let in_view = selected_item >= self.scroll && {
            let top: usize = heights[self.scroll..selected_item].iter().sum();
            top + heights[selected_item] <= viewport
        };
        (self.scroll, in_view)
    }

    pub fn clamp_list_scroll(&mut self, list_height: u16) -> usize {
        let selected_item = self
            .rendered_item_index_for_visual(self.selected)
            .unwrap_or_default();
        let heights = self.rendered_item_heights();
        if heights.is_empty() || list_height == 0 {
            self.scroll = 0;
            return 0;
        }

        let viewport_height = list_height as usize;
        let mut offset = self.scroll.min(selected_item).min(heights.len() - 1);

        if selected_item < offset {
            offset = selected_item;
        }

        loop {
            let selected_top: usize = heights[offset..selected_item].iter().sum();
            let selected_bottom = selected_top + heights[selected_item];
            if selected_bottom <= viewport_height || offset >= selected_item {
                break;
            }
            offset += 1;
        }

        self.scroll = offset;
        offset
    }

    pub fn visual_index_at_list_row(&self, row: usize) -> Option<usize> {
        let first_addable_pos = self.first_addable_pos();
        let mut rendered_idx = 0usize;
        let mut current_row = 0usize;

        for visual_idx in 0..self.filtered_indices.len() {
            if Some(visual_idx) == first_addable_pos {
                if rendered_idx >= self.scroll {
                    if row == current_row {
                        return None;
                    }
                    current_row += 1;
                }
                rendered_idx += 1;
            }

            if rendered_idx >= self.scroll {
                if row >= current_row && row < current_row + 2 {
                    return Some(visual_idx);
                }
                current_row += 2;
            }
            rendered_idx += 1;
        }

        None
    }
}

/// One proposed swarm member in the batch approval modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwarmSpawnMemberSpec {
    pub agent_type: String,
    pub objective: String,
    pub workspace: String,
    pub description: String,
}

/// Batch approval for `swarm_spawn` (and the single-member `swarm_add`).
///
/// Multi-select: the user moves with ↑/↓, toggles members with Space, approves
/// the SELECTED subset with Enter and rejects the whole batch with Esc. With a
/// single spec the render keeps the old compact view (no checkboxes) and Enter
/// sends a plain payload-less approve (full backwards compatibility).
#[derive(Clone)]
pub struct SwarmSpawnApprovalModal {
    pub tool_id: String,
    pub session_id: String,
    pub specs: Vec<SwarmSpawnMemberSpec>,
    pub selected: Vec<bool>,
    pub cursor: usize,
}

impl SwarmSpawnApprovalModal {
    pub fn new(tool_id: String, session_id: String, specs: Vec<SwarmSpawnMemberSpec>) -> Self {
        let n = specs.len();
        Self {
            tool_id,
            session_id,
            specs,
            // Everything starts selected: the coordinator proposed the team,
            // the user deselects what they don't want. Matches the old modal,
            // where Enter approved the (single) proposal.
            selected: vec![true; n],
            cursor: 0,
        }
    }

    /// Multi-select is only meaningful with 2+ members; a single member keeps
    /// the legacy approve/reject UX.
    pub fn is_batch(&self) -> bool {
        self.specs.len() > 1
    }

    /// Move the cursor with wrap-around. No-op with fewer than 2 members.
    pub fn move_cursor(&mut self, delta: isize) {
        let n = self.specs.len();
        if n < 2 {
            return;
        }
        let cur = self.cursor as isize;
        self.cursor = (cur + delta).rem_euclid(n as isize) as usize;
    }

    /// Toggle the member under the cursor. No-op with fewer than 2 members.
    pub fn toggle_cursor(&mut self) {
        if !self.is_batch() {
            return;
        }
        if let Some(sel) = self.selected.get_mut(self.cursor) {
            *sel = !*sel;
        }
    }

    /// Indices the user left selected — the subset the tool handler spawns.
    pub fn approved_indices(&self) -> Vec<usize> {
        self.selected
            .iter()
            .enumerate()
            .filter_map(|(i, sel)| if *sel { Some(i) } else { None })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProviderPickerSource {
    Server,
    Direct,
    /// Synthetic action row that opens the custom-provider form.
    Custom,
    /// Preset conocido que aún no está configurado en el server.
    ServerAddable,
    /// Synthetic row for the ChatGPT subscription. Picking it opens the link
    /// flow instead of the API-key prompt: the credential is an account, and
    /// this provider cannot take a key at all.
    ChatGptAccount,
    /// One of the providers already offered to a `/models` row. It carries no
    /// key, no account and no add-flow: picking it only names the provider
    /// that row should use.
    TaskRow,
}

/// The words a model row uses for what a model can do, in the person's
/// language: «Visión · Audio · Vídeo · Herramientas · Razonamiento».
///
/// The capability names are `blazer_common::llm::model_capabilities`' own; an
/// unknown one is dropped rather than painted raw, so a future capability never
/// shows up as an English token in a Spanish screen.
fn capability_words(lang: &unic_langid::LanguageIdentifier, capabilities: &[String]) -> String {
    capabilities
        .iter()
        .filter_map(|capability| {
            let key = match capability.as_str() {
                "vision" => "model-capability-vision",
                "audio" => "model-capability-audio",
                "video" => "model-capability-video",
                "tools" => "model-capability-tools",
                "reasoning" => "model-capability-reasoning",
                _ => return None,
            };
            Some(i18n::t_simple(lang, key).to_string())
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The name of a model's type, or «unknown type» when nobody describes it
/// (lote 195). Two languages, and the same words the web uses.
fn kind_word(
    lang: &unic_langid::LanguageIdentifier,
    kind: Option<blazer_common::llm::ModelKind>,
) -> String {
    use blazer_common::llm::ModelKind;
    let key = match kind {
        None => "model-picker-kind-unknown",
        Some(ModelKind::Chat) => "model-kind-chat",
        Some(ModelKind::Image) => "model-kind-image",
        Some(ModelKind::Video) => "model-kind-video",
        Some(ModelKind::Speech) => "model-kind-speech",
        Some(ModelKind::Embedding) => "model-kind-embedding",
        Some(ModelKind::Transcription) => "model-kind-transcription",
    };
    i18n::t_simple(lang, key).to_string()
}

pub fn render_model_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(60, 60, f.area());
    app.modal_rendered_area = Some(area);
    let lang = app.lang.clone();

    let modal = match app.modal.as_mut() {
        Some(AppModal::ModelPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    // Two pages share this selector since lote 191 (decision 7): the models,
    // and the effort ladder of the model just marked. The second page draws in
    // the same box with the same geometry, so a pointer that finds a model row
    // finds a level too — and Esc goes back to the models without closing.
    let on_effort_step = modal.effort.is_some();
    let t = |key: &str| i18n::t_simple(&lang, key).to_string();
    let mut legend: Vec<(String, String)> = Vec::new();
    if on_effort_step {
        legend.push(("↑↓".to_string(), t(hints::label::MOVE)));
        legend.push(("Enter".to_string(), t(hints::label::CHOOSE)));
        legend.push(("Esc".to_string(), t(hints::label::BACK)));
    } else {
        legend.push((t(hints::label::TYPE), t(hints::label::FILTER)));
        legend.push(("↑↓".to_string(), t(hints::label::MOVE)));
        // Every selector offers the models of its own kind (lote 195); Ctrl+A
        // shows the rest.
        legend.push(("Ctrl+A".to_string(), t(hints::label::ALL_KINDS)));
        legend.push(("Enter".to_string(), t(hints::label::CHOOSE)));
        legend.push(("Esc".to_string(), t(hints::label::CLOSE)));
        // The click grammar is the newest thing here and the first to go: on a
        // narrow modal the four keys above are what a person needs, and a
        // legend that drops `Esc cerrar` to fit a mouse hint teaches the wrong
        // thing. A click marks the row, a second click on it applies it.
        let clicks = [
            (t(hints::label::ONE_CLICK), t(hints::label::MARK)),
            (t(hints::label::TWO_CLICKS), t(hints::label::CHOOSE)),
        ];
        let room = area.width.saturating_sub(2) as usize;
        let click_width: usize = clicks
            .iter()
            .map(|(key, label)| key.chars().count() + 1 + label.chars().count() + 3)
            .sum();
        let shown: Vec<Hint> = legend
            .iter()
            .map(|(key, label)| (key.as_str(), label.as_str()))
            .collect();
        if hints::hint_width(&shown) + click_width <= room {
            legend.extend(clicks);
        }
    }
    let shown: Vec<Hint> = legend
        .iter()
        .map(|(key, label)| (key.as_str(), label.as_str()))
        .collect();
    let title = if on_effort_step {
        t("effort-picker-title")
    } else {
        modal.title.clone()
    };
    let block = hints::picker_block(title, &shown, area.width, theme);

    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Length(3), // Filter, or the model being given a level
            Constraint::Min(0),    // List
        ])
        .split(inner);

    // The kind left models out, and a picker that hides rows has to say how
    // many and how to see them (lote 195): the count is what makes Ctrl+A
    // findable at the moment it matters. The effort page has its own line.
    let hidden_by_kind = modal.hidden_by_kind();
    let subtitle = match modal.effort.as_ref() {
        Some(step) => step.subtitle.clone(),
        None if modal.show_all || hidden_by_kind == 0 => modal.subtitle.clone(),
        None => format!(
            "{}  ·  {}",
            modal.subtitle,
            i18n::t(
                &lang,
                "model-picker-hidden-by-kind",
                &[("count", &hidden_by_kind.to_string())],
            )
        ),
    };

    f.render_widget(
        Paragraph::new(subtitle).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    // On the effort page the box names the model the level applies to instead
    // of holding a filter nobody can type into.
    let (box_title, box_body, box_style) = match modal.effort.as_ref() {
        Some(step) => (
            t("model-picker-effort-model"),
            step.model.clone(),
            Style::default().fg(theme.fg),
        ),
        None => (
            t("picker-filter-regex"),
            modal.filter.clone(),
            if modal.regex_error.is_some() {
                Style::default().fg(theme.error)
            } else {
                Style::default().fg(theme.primary)
            },
        ),
    };

    f.render_widget(
        Paragraph::new(box_body)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {box_title} "))
                    .border_style(box_style),
            )
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let (items, selected): (Vec<ListItem>, usize) = match modal.effort.as_ref() {
        Some(step) => {
            // The same rows `/effort` draws: the level bold, what it means
            // beside it.
            let items = step
                .options
                .iter()
                .enumerate()
                .map(|(i, option)| {
                    let is_selected = i == step.selected;
                    let row_style = if is_selected {
                        Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
                    } else {
                        Style::default().fg(theme.fg)
                    };
                    let detail_style = if is_selected {
                        Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
                    } else {
                        Style::default().fg(theme.fg_dim)
                    };
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            option.label.clone(),
                            Style::default().add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("  {}", option.detail), detail_style),
                    ]))
                    .style(row_style)
                })
                .collect();
            (items, step.selected)
        }
        None => {
            let items: Vec<ListItem> = modal
                .filtered_indices
                .iter()
                .enumerate()
                .map(|(i, &idx)| {
                    let name = &modal.all_models[idx];
                    let is_selected = i == modal.selected;
                    let row_style = if is_selected {
                        Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
                    } else {
                        Style::default().fg(theme.fg)
                    };
                    // Secondary text on a SELECTED row is not dimmed: it takes
                    // the highlight's own colours, exactly like the label.
                    //
                    // Two bugs lived here. First the span had the highlight's
                    // foreground but not its background, so a selected model's
                    // id was painted dark-on-dark and disappeared. Adding the
                    // background fixed that but kept `Modifier::DIM`, which
                    // blends the foreground toward the background — dark text
                    // on a light highlight came out washed out and still hard
                    // to read. On a highlighted row, legibility beats
                    // hierarchy: the highlight already says which row is
                    // selected, so the subtitle has nothing left to signal by
                    // being faint.
                    let dim_style = if is_selected {
                        Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
                    } else {
                        Style::default().fg(theme.fg_dim)
                    };
                    // A served id is what the API wants; a person wants the
                    // name. Show both — the id still has to be readable,
                    // because it is what gets typed to filter and what appears
                    // in errors.
                    let mut spans =
                        if let Some(label) = modal.model_labels.get(idx).and_then(Option::as_ref) {
                            vec![
                                Span::styled(label.clone(), row_style),
                                Span::styled(format!("  {name}"), dim_style),
                            ]
                        } else if let Some((namespace, model)) = name.split_once('/') {
                            vec![
                                Span::raw(model),
                                Span::styled(format!("  {namespace}"), dim_style),
                            ]
                        } else {
                            vec![Span::raw(name.clone())]
                        };
                    // What the model is known to do, when somebody says: an
                    // endpoint that declares video and tools used to look
                    // exactly like one that declares nothing, and the person
                    // picked blind (lote 190).
                    if let Some(word) = modal
                        .model_capabilities
                        .get(idx)
                        .map(|capabilities| capability_words(&lang, capabilities))
                        .filter(|word| !word.is_empty())
                    {
                        spans.push(Span::styled(format!("  {word}"), dim_style));
                    }
                    // Its type, when this row is here because «mostrar todos»
                    // is on (each row then has to say why it is in a list it
                    // did not belong to) or when nobody describes it — the
                    // marked guess the chat selector keeps instead of hiding
                    // (lote 195).
                    let kind = modal.model_kinds.get(idx).copied().flatten();
                    if modal.show_all || kind.is_none() {
                        spans.push(Span::styled(
                            format!("  {}", kind_word(&lang, kind)),
                            dim_style,
                        ));
                    }
                    ListItem::new(Line::from(spans)).style(row_style)
                })
                .collect();
            (items, modal.selected)
        }
    };

    // Drawn from a persistent offset, not from zero: the wheel scrolls this
    // window and leaves the highlight alone, and a click can be mapped back
    // to the row it landed on (`list_view`).
    let list_area = chunks[2];
    let visible = (list_area.height / 1) as usize;
    let len = items.len();
    let offset = crate::tui::list_view::settle(
        &mut modal.scroll,
        &mut app.modal_list_seen,
        selected,
        len,
        visible,
    );
    let shown: Vec<ListItem> = items.into_iter().skip(offset).take(visible).collect();
    let mut state = ListState::default()
        .with_selected(selected.checked_sub(offset).filter(|row| *row < visible));
    f.render_stateful_widget(List::new(shown), list_area, &mut state);
    app.modal_list = Some(crate::tui::list_view::ListGeometry {
        top: list_area.y,
        item_height: 1,
        offset,
        len,
        visible,
    });
}

/// P13 — theme picker: same layout as the model picker (Clear + rounded
/// border + filter + list) but each row shows palette swatches and the
/// selection live-previews the theme (handled in app_theme.rs).
pub fn render_theme_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(60, 60, f.area());
    app.modal_rendered_area = Some(area);
    let lang = app.lang.clone();

    let modal = match app.modal.as_mut() {
        Some(AppModal::ThemePicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let legend = hints::list_hints(&lang);
    let block = hints::picker_block(modal.title.clone(), &legend.hints(), area.width, theme);
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Length(3), // Filter
            Constraint::Min(0),    // List
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let filter_style = if modal.regex_error.is_some() {
        Style::default().fg(theme.error)
    } else {
        Style::default().fg(theme.primary)
    };
    f.render_widget(
        Paragraph::new(modal.filter.clone())
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} ", i18n::t_simple(&lang, "picker-filter")))
                    .border_style(filter_style),
            )
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let items: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let (name, swatch_theme) = app
                .available_themes
                .get(idx)
                .map(|(n, t)| (n.clone(), t.clone()))
                .unwrap_or_default();
            let is_selected = i == modal.selected;
            let row_style = if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg)
            };
            // Palette swatches: six blocks showing the theme's key colors,
            // so each row reads as its own theme without applying it.
            let swatches: Vec<Span> = [
                swatch_theme.primary,
                swatch_theme.secondary,
                swatch_theme.accent,
                swatch_theme.success,
                swatch_theme.warning,
                swatch_theme.error,
            ]
            .iter()
            .map(|c| Span::styled("■".to_string(), Style::default().fg(*c)))
            .collect();
            let mut spans = vec![
                Span::styled(format!(" {name:<18}"), row_style),
                Span::raw(" "),
            ];
            spans.extend(swatches);
            ListItem::new(Line::from(spans)).style(row_style)
        })
        .collect();

    // The shared list; `modal_scroll` is this picker's window, as for `/effort`.
    app.modal_list = Some(crate::tui::list_view::draw(
        f,
        chunks[2],
        items,
        1,
        modal.selected,
        &mut app.modal_scroll,
        &mut app.modal_list_seen,
    ));
}

pub fn render_help_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let lang = app.lang.clone();
    let modal = match app.modal.as_ref() {
        Some(AppModal::Help(m)) => m.clone(),
        _ => return,
    };
    let resolve = |k: &str| crate::tui::i18n::t_simple(&lang, k).to_string();

    let area = centered_rect(80, 80, f.area());

    if modal.detail_open {
        app.modal_rendered_area = Some(area);
        f.render_widget(Clear, area);
        let idx = modal
            .filtered_indices
            .get(modal.selected)
            .copied()
            .unwrap_or(0);
        let entry = &modal.all[idx];
        let title = resolve(entry.title_key);
        let body = resolve(entry.detail_key);
        // The sheet says what the order does; the legend says how to run it
        // from here and how to get back to the list without running anything.
        let legend = if crate::tui::app_help::help_entry_command(entry).is_some() {
            hints::Legend::new(
                &lang,
                &[
                    ("Ctrl+E", hints::label::HELP_RUN),
                    ("Esc", hints::label::BACK),
                ],
            )
        } else {
            hints::Legend::new(&lang, &[("Esc", hints::label::BACK)])
        };
        let block = hints::picker_block(title, &legend.hints(), area.width, theme);
        let para = Paragraph::new(body)
            .block(block)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(theme.fg));
        f.render_widget(para, area);
        return;
    }

    let rows: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .map(|&i| {
            let e = &modal.all[i];
            let tag = resolve(e.category.tag_key());
            let title = resolve(e.title_key);
            let summary = resolve(e.summary_key);
            ListItem::new(Line::from(vec![
                Span::styled(format!("[{}] ", tag), Style::default().fg(theme.accent)),
                Span::styled(title, Style::default().add_modifier(Modifier::BOLD)),
                Span::raw("  "),
                Span::styled(summary, Style::default().fg(theme.fg_dim)),
            ]))
        })
        .collect();

    // Drawn from a persistent offset (see `list_view`): the wheel scrolls it,
    // the arrows and the pointer move the highlight.
    let mut state = ListState::default();
    // The filter has always been a regex — it just never said so. With an
    // empty filter the title read " /help — " and stopped, so the search was
    // invisible: leaving server mode meant scrolling through fifty-odd
    // entries without knowing that typing "server" would show three.
    // No outer padding: `picker_block` adds it, and adding it twice pushes the
    // title off-centre against every other modal's.
    let title = if let Some(err) = &modal.regex_error {
        i18n::t(&lang, "help-filter-invalid", &[("error", err)]).to_string()
    } else if modal.filter.trim().is_empty() {
        i18n::t(
            &lang,
            "help-title-filter-empty",
            &[
                ("hint", &resolve("help-filter-hint")),
                ("total", &modal.all.len()),
            ],
        )
        .to_string()
    } else {
        i18n::t(
            &lang,
            "help-title-filter-active",
            &[
                ("filter", &modal.filter),
                ("shown", &modal.filtered_indices.len()),
                ("total", &modal.all.len()),
            ],
        )
        .to_string()
    };
    // Shrink to what the list actually needs, then draw.
    //
    // The box was a flat 80% of the screen whether it held six entries or
    // eighty, so filtering down to a handful left most of the frame empty and
    // the result read as a rendering fault rather than as a short list.
    let area = shrink_to_content(area, rows.len() as u16);
    app.modal_rendered_area = Some(area);
    f.render_widget(Clear, area);

    // The same frame every other picker wears — and a legend that tells the
    // truth about the row highlighted RIGHT NOW: Enter reads the sheet of that
    // order or of that explanation, and only a row that names an order offers
    // to run it, with `Ctrl+E`.
    let launchable = modal
        .filtered_indices
        .get(modal.selected)
        .and_then(|&idx| modal.all.get(idx))
        .map(|entry| crate::tui::app_help::help_entry_command(entry).is_some())
        .unwrap_or(false);
    // The legend tells the truth about the row highlighted RIGHT NOW: Enter
    // reads its sheet, Ctrl+E runs the order it names, and only the rows that
    // hold an order offer to run it (the maintainer, 03-12). The words come from the
    // catalogue, so both languages say the same thing.
    let legend = if launchable {
        hints::Legend::new(
            &lang,
            &[
                ("↑↓", hints::label::HELP_MOVE),
                ("Enter", hints::label::HELP_DETAIL),
                ("Ctrl+E", hints::label::HELP_RUN),
                ("Esc", hints::label::HELP_CLOSE),
            ],
        )
    } else {
        hints::Legend::new(
            &lang,
            &[
                ("↑↓", hints::label::HELP_MOVE),
                ("Enter", hints::label::HELP_DETAIL),
                ("Esc", hints::label::HELP_CLOSE),
            ],
        )
    };
    let list_height = area.height.saturating_sub(2) as usize;
    let len = rows.len();
    let selected = modal.selected;
    let offset = match app.modal.as_mut() {
        Some(AppModal::Help(m)) => crate::tui::list_view::settle(
            &mut m.scroll,
            &mut app.modal_list_seen,
            selected,
            len,
            list_height,
        ),
        _ => 0,
    };
    let shown: Vec<ListItem> = rows.into_iter().skip(offset).take(list_height).collect();
    if len > 0 {
        state.select(
            selected
                .checked_sub(offset)
                .filter(|row| *row < list_height),
        );
    }
    let list = List::new(shown)
        .block(hints::picker_block(title, &legend.hints(), area.width, theme))
        .highlight_style(Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg));
    f.render_stateful_widget(list, area, &mut state);
    // `m.scroll` is now the offset that was drawn: a click maps "screen row +
    // scroll" to an entry, and the geometry serves the hover the same way.
    app.modal_list = Some(crate::tui::list_view::ListGeometry {
        top: area.y + 1,
        item_height: 1,
        offset,
        len,
        visible: list_height,
    });
}

pub fn render_effort_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    // 70%, like the other pickers: at half of an 80-column terminal the legend
    // lost "Enter elegir · Esc cerrar", and for the orders that borrow this
    // modal the legend is the only place their keys are written down.
    let area = centered_rect(70, 45, f.area());
    app.modal_rendered_area = Some(area);
    let lang = app.lang.clone();

    let modal = match app.modal.as_mut() {
        Some(AppModal::EffortPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    // The legend in the language of the TUI: this modal now serves `/toolmode`,
    // `/apiformat`, `/extras` and `/permisos` too, so a Spanish-only legend
    // would be the whole interface of those orders.
    let t = |key: &str| i18n::t_simple(&lang, key).to_string();
    let legend = [
        (t("picker-hint-type"), t("picker-hint-filter")),
        ("↑↓".to_string(), t("picker-hint-move")),
        ("Enter".to_string(), t("picker-hint-choose")),
        ("Esc".to_string(), t("picker-hint-close")),
    ];
    let hints: Vec<Hint> = legend
        .iter()
        .map(|(key, label)| (key.as_str(), label.as_str()))
        .collect();
    let block = hints::picker_block(modal.title.clone(), &hints, area.width, theme);

    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Min(0),
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    f.render_widget(
        Paragraph::new(modal.filter.clone())
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} ", i18n::t_simple(&lang, "picker-filter")))
                    .border_style(Style::default().fg(theme.primary)),
            )
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let items: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let option = &modal.options[idx];
            let is_selected = i == modal.selected;
            let row_style = if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg)
            };
            let detail_style = if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg_dim)
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    option.label.clone(),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {}", option.detail), detail_style),
            ]))
            .style(row_style)
        })
        .collect();

    // Through the shared list, so the pointer and the wheel answer here as in
    // every other picker. This modal has no scroll field of its own; the
    // app-wide `modal_scroll` is it (its openers reset it, and the arrows never
    // read it for this modal).
    app.modal_list = Some(crate::tui::list_view::draw(
        f,
        chunks[2],
        items,
        1,
        modal.selected,
        &mut app.modal_scroll,
        &mut app.modal_list_seen,
    ));
}

pub fn render_provider_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(70, 70, f.area());
    app.modal_rendered_area = Some(area);
    let lang = app.lang.clone();
    // The badges a provider row can wear, resolved once: the list redraws them
    // on every frame and every row.
    let badge_custom = format!(" [{}] ", i18n::t_simple(&lang, "provider-badge-custom"));
    let badge_add = format!(" [+{}] ", i18n::t_simple(&lang, "provider-badge-add"));
    let badge_active = format!(" [{}] ", i18n::t_simple(&lang, "provider-badge-active"));
    let badge_connected = format!(" [{}] ", i18n::t_simple(&lang, "provider-badge-connected"));
    let badge_no_key = format!(" {} ", i18n::t_simple(&lang, "provider-badge-no-key"));
    let badge_disabled = format!(" [{}] ", i18n::t_simple(&lang, "provider-badge-disabled"));

    let modal = match app.modal.as_mut() {
        Some(AppModal::ProviderPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    // One hint line, on the border, and context-aware.
    //
    // There were two: a static one here and an older row inside the modal that
    // changes with the selected entry. They disagreed — the static one never
    // mentioned Del — and the inline one cost a row of list. Keeping the
    // context sensitivity and putting it on the frame is strictly better than
    // either, so the hints are computed from the selection before the block is
    // built.
    //
    // Ctrl+K earns its place: a provider that already has a key offers no other
    // route to the key field.
    let selected_source = modal
        .filtered_indices
        .get(modal.selected)
        .and_then(|idx| modal.entries.get(*idx))
        .map(|entry| entry.source);
    let legend = match selected_source {
        Some(ProviderPickerSource::Custom) => hints::Legend::new(
            &lang,
            &[
                ("Enter", hints::label::CONFIGURE),
                ("↑↓", hints::label::MOVE),
                ("Esc", hints::label::CLOSE),
            ],
        ),
        Some(ProviderPickerSource::ServerAddable) => hints::Legend::new(
            &lang,
            &[
                ("Enter", hints::label::ADD),
                ("Ctrl+K", hints::label::KEY),
                ("↑↓", hints::label::MOVE),
                ("Esc", hints::label::CLOSE),
            ],
        ),
        // Borrowed by `/models` for one of its rows: there is nothing to add,
        // activate or connect here, only a name to take back.
        Some(ProviderPickerSource::TaskRow) => hints::Legend::new(
            &lang,
            &[
                ("Enter", hints::label::CHOOSE),
                ("↑↓", hints::label::MOVE),
                ("Esc", hints::label::BACK),
            ],
        ),
        _ => hints::Legend::new(
            &lang,
            &[
                ("Enter", hints::label::ACTIVATE),
                ("Ctrl+K", hints::label::KEY),
                // Lote 163: the switch is on this footer or nobody finds it —
                // a provider that is off has no other screen to be found in.
                ("Ctrl+E", hints::label::ENABLE),
                ("Del", hints::label::DISCONNECT),
                ("↑↓", hints::label::MOVE),
                ("Esc", hints::label::CLOSE),
            ],
        ),
    };
    let block = hints::picker_block(modal.title.clone(), &legend.hints(), area.width, theme);

    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    if let Some(step) = &modal.api_key_step {
        // Render API key input mode
        let env_hint = step
            .api_key_env
            .as_deref()
            .map(|e| format!("  {}", i18n::t(&lang, "provider-api-key-env-alt", &[("var", &e)])))
            .unwrap_or_default();
        let info_text = i18n::t(
            &lang,
            "provider-api-key-prompt",
            &[
                ("label", &step.label),
                ("id", &step.provider_id),
                ("env", &env_hint),
            ],
        )
        .to_string();
        let info_lines = info_text.lines().count() as u16;
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(info_lines.max(2)), // Info
                Constraint::Length(3),                 // Input
                Constraint::Min(0),                    // Help
            ])
            .split(inner);

        f.render_widget(
            Paragraph::new(info_text).style(Style::default().fg(theme.fg)),
            chunks[0],
        );

        let display_key: String = if step.show_key || step.input.is_empty() {
            step.input.clone()
        } else if step.input.chars().count() > 8 {
            // char-based head/tail so a non-ASCII value can't panic mid-character
            let head: String = step.input.chars().take(4).collect();
            let n = step.input.chars().count();
            let tail: String = step.input.chars().skip(n - 4).collect();
            format!("{}…{}", head, tail)
        } else {
            "*".repeat(step.input.chars().count())
        };
        let key_title = if step.show_key {
            format!(
                " {} ",
                i18n::t_simple(&lang, "provider-api-key-title-visible")
            )
        } else {
            format!(" {} ", i18n::t_simple(&lang, "provider-api-key-title"))
        };
        f.render_widget(
            Paragraph::new(display_key)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(key_title)
                        .border_style(Style::default().fg(theme.primary)),
                )
                .style(Style::default().fg(theme.fg)),
            chunks[1],
        );

        f.render_widget(
            Paragraph::new(i18n::t_simple(&lang, "provider-api-key-keys").to_string())
                .style(Style::default().fg(theme.fg_dim)),
            chunks[2],
        );
    } else {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1), // Subtitle
                Constraint::Length(3), // Filter
                Constraint::Min(0),    // List
                Constraint::Length(1), // Help
            ])
            .split(inner);

        f.render_widget(
            Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
            chunks[0],
        );

        f.render_widget(
            Paragraph::new(modal.filter.clone())
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(format!(" {} ", i18n::t_simple(&lang, "picker-filter")))
                        .border_style(Style::default().fg(theme.primary)),
                )
                .style(Style::default().fg(theme.fg)),
            chunks[1],
        );

        // Determinar si hay algún entry ServerAddable para insertar separador.
        let first_addable_pos = modal.first_addable_pos();

        let items: Vec<ListItem> = modal
            .filtered_indices
            .iter()
            .enumerate()
            .flat_map(|(i, &idx)| {
                let entry = &modal.entries[idx];
                let is_selected = i == modal.selected;
                // A row the person switched off (lote 163). It stays here —
                // this is the only screen where the switch can be found again
                // — dimmed and badged, and Enter on it is refused rather than
                // activating something that is off.
                let is_disabled = modal.is_disabled(&entry.provider_id);

                // Insertar separador antes del primer ServerAddable
                let separator: Option<ListItem> = if Some(i) == first_addable_pos {
                    Some(ListItem::new(vec![Line::from(vec![Span::styled(
                        crate::tui::i18n::t_simple(&lang, "provider-picker-separator").to_string(),
                        Style::default().fg(theme.fg_dim),
                    )])]))
                } else {
                    None
                };

                let mut spans = vec![
                    Span::styled(
                        format!("{:<15}", entry.label),
                        if is_selected {
                            Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
                        } else if is_disabled {
                            // Dimmed, so the eye tells a provider that is off
                            // from one that is simply not the current one.
                            Style::default()
                                .fg(theme.fg_dim)
                                .add_modifier(Modifier::DIM)
                        } else {
                            Style::default()
                                .fg(theme.list_title)
                                .add_modifier(Modifier::BOLD)
                        },
                    ),
                    Span::styled(
                        format!(" ({}) ", entry.provider_id),
                        if is_selected {
                            // On the highlight every span takes the row's own
                            // foreground: dimmed gray over the selection
                            // background does not read (lote 252).
                            Style::default().fg(theme.list_selected_fg)
                        } else {
                            Style::default().fg(theme.fg_dim)
                        },
                    ),
                ];

                if is_disabled {
                    // Still [ACTIVO] when the session kept it: that is the row
                    // that explains a refused turn, so it says both things.
                    if entry.current {
                        spans.push(Span::styled(
                            badge_active.clone(),
                            if is_selected {
                                Style::default()
                                    .fg(theme.list_selected_fg)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                                    .fg(Color::Green)
                                    .add_modifier(Modifier::BOLD)
                            },
                        ));
                    }
                    spans.push(Span::styled(
                        badge_disabled.clone(),
                        if is_selected {
                            Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default()
                                .fg(theme.warning)
                                .add_modifier(Modifier::BOLD)
                        },
                    ));
                } else if entry.source == ProviderPickerSource::Custom {
                    spans.push(Span::styled(
                        badge_custom.clone(),
                        if is_selected {
                            Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default()
                                .fg(theme.accent)
                                .add_modifier(Modifier::BOLD)
                        },
                    ));
                } else if entry.source == ProviderPickerSource::ServerAddable {
                    spans.push(Span::styled(
                        badge_add.clone(),
                        if is_selected {
                            Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default()
                                .fg(theme.accent)
                                .add_modifier(Modifier::BOLD)
                        },
                    ));
                } else {
                    if entry.current {
                        spans.push(Span::styled(
                            badge_active.clone(),
                            if is_selected {
                                Style::default()
                                    .fg(theme.list_selected_fg)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                                    .fg(Color::Green)
                                    .add_modifier(Modifier::BOLD)
                            },
                        ));
                    } else if entry.configured {
                        spans.push(Span::styled(
                            badge_connected.clone(),
                            if is_selected {
                                Style::default()
                                    .fg(theme.list_selected_fg)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default().fg(Color::Green)
                            },
                        ));
                    }

                    if entry.requires_api_key() && !entry.api_key_configured {
                        spans.push(Span::styled(
                            badge_no_key.clone(),
                            if is_selected {
                                Style::default()
                                    .fg(theme.list_selected_fg)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                                    .fg(theme.error)
                                    .add_modifier(Modifier::BOLD)
                            },
                        ));
                    }
                }

                let detail_style = if is_selected {
                    Style::default().fg(theme.list_selected_fg)
                } else {
                    Style::default().fg(theme.fg_dim)
                };

                let item = ListItem::new(vec![
                    Line::from(spans),
                    Line::from(vec![Span::styled(
                        format!("  {}", entry.detail),
                        detail_style,
                    )]),
                ])
                .style(if is_selected {
                    Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
                } else {
                    Style::default()
                });

                if let Some(sep) = separator {
                    vec![sep, item]
                } else {
                    vec![item]
                }
            })
            .collect();

        let selected_item = modal.rendered_item_index_for_visual(modal.selected);
        let (offset, selected_in_view) =
            modal.settle_list_scroll(chunks[2].height, &mut app.modal_list_seen);
        let mut state = ListState::default()
            .with_selected(selected_item.filter(|_| selected_in_view))
            .with_offset(offset);
        f.render_stateful_widget(List::new(items), chunks[2], &mut state);

        // The help row that used to live here now rides the bottom border,
        // where it costs no height and cannot be scrolled away from. `chunks[3]`
        // is left empty rather than removed so the list keeps its own geometry.
    }
}

pub fn render_provider_custom_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(70, 72, f.area());
    app.modal_rendered_area = Some(area);
    let lang = app.lang.clone();
    let t = |key: &str| i18n::t_simple(&lang, key).to_string();

    let modal = match app.modal.as_mut() {
        Some(AppModal::ProviderCustom(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", t("provider-custom-title")))
        .border_style(Style::default().fg(theme.primary));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 2,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .split(inner);

    fn field_block<'a>(title: &'a str, focused: bool, theme: &'a Theme) -> Block<'a> {
        let color = if focused { theme.primary } else { theme.fg_dim };
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(format!(" {} ", title))
            .border_style(Style::default().fg(color))
    }

    let id_focus = modal.focused_field == ProviderCustomField::Id;
    f.render_widget(
        Paragraph::new(modal.id.as_str())
            .block(field_block(&t("provider-custom-field-id"), id_focus, theme))
            .style(Style::default().fg(theme.fg)),
        chunks[0],
    );

    let label_focus = modal.focused_field == ProviderCustomField::Label;
    f.render_widget(
        Paragraph::new(modal.label.as_str())
            .block(field_block(
                &t("provider-custom-field-label"),
                label_focus,
                theme,
            ))
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let base_focus = modal.focused_field == ProviderCustomField::BaseUrl;
    f.render_widget(
        Paragraph::new(modal.base_url.as_str())
            .block(field_block(
                &t("provider-custom-field-base-url"),
                base_focus,
                theme,
            ))
            .style(Style::default().fg(theme.fg)),
        chunks[2],
    );

    let model_focus = modal.focused_field == ProviderCustomField::Model;
    f.render_widget(
        Paragraph::new(modal.model.as_str())
            .block(field_block(
                &t("provider-custom-field-model"),
                model_focus,
                theme,
            ))
            .style(Style::default().fg(theme.fg)),
        chunks[3],
    );

    let format_focus = modal.focused_field == ProviderCustomField::Format;
    f.render_widget(
        Paragraph::new(format!("< {} >", modal.format.label(&lang)))
            .block(field_block(
                &t("provider-custom-field-format"),
                format_focus,
                theme,
            ))
            .style(Style::default().fg(theme.fg)),
        chunks[4],
    );

    let auth_focus = modal.focused_field == ProviderCustomField::Auth;
    f.render_widget(
        Paragraph::new(format!("< {} >", modal.auth.label(&lang)))
            .block(field_block(
                &t("provider-custom-field-auth"),
                auth_focus,
                theme,
            ))
            .style(Style::default().fg(theme.fg)),
        chunks[5],
    );

    let key_focus = modal.focused_field == ProviderCustomField::ApiKey;
    let key_text = if modal.show_key {
        modal.api_key.clone()
    } else {
        "*".repeat(modal.api_key.chars().count())
    };
    let key_title = if modal.auth == ProviderCustomAuth::Inline {
        t("provider-custom-field-api-key")
    } else {
        t("provider-custom-field-api-key-inactive")
    };
    let key_style = if modal.auth == ProviderCustomAuth::Inline {
        theme.fg
    } else {
        theme.fg_dim
    };
    f.render_widget(
        Paragraph::new(key_text)
            .block(field_block(&key_title, key_focus, theme))
            .style(Style::default().fg(key_style)),
        chunks[6],
    );

    let env_focus = modal.focused_field == ProviderCustomField::ApiKeyEnv;
    let env_title = if modal.auth == ProviderCustomAuth::Env {
        t("provider-custom-field-api-key-env")
    } else {
        t("provider-custom-field-api-key-env-inactive")
    };
    let env_style = if modal.auth == ProviderCustomAuth::Env {
        theme.fg
    } else {
        theme.fg_dim
    };
    f.render_widget(
        Paragraph::new(modal.api_key_env.as_str())
            .block(field_block(&env_title, env_focus, theme))
            .style(Style::default().fg(env_style)),
        chunks[7],
    );

    if let Some(err) = modal.error.as_ref() {
        f.render_widget(
            Paragraph::new(err.clone()).style(Style::default().fg(theme.error)),
            chunks[8],
        );
    }

    f.render_widget(
        Paragraph::new(t("provider-custom-keys")).style(Style::default().fg(theme.fg_dim)),
        chunks[9],
    );
}

/// A rotating half-filled circle. Marks in-progress sessions in the picker —
/// a big, clearly-animated glyph (our own look, not opencode's tiny dots).
/// Finished sessions get a static green ✓ instead, so done vs running reads at
/// a glance rather than relying on a subtle grey→white shade.
const SESSION_SPINNER: [&str; 4] = ["◐", "◓", "◑", "◒"];

/// The badge a session picker row wears when the session was not started by
/// the TUI. `None` for an ordinary session: old index files have no origin and
/// must not grow a badge.
pub fn session_origin_badge(origin: Option<&str>) -> Option<String> {
    match origin {
        Some("mcp") => Some("[mcp]".into()),
        Some("cli") => Some("[cli]".into()),
        // A session from another computer says which one further down the row;
        // a second badge repeating "remote" only takes width.
        Some("remote") => None,
        Some(other) => Some(format!("[{other}]")),
        None => None,
    }
}

pub fn render_session_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(80, 80, f.area());
    app.modal_rendered_area = Some(area);
    let lang = app.lang.clone();

    // Which on-disk entries map to a currently-running in-memory session.
    // Computed before the mutable modal borrow below.
    let running_ids: std::collections::HashSet<String> = app
        .sessions
        .values()
        .filter(|s| s.is_agent_running)
        .filter_map(|s| s.session.as_ref().map(|e| e.id.clone()))
        .collect();
    // Wall-clock-driven frame so the dot advances even across irregular redraws.
    let spinner = SESSION_SPINNER[((chrono::Local::now().timestamp_millis() / 150)
        .rem_euclid(SESSION_SPINNER.len() as i64)) as usize];
    let elsewhere_label = crate::tui::i18n::t_simple(&lang, "session-picker-elsewhere").to_string();
    let no_preview = crate::tui::i18n::t_simple(&lang, "session-picker-no-preview").to_string();
    // Which rows are copies of another computer's session: the row says on
    // which computer and when it last saved, and opening it brings it here.
    let remote_rows: std::collections::HashMap<String, (String, bool)> = app
        .remote_copies
        .iter()
        .map(|row| (row.id.clone(), (row.machine.clone(), row.connected)))
        .collect();

    let modal = match app.modal.as_mut() {
        Some(AppModal::SessionPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    // The keys this modal answers to, most important first. Ctrl+D is the one
    // with consequences; while a title is being typed, the two keys that end
    // the edit take over.
    let session_hints = if modal.renaming.is_some() {
        hints::Legend::new(
            &lang,
            &[
                ("Enter", "session-rename-save-hint"),
                ("Esc", "session-rename-cancel-hint"),
            ],
        )
    } else {
        hints::Legend::new(
            &lang,
            &[
                ("Ctrl+R", "session-rename-hint"),
                ("Ctrl+D", hints::label::DELETE_TWICE),
                ("↑↓", hints::label::MOVE),
                ("Enter", hints::label::OPEN),
                ("Esc", hints::label::CLOSE),
            ],
        )
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", modal.title))
        .title_bottom(hint_line(
            &fit_hints(&session_hints.hints(), area.width.saturating_sub(2) as usize),
            theme,
        ))
        .border_style(Style::default().fg(theme.primary));

    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Length(3), // Filter
            Constraint::Min(0),    // List
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let filter_style = if modal.regex_error.is_some() {
        Style::default().fg(theme.error)
    } else {
        Style::default().fg(theme.primary)
    };

    f.render_widget(
        Paragraph::new(modal.filter.clone())
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(
                        " {} ",
                        i18n::t_simple(&lang, "picker-filter-regex")
                    ))
                    .border_style(filter_style),
            )
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let items: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let entry = &modal.entries[idx];
            let is_selected = i == modal.selected;
            // Armed by a first Ctrl+D. The row turns danger-coloured and its
            // status glyph becomes a cross, so "one more press deletes this"
            // is visible on the row itself and not only in a message that
            // scrolls away.
            let is_armed = modal.pending_delete.as_deref() == Some(entry.id.as_str());
            // The row's own foreground on the highlight. An armed row keeps
            // the dark bg text: its background is the danger color, not the
            // selection (lote 253).
            let row_fg = if is_armed {
                theme.bg
            } else {
                theme.list_selected_fg
            };

            let title_style = if is_selected {
                Style::default().fg(row_fg).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.list_title)
                    .add_modifier(Modifier::BOLD)
            };

            let date_style = if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg_dim)
            };

            let preview_style = if is_selected {
                Style::default().fg(row_fg)
            } else {
                Style::default().fg(theme.fg)
            };

            let no_title = crate::tui::i18n::t_simple(&lang, "no-title");
            let title = entry
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .or(entry.preview.as_deref().filter(|p| !p.trim().is_empty()))
                .unwrap_or(&no_title);
            let age = humanize_age(&entry.last_updated, &lang);

            // In-progress → animated rotating circle (accent); finished → a
            // clear static green ✓ so the two states are unmistakable.
            let is_running = running_ids.contains(&entry.id);
            let is_elsewhere = !is_running && modal.held_elsewhere.contains(&entry.id);
            let marker = if is_armed {
                // Single-width on purpose: a 🗑 emoji renders two cells wide in
                // most terminals and would shunt every armed row one column
                // out of line with its neighbours.
                "✗ ".to_string()
            } else if is_running {
                format!("{} ", spinner)
            } else if is_elsewhere {
                "⧉ ".to_string()
            } else {
                "✓ ".to_string()
            };
            let marker_style = if is_selected {
                Style::default().fg(row_fg).add_modifier(Modifier::BOLD)
            } else if is_running {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else if is_elsewhere {
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.success)
                    .add_modifier(Modifier::BOLD)
            };

            let mut header = vec![
                Span::styled(marker, marker_style),
                Span::styled(format!("{:<28}", title), title_style),
                Span::styled(format!(" [{}] ", age), date_style),
                Span::styled(entry.last_updated.clone(), date_style),
            ];
            // Ctrl+R: the title becomes a field in the same row, so the person
            // edits what they are looking at and not a copy of it elsewhere.
            if modal
                .renaming
                .as_ref()
                .is_some_and(|rename| rename.session_id == entry.id)
            {
                let rename = modal.renaming.as_ref().expect("checked just above");
                let field = format!("{}▏", rename.input);
                header = vec![
                    Span::styled("✎ ", marker_style),
                    Span::styled(format!("{:<28}", field), title_style),
                    Span::styled(format!(" [{}] ", age), date_style),
                    Span::styled(entry.last_updated.clone(), date_style),
                ];
            }
            if let Some(badge) = session_origin_badge(entry.origin.as_deref()) {
                header.push(Span::styled(
                    format!(" {badge}"),
                    if is_selected {
                        Style::default().fg(row_fg).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD)
                    },
                ));
            }
            if let Some((machine, connected)) = remote_rows.get(&entry.id) {
                // Which computer has it, and whether it is there right now:
                // the two things that decide whether `/take` can ask it
                // to let go.
                let label = if *connected {
                    format!(" {machine}")
                } else {
                    format!(
                        " {machine} · {}",
                        crate::tui::i18n::t_simple(&lang, "session-picker-remote-away")
                    )
                };
                header.push(Span::styled(
                    label,
                    if is_selected {
                        Style::default().fg(row_fg).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.accent)
                    },
                ));
            }
            if is_elsewhere {
                header.push(Span::styled(
                    format!(" {}", elsewhere_label),
                    if is_selected {
                        Style::default().fg(row_fg).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.warning)
                    },
                ));
            }

            ListItem::new(vec![
                Line::from(header),
                Line::from(vec![Span::styled(
                    format!(
                        "  {}",
                        entry.preview.as_deref().unwrap_or(no_preview.as_str())
                    ),
                    preview_style,
                )]),
            ])
            .style(if is_armed {
                Style::default().bg(theme.error).fg(theme.bg)
            } else if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default()
            })
        })
        .collect();

    // Drawn from a persistent offset, not from zero: the wheel scrolls this
    // window and leaves the highlight alone, and a click can be mapped back
    // to the row it landed on (`list_view`).
    let list_area = chunks[2];
    let visible = (list_area.height / 2) as usize;
    let len = items.len();
    let selected = modal.selected;
    let offset = crate::tui::list_view::settle(
        &mut modal.scroll,
        &mut app.modal_list_seen,
        selected,
        len,
        visible,
    );
    let shown: Vec<ListItem> = items.into_iter().skip(offset).take(visible).collect();
    let mut state = ListState::default()
        .with_selected(selected.checked_sub(offset).filter(|row| *row < visible));
    f.render_stateful_widget(List::new(shown), list_area, &mut state);
    app.modal_list = Some(crate::tui::list_view::ListGeometry {
        top: list_area.y,
        item_height: 2,
        offset,
        len,
        visible,
    });
}

pub fn render_mcp_action_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(60, 50, f.area());
    app.modal_rendered_area = Some(area);
    let lang = app.lang.clone();

    let modal = match app.modal.as_mut() {
        Some(AppModal::McpActionPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let legend = hints::list_hints(&lang);
    let block = hints::picker_block(modal.title.clone(), &legend.hints(), area.width, theme);

    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Min(0),    // List
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let items: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let item = &modal.items[idx];
            let is_selected = i == modal.selected;

            let label_style = if is_selected {
                Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.list_title)
                    .add_modifier(Modifier::BOLD)
            };

            ListItem::new(vec![
                Line::from(vec![Span::styled(&item.label, label_style)]),
                Line::from(vec![Span::styled(
                    format!("  {}", item.detail),
                    if is_selected {
                        Style::default().fg(theme.list_selected_fg)
                    } else {
                        Style::default().fg(theme.fg_dim)
                    },
                )]),
            ])
            .style(if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default()
            })
        })
        .collect();

    // The shared list: two rows per action (name and what it does).
    app.modal_list = Some(crate::tui::list_view::draw(
        f,
        chunks[1],
        items,
        2,
        modal.selected,
        &mut modal.scroll,
        &mut app.modal_list_seen,
    ));
}

pub fn render_mcp_registry_picker_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(80, 80, f.area());
    app.modal_rendered_area = Some(area);
    let lang = app.lang.clone();

    let modal = match app.modal.as_mut() {
        Some(AppModal::McpRegistryPicker(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let type_word = hints::word(&lang, hints::label::TYPE);
    let legend = hints::Legend::new(
        &lang,
        &[
            (type_word.as_str(), hints::label::FILTER),
            ("↑↓", hints::label::MOVE),
            ("Enter", hints::label::CHOOSE),
            ("Esc", hints::label::CLOSE),
        ],
    );
    let block = hints::picker_block(modal.title.clone(), &legend.hints(), area.width, theme);

    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Subtitle
            Constraint::Length(3), // Filter
            Constraint::Min(0),    // List
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.subtitle.clone()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    let filter_style = if modal.regex_error.is_some() {
        Style::default().fg(theme.error)
    } else {
        Style::default().fg(theme.primary)
    };

    f.render_widget(
        Paragraph::new(modal.filter.clone())
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(
                        " {} ",
                        i18n::t_simple(&lang, "mcp-registry-filter")
                    ))
                    .border_style(filter_style),
            )
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let items: Vec<ListItem> = modal
        .filtered_indices
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let entry = &modal.entries[idx];
            let is_selected = i == modal.selected;

            let title_style = if is_selected {
                Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.list_title)
                    .add_modifier(Modifier::BOLD)
            };

            let meta_style = if is_selected {
                // Categories and homepage ride the highlight too: dimmed gray
                // over the selection background does not read (lote 252).
                Style::default().fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg_dim)
            };

            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(format!("{:<25}", entry.name), title_style),
                    Span::styled(format!(" [{}]", entry.categories.join(", ")), meta_style),
                ]),
                Line::from(vec![Span::styled(
                    format!("  {}", entry.description),
                    if is_selected {
                        Style::default().fg(theme.list_selected_fg)
                    } else {
                        Style::default().fg(theme.fg)
                    },
                )]),
                Line::from(vec![Span::styled(
                    format!("  {}", entry.homepage),
                    meta_style,
                )]),
            ])
            .style(if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default()
            })
        })
        .collect();

    // The shared list: three rows per entry (name, description, homepage).
    app.modal_list = Some(crate::tui::list_view::draw(
        f,
        chunks[2],
        items,
        3,
        modal.selected,
        &mut modal.scroll,
        &mut app.modal_list_seen,
    ));
}

/// The lines of a generation result worth keeping under its picture: the
/// "Generated with …" sentence and the cost. Found by the file path, so the
/// viewer needs nothing passed in beyond the path it already has.
fn generation_caption(app: &App, path: &str) -> Vec<String> {
    let wanted = format!("path: {path}");
    let session = app.active_session();
    let finished = session
        .into_iter()
        .flat_map(|s| s.messages.iter().flat_map(|m| m.tools.iter()));
    let streaming = session
        .and_then(|s| s.streaming_response.as_ref())
        .into_iter()
        .flat_map(|stream| stream.tool_results.iter());
    for tool in finished.chain(streaming) {
        let Some(result) = &tool.result else { continue };
        if !result.output.lines().any(|l| l.trim() == wanted) {
            continue;
        }
        return result
            .output
            .lines()
            .filter(|l| l.starts_with("Generated with") || l.starts_with("Cost:"))
            .map(|l| l.trim().to_string())
            .collect();
    }
    Vec::new()
}

pub fn render_image_preview_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let path = match &app.modal {
        Some(AppModal::ImagePreview(path)) => path.clone(),
        _ => return,
    };

    let size = f.area();
    // For a generated picture: which model made it and what it cost, taken from
    // the tool result that produced the file.
    let caption = generation_caption(app, &path);

    // What the terminal said it can draw at start-up (see `detect_image_picker`);
    // character blocks when it said nothing. Both show the picture.
    let picker = crate::tui::image_picker();
    let is_graphical = true;

    // Load and cache the ResizeProtocol dynamically if it doesn't match the cached path
    let cache_hit = app
        .image_preview_cache
        .as_ref()
        .map_or(false, |(cached_path, _, _, _)| cached_path == &path);

    if !cache_hit {
        if let Ok(img) = image::ImageReader::open(&path).and_then(|r| {
            r.decode()
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
        }) {
            let img_w = img.width();
            let img_h = img.height();
            let protocol = picker.new_resize_protocol(img);
            app.image_preview_cache = Some((path.clone(), protocol, img_w, img_h));
        }
    }

    // Now, if we have the cached protocol, we can use its image dimensions to compute a perfect aspect-ratio modal!
    let modal_area = if is_graphical {
        if let Some((_, _, img_w, img_h)) = app.image_preview_cache {
            // Calculate a perfect aspect ratio bounding box that fits on screen!
            let font_w = picker.font_size().width as f32;
            let font_h = picker.font_size().height as f32;

            let cell_w = img_w as f32 / font_w;
            let cell_h = img_h as f32 / font_h;

            let max_modal_w = (size.width * 80) / 100;
            let max_modal_h = (size.height * 80) / 100;

            let border_padding_w = 6; // borders + internal padding
            let border_padding_h = 7 + caption.len() as u16; // borders + headers + caption

            let max_img_w = max_modal_w.saturating_sub(border_padding_w) as f32;
            let max_img_h = max_modal_h.saturating_sub(border_padding_h) as f32;

            if max_img_w > 0.0 && max_img_h > 0.0 {
                let scale = (max_img_w / cell_w).min(max_img_h / cell_h);
                let fit_img_w = (cell_w * scale).round() as u16;
                let fit_img_h = (cell_h * scale).round() as u16;

                let modal_w = fit_img_w + border_padding_w;
                let modal_h = fit_img_h + border_padding_h;

                let x = size.width.saturating_sub(modal_w) / 2;
                let y = size.height.saturating_sub(modal_h) / 2;

                Rect::new(x, y, modal_w, modal_h)
            } else {
                centered_rect(80, 80, size)
            }
        } else {
            centered_rect(80, 80, size)
        }
    } else {
        let modal_width = 64u16.min(size.width);
        let modal_height = 7u16;
        let modal_x = (size.width.saturating_sub(modal_width)) / 2;
        let modal_y = (size.height.saturating_sub(modal_height)).saturating_sub(2); // above input
        Rect::new(modal_x, modal_y, modal_width, modal_height)
    };

    f.render_widget(Clear, modal_area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .title(Span::styled(
            format!(" {} ", tr!(app, "image-preview-title")),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(modal_area);
    f.render_widget(block, modal_area);

    let file_name = std::path::Path::new(&path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    let file_size = std::fs::metadata(&path)
        .map(|m| {
            let b = m.len();
            if b >= 1_048_576 {
                format!("{:.1} MB", b as f64 / 1_048_576.0)
            } else if b >= 1_024 {
                format!("{:.1} KB", b as f64 / 1_024.0)
            } else {
                format!("{} B", b)
            }
        })
        .unwrap_or_else(|_| tr!(app, "image-preview-unknown-size").to_string());

    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                format!("  {}  ", tr!(app, "image-preview-file")),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(file_name, Style::default().fg(theme.fg)),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {}   ", tr!(app, "image-preview-size")),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(file_size, Style::default().fg(theme.fg)),
        ]),
        Line::from(Span::styled(
            format!("  {}", tr!(app, "image-preview-hint")),
            Style::default().fg(theme.fg_dim),
        )),
    ];
    for line in &caption {
        lines.push(Line::from(Span::styled(
            format!("  {line}"),
            Style::default().fg(theme.accent),
        )));
    }
    lines.push(Line::from(""));

    // Pad with empty lines so we leave a blank canvas for ratatui-image to draw the image graphics on top.
    let text_rows = 4 + caption.len() as u16;
    let image_rows = inner.height.saturating_sub(text_rows);
    for _ in 0..image_rows {
        lines.push(Line::from(""));
    }

    f.render_widget(Paragraph::new(lines), inner);

    // Render using ratatui-image if cached successfully
    if let Some((_, ref mut protocol, _, _)) = app.image_preview_cache {
        let img_area = Rect::new(
            inner.x + 2,
            inner.y + text_rows,
            inner.width.saturating_sub(4),
            inner.height.saturating_sub(text_rows),
        );

        if img_area.width > 0 && img_area.height > 0 {
            // `Scale`, not the default `Fit`: `Fit` only shrinks, so a frame
            // smaller than the box (a 1280×720 YouTube still) sat at its own size
            // in the top-left corner of a modal sized for it to fill (02-11).
            // Triangle keeps an enlarged picture from turning blocky.
            let widget = ratatui_image::StatefulImage::new().resize(ratatui_image::Resize::Scale(
                Some(ratatui_image::FilterType::Triangle),
            ));
            f.render_stateful_widget(widget, img_area, protocol);
        }
    }
}

#[cfg(test)]
mod rewind_modal_tests {
    use super::*;

    /// The picker's first step is the message, and its second is the scope;
    /// one line per message, with the rest of a long one marked.
    #[test]
    fn the_rewind_question_is_about_a_message_and_its_scope() {
        use crate::tui::app_rewind_picker::{RewindPickerModal, RewindScope};
        let entry = crate::tui::app_rewind_picker::RewindEntry {
            index: 3,
            role: blazer_common::MessageRole::User,
            text: "vuelve aquí\ncon más texto".to_string(),
            line: Some(7),
        };
        let modal = RewindPickerModal {
            entries: vec![entry.clone()],
            selected: 0,
            confirming: Some(3),
            scope: 1,
        };
        assert_eq!(modal.chosen().map(|e| e.index), Some(3));
        assert_eq!(modal.confirming_entry().map(|e| e.index), Some(3));
        assert_eq!(modal.scope(), RewindScope::ConversationAndFiles);
        assert_eq!(
            summarize_rewind_entry(&entry),
            "vuelve aquí …",
            "one line, and the rest is marked"
        );
    }
}

pub fn render_agents_list_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(70, 60, f.area());
    app.modal_rendered_area = Some(area);

    let lang = app.lang.clone();
    let modal = match app.modal.as_mut() {
        Some(AppModal::AgentsList(m)) => m,
        _ => return,
    };
    let t = |key: &str| i18n::t_simple(&lang, key).to_string();

    f.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", t("agent-form-list-title")))
        .border_style(Style::default().fg(theme.primary));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(inner);

    let subtitle = if modal.profiles.is_empty() {
        t("agent-form-list-empty")
    } else {
        i18n::t(
            &lang,
            "agent-form-list-count",
            &[("count", &modal.profiles.len())],
        )
        .to_string()
    };
    f.render_widget(
        Paragraph::new(subtitle).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    // The same filter box every picker has, so typing works here too.
    f.render_widget(
        Paragraph::new(modal.filter.clone())
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} ", t("agent-form-list-filter")))
                    .border_style(Style::default().fg(theme.primary)),
            )
            .style(Style::default().fg(theme.fg)),
        chunks[1],
    );

    let visible = modal.visible();
    if visible.is_empty() && !modal.filter.trim().is_empty() {
        f.render_widget(
            Paragraph::new(t("agent-form-list-no-match"))
                .style(Style::default().fg(theme.fg_dim)),
            chunks[2],
        );
    }

    let items: Vec<ListItem> = visible
        .iter()
        .map(|index| {
            let p = &modal.profiles[*index];
            let is_selected = *index == modal.selected;
            let row_style = if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg)
            };
            // The row's columns are screen text, so they are written in the
            // interface language: an English session read «proveedor=local»
            // (lote 73).
            let provider = match p.provider.as_deref() {
                Some(provider) => {
                    i18n::t(&lang, "agent-form-list-provider", &[("provider", &provider)])
                        .to_string()
                }
                None => t("agent-form-list-provider-inherited"),
            };
            let base = format!("{:<10}", p.base);
            let mut spans = vec![
                Span::styled(
                    format!("{:<24}", p.display()),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!(
                    " {} ",
                    i18n::t(&lang, "agent-form-list-base", &[("base", &base)])
                )),
                Span::raw(provider),
            ];
            if let Some(model) = p.model.as_deref() {
                spans.push(Span::raw(format!(
                    " {}",
                    i18n::t(&lang, "agent-form-list-model", &[("model", &model)])
                )));
            }
            ListItem::new(Line::from(spans)).style(row_style)
        })
        .collect();

    // The highlight is a PROFILE; the rows are what the filter let through. The
    // shared list takes the visual row, scrolls the window and says where each
    // row landed, so the pointer answers on the profile under it (lote 73).
    let highlight = visible
        .iter()
        .position(|index| *index == modal.selected)
        .unwrap_or(0);
    app.modal_list = Some(crate::tui::list_view::draw(
        f,
        chunks[2],
        items,
        1,
        highlight,
        &mut app.modal_scroll,
        &mut app.modal_list_seen,
    ));

    let status_text = modal.status.clone().unwrap_or_default();
    f.render_widget(
        Paragraph::new(status_text).style(Style::default().fg(theme.accent)),
        chunks[3],
    );

    f.render_widget(
        Paragraph::new(t("agent-form-list-footer")).style(Style::default().fg(theme.fg_dim)),
        chunks[4],
    );
    // The second line, because the first one already ran past a narrow box:
    // typing filters the list — the box above says so, the footer says what
    // the keys do.
    f.render_widget(
        Paragraph::new(t("agent-form-list-footer-filter")).style(Style::default().fg(theme.fg_dim)),
        chunks[5],
    );
}

/// How tall a field's box is. Only the system prompt gets room to breathe.
/// `text` with a visible cursor at `at`: the character the cursor sits on is
/// drawn reversed, and at the end of the text a reversed blank stands in for
/// it, so a field that has the focus always shows where the next character
/// goes — the same block the prompt draws, in one line.
fn with_cursor_line<'a>(text: &'a str, at: usize, focused: bool, theme: &Theme) -> Line<'a> {
    if !focused {
        return Line::from(text);
    }
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    let before = &text[..at];
    let under = text[at..].chars().next();
    let after = under.map(|c| &text[at + c.len_utf8()..]).unwrap_or("");
    let cursor_style = Style::default()
        .fg(theme.bg)
        .bg(theme.primary)
        .add_modifier(Modifier::REVERSED);
    let mut spans: Vec<Span<'a>> = Vec::new();
    if !before.is_empty() {
        spans.push(Span::raw(before));
    }
    match under {
        Some(c) => spans.push(Span::styled(c.to_string(), cursor_style)),
        None => spans.push(Span::styled(" ", cursor_style)),
    }
    if !after.is_empty() {
        spans.push(Span::raw(after));
    }
    Line::from(spans)
}

fn agent_field_rows(field: AgentFormField) -> u16 {
    match field {
        AgentFormField::SystemPrompt => 5,
        _ => 3,
    }
}

/// The rows the form spends on everything that is not a field: the help line
/// for the focused field (two rows, so a narrow terminal still shows it whole),
/// the error (when there is one) and the keys footer — three lines, because
/// saying `Shift+Tab` and the selector keys in one did not fit the box.
fn agent_form_chrome_rows(has_error: bool) -> u16 {
    2 + 3 + if has_error { 2 } else { 0 }
}

/// The first field to draw so the focused one is on screen, moving whole
/// fields at a time — a field cut in half is a field nobody can read.
fn agent_first_visible_field(heights: &[u16], focus: usize, viewport: u16) -> usize {
    let mut start = 0;
    while start < focus {
        let rows: u16 = heights[start..=focus].iter().sum();
        if rows <= viewport {
            break;
        }
        start += 1;
    }
    start
}

pub fn render_agent_new_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let lang = app.lang.clone();
    let fields = AgentFormField::ALL;
    let has_error = match app.modal.as_ref() {
        Some(AppModal::AgentNew(modal)) => modal.error.is_some(),
        _ => return,
    };
    // The box is as tall as its content: a form of eight fields in a tall
    // terminal used to draw a full-height frame with a hole underneath. In a
    // short one it keeps the room it has and the fields scroll under the focus.
    let content_rows: u16 = fields.iter().map(|field| agent_field_rows(*field)).sum::<u16>()
        + agent_form_chrome_rows(has_error);
    let area = shrink_to_content(centered_rect(70, 100, f.area()), content_rows);
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_mut() {
        Some(AppModal::AgentNew(m)) => m,
        _ => return,
    };
    let t = |key: &str| i18n::t_simple(&lang, key).to_string();
    let inherit = t("agent-form-inherit");

    f.render_widget(Clear, area);

    let is_editing = modal.editing.is_some();
    let title = if is_editing {
        t("agent-form-title-edit")
    } else {
        t("agent-form-title-new")
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", title))
        .border_style(Style::default().fg(theme.primary));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 2,
    });

    let mut constraints = vec![Constraint::Fill(1)]; // fields
    constraints.push(Constraint::Length(2)); // help for the focused field
    if has_error {
        constraints.push(Constraint::Length(2));
    }
    constraints.push(Constraint::Length(3)); // footer: moving, picking, saving
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);
    let help_chunk = 1;
    let error_chunk = 2;
    let footer_chunk = chunks.len() - 1;

    let heights: Vec<u16> = fields.iter().map(|field| agent_field_rows(*field)).collect();
    let focus_index = fields
        .iter()
        .position(|field| *field == modal.focused_field)
        .unwrap_or(0);
    let viewport = chunks[0].height;
    let start = agent_first_visible_field(&heights, focus_index, viewport);
    let mut rows: Vec<(AgentFormField, u16)> = Vec::new();
    let mut used = 0u16;
    for (index, field) in fields.iter().enumerate().skip(start) {
        let height = heights[index];
        if used + height > viewport {
            break;
        }
        used += height;
        rows.push((*field, height));
    }
    if rows.is_empty() {
        // A viewport too short for even one field: the focused field gets
        // whatever there is, so typing still lands somewhere visible.
        rows.push((modal.focused_field, viewport));
    }
    let field_constraints: Vec<Constraint> = rows
        .iter()
        .map(|(_, height)| Constraint::Length(*height))
        .collect();
    let rects = Layout::default()
        .direction(Direction::Vertical)
        .constraints(field_constraints)
        .split(chunks[0]);

    fn field_block<'a>(title: &'a str, focused: bool, theme: &'a Theme) -> Block<'a> {
        let color = if focused { theme.primary } else { theme.fg_dim };
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(format!(" {} ", title))
            .border_style(Style::default().fg(color))
    }

    let focused_field = modal.focused_field;
    for ((field, _), rect) in rows.iter().zip(rects.iter()) {
        let focused = *field == focused_field;
        match field {
            // Name — read-only once editing an existing profile (renaming
            // would mean moving a TOML section, an edge case the editor
            // doesn't handle).
            AgentFormField::Name => {
                let title = if is_editing {
                    t("agent-form-name-readonly")
                } else {
                    t("agent-form-name")
                };
                let color = if is_editing { theme.fg_dim } else { theme.fg };
                let name = with_cursor_line(
                    modal.name.as_str(),
                    modal.cursor.at(),
                    focused && !is_editing,
                    theme,
                );
                f.render_widget(
                    Paragraph::new(name)
                        .block(field_block(&title, focused, theme))
                        .style(Style::default().fg(color)),
                    *rect,
                );
            }
            AgentFormField::Base => {
                let text = modal.selector_line(AgentFormField::Base, &inherit);
                let title = t("agent-form-base");
                f.render_widget(
                    Paragraph::new(text)
                        .block(field_block(&title, focused, theme))
                        .style(Style::default().fg(theme.fg)),
                    *rect,
                );
            }
            AgentFormField::Provider => {
                let shown = modal.selector_line(AgentFormField::Provider, &inherit);
                let title = t("agent-form-provider");
                f.render_widget(
                    Paragraph::new(shown)
                        .block(field_block(&title, focused, theme))
                        .style(Style::default().fg(theme.fg)),
                    *rect,
                );
            }
            // Model — a selector when the selected provider (or the inherited
            // one) has a known model list, and free text only for a provider
            // whose models nobody knows.
            AgentFormField::Model => {
                let (title, text) = if modal.model_is_dropdown_mode() {
                    (
                        t("agent-form-model"),
                        modal.selector_line(AgentFormField::Model, &inherit),
                    )
                } else {
                    (t("agent-form-model-free"), modal.model_text.clone())
                };
                // Only the free-text model field has a cursor: the dropdown is
                // a selector, not something to type into.
                let line = with_cursor_line(
                    text.as_str(),
                    modal.cursor.at(),
                    focused && !modal.model_is_dropdown_mode(),
                    theme,
                );
                f.render_widget(
                    Paragraph::new(line)
                        .block(field_block(&title, focused, theme))
                        .style(Style::default().fg(theme.fg)),
                    *rect,
                );
            }
            AgentFormField::Description => {
                let title = t("agent-form-description");
                let description = with_cursor_line(
                    modal.description.as_str(),
                    modal.cursor.at(),
                    focused,
                    theme,
                );
                f.render_widget(
                    Paragraph::new(description)
                        .block(field_block(&title, focused, theme))
                        .style(Style::default().fg(theme.fg)),
                    *rect,
                );
            }
            AgentFormField::SystemPrompt => {
                let title = t("agent-form-system-prompt");
                let system_prompt = with_cursor_line(
                    modal.system_prompt.as_str(),
                    modal.cursor.at(),
                    focused,
                    theme,
                );
                f.render_widget(
                    Paragraph::new(system_prompt)
                        .wrap(Wrap { trim: false })
                        .block(field_block(&title, focused, theme))
                        .style(Style::default().fg(theme.fg)),
                    *rect,
                );
            }
            // Effort — a selector: the levels the chosen model declares, or
            // the generic ones. Typing here narrows it, like the others.
            AgentFormField::ReasoningEffort => {
                let shown = modal.selector_line(AgentFormField::ReasoningEffort, &inherit);
                let title = t("agent-form-reasoning-effort");
                f.render_widget(
                    Paragraph::new(shown)
                        .block(field_block(&title, focused, theme))
                        .style(Style::default().fg(theme.fg)),
                    *rect,
                );
            }
            AgentFormField::MaxIterations => {
                let title = t("agent-form-max-iterations");
                let max_iterations = with_cursor_line(
                    modal.max_iterations.as_str(),
                    modal.cursor.at(),
                    focused,
                    theme,
                );
                f.render_widget(
                    Paragraph::new(max_iterations)
                        .block(field_block(&title, focused, theme))
                        .style(Style::default().fg(theme.fg)),
                    *rect,
                );
            }
        }
    }

    // What the focused field is for, in one line: «Prompt de sistema» alone
    // told nobody what belongs in it. The arrows say when the form scrolls.
    let mut help = t(agent_field_help_key(modal.focused_field));
    let hidden_above = start > 0;
    let hidden_below = used < heights[start.min(heights.len() - 1)..].iter().sum::<u16>();
    if hidden_above {
        help.insert_str(0, "↑ ");
    }
    if hidden_below {
        help.push_str(" ↓");
    }
    f.render_widget(
        Paragraph::new(help)
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(theme.fg_dim)),
        chunks[help_chunk],
    );

    if has_error {
        if let Some(err) = modal.error.as_ref() {
            f.render_widget(
                Paragraph::new(err.clone()).style(Style::default().fg(theme.error)),
                chunks[error_chunk],
            );
        }
    }

    // Three lines, one job each: moving between the fields (Shift+Tab works
    // and was never written down), picking from a selector, and saving.
    let footer = vec![
        Line::from(t("agent-form-footer-nav")),
        Line::from(t("agent-form-footer-pick")),
        Line::from(t("agent-form-footer-save")),
    ];
    f.render_widget(
        Paragraph::new(footer).style(Style::default().fg(theme.fg_dim)),
        chunks[footer_chunk],
    );
}

/// The locale key of the one-line explanation shown under the form while
/// `field` has the focus.
fn agent_field_help_key(field: AgentFormField) -> &'static str {
    match field {
        AgentFormField::Name => "agent-form-help-name",
        AgentFormField::Base => "agent-form-help-base",
        AgentFormField::Provider => "agent-form-help-provider",
        AgentFormField::Model => "agent-form-help-model",
        AgentFormField::Description => "agent-form-help-description",
        AgentFormField::SystemPrompt => "agent-form-help-system-prompt",
        AgentFormField::ReasoningEffort => "agent-form-help-reasoning-effort",
        AgentFormField::MaxIterations => "agent-form-help-max-iterations",
    }
}

pub fn render_task_models_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let rows_len = match app.modal.as_ref() {
        Some(AppModal::TaskModels(m)) => m.rows.len(),
        _ => return,
    };
    // Row labels in the interface language, computed before `modal` takes its
    // mutable borrow of `app` below.
    let row_labels: Vec<String> = match app.modal.as_ref() {
        Some(AppModal::TaskModels(m)) => m
            .rows
            .iter()
            .map(|slot| task_slot_display(app, *slot))
            .collect(),
        _ => return,
    };
    // Row count grew with the "Por defecto" row; ask for the height the
    // content needs instead of a fixed 40% that clipped smaller terminals.
    let needed_height = 3 * rows_len as u16 + 8;
    let height_pct = ((needed_height as u32 * 100) / f.area().height.max(1) as u32)
        .clamp(40, 100) as u16;
    let lang = app.lang.clone();
    let area = centered_rect(64, height_pct, f.area());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_mut() {
        Some(AppModal::TaskModels(m)) => m,
        _ => return,
    };

    f.render_widget(Clear, area);

    let legend = hints::Legend::new(
        &lang,
        &[
            ("↑↓", hints::label::TASK),
            ("←→", hints::label::CHANGE),
            ("Enter", hints::label::MODEL),
            ("⌫", hints::label::CLEAR),
            ("Esc", hints::label::EXIT),
        ],
    );
    let block = hints::picker_block(
        crate::tui::i18n::t_simple(&lang, "task-models-title").to_string(),
        &legend.hints(),
        area.width,
        theme,
    );
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 2,
    });

    let mut constraints = vec![
        Constraint::Length(1), // Header (mode-dependent)
        Constraint::Length(1), // Gap
    ];
    for _ in &modal.rows {
        constraints.push(Constraint::Length(3));
    }
    constraints.push(Constraint::Length(1)); // Gap
    constraints.push(Constraint::Length(1)); // Footnote (mode-dependent)
    constraints.push(Constraint::Length(2)); // Error
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);
    let footnote_chunk = 2 + modal.rows.len() + 1;
    let error_chunk = footnote_chunk + 1;

    f.render_widget(
        Paragraph::new(modal.header.as_str()).style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    // The label column grows with the longest row name, so a localized label
    // ("Revisor del modo auto") is not cut into the provider column.
    let label_width = row_labels
        .iter()
        .map(|label| label.chars().count())
        .max()
        .unwrap_or(12)
        .max(12);
    let inherited = i18n::t_simple(&lang, "task-models-inherited").to_string();
    let off = i18n::t_simple(&lang, "task-models-off").to_string();

    for (i, _) in modal.rows.iter().enumerate() {
        let selected = i == modal.selected;
        let style = if selected {
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg)
        };
        let marker = if selected { "> " } else { "  " };
        let provider = modal
            .provider_options
            .get(i)
            .and_then(|options| options.get(modal.provider_index[i]))
            .cloned()
            .unwrap_or_else(|| inherited.clone());
        // «(heredado)» is the value the file stores; what a row shows is the
        // word of the interface it is being read in (lote 73).
        let provider = if provider == crate::tui::task_models::INHERITED {
            inherited.clone()
        } else if provider == crate::tui::task_models::RECAP_OFF {
            // The recap's «off» is stored as a sentinel for the same reason
            // «(heredado)» is: the file holds one value, the row says it in the
            // language being read.
            off.clone()
        } else {
            provider
        };
        let model = modal.model_cell(i);
        let model = if model == crate::tui::task_models::INHERITED {
            inherited.clone()
        } else {
            model
        };
        let text = format!(
            "{}{:<width$} {:<16} {}",
            marker,
            row_labels[i],
            provider,
            model,
            width = label_width + 1,
        );
        f.render_widget(Paragraph::new(text).style(style), chunks[2 + i]);
    }

    // The header and footnote are the only mode-dependent strings: server mode
    // asks the server, direct mode edits what this TUI dials itself.
    let footnote = i18n::t(
        &lang,
        if modal.is_server {
            "task-models-footnote-server"
        } else {
            "task-models-footnote-direct"
        },
        &[("inherit", &inherited)],
    )
    .to_string();
    f.render_widget(
        Paragraph::new(footnote).style(Style::default().fg(theme.fg_dim)),
        chunks[footnote_chunk],
    );

    if let Some(err) = modal.error.clone() {
        f.render_widget(
            Paragraph::new(err).style(Style::default().fg(theme.error)),
            chunks[error_chunk],
        );
    }

    // Geometry for the pointer: a `/models` row is its three lines, and the
    // rows are drawn straight into their chunks instead of a `List` because a
    // row carries two columns and the marker (they used to be one paragraph
    // each). Recording where they landed is what hover and a click need
    // (lote 73), and it comes from this same layout — so the row under the
    // pointer is the row the click acts on.
    if let Some(first) = chunks.get(2) {
        let visible = chunks
            .iter()
            .skip(2)
            .take(rows_len)
            .take_while(|chunk| chunk.height > 0)
            .count();
        app.modal_list = Some(crate::tui::list_view::ListGeometry {
            top: first.y,
            item_height: 3,
            offset: 0,
            len: rows_len,
            visible,
        });
    }
}

pub fn render_agent_delete_confirm_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(50, 25, f.area());
    app.modal_rendered_area = Some(area);

    let lang = app.lang.clone();
    let name = match app.modal.as_ref() {
        Some(AppModal::AgentDeleteConfirm { name, .. }) => name.clone(),
        _ => return,
    };

    f.render_widget(Clear, area);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(
            " {} ",
            i18n::t_simple(&lang, "agent-delete-confirm-title")
        ))
        .border_style(Style::default().fg(theme.error));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 2,
    });

    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            i18n::t(&lang, "agent-delete-confirm-question", &[("name", &name)]).to_string(),
            Style::default()
                .fg(theme.primary)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::raw(
            i18n::t_simple(&lang, "agent-delete-confirm-body").to_string(),
        )),
        Line::from(""),
        Line::from(Span::styled(
            i18n::t_simple(&lang, "agent-delete-confirm-keys").to_string(),
            Style::default().fg(theme.fg_dim),
        )),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: false }),
        inner,
    );
}

/// The remote control's two questions, as a list: the hand-over's yes and
/// `/remote folder`'s folder. Arrows walk it, Enter runs the order the row
/// stands for, Esc leaves it — the shape every other picker here has.
pub fn render_remote_prompt_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    let area = centered_rect(64, 40, f.area());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_ref() {
        Some(AppModal::RemotePrompt(modal)) => modal.clone(),
        _ => return,
    };

    f.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", modal.title))
        .border_style(Style::default().fg(theme.primary));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(modal.question.clone())
            .style(Style::default().fg(theme.fg_dim))
            .wrap(Wrap { trim: false }),
        chunks[0],
    );

    let items: Vec<ListItem> = modal
        .choices
        .iter()
        .enumerate()
        .map(|(index, choice)| {
            use crate::tui::app_remote::RemotePromptChoice;
            let label = match choice {
                RemotePromptChoice::TakeYes => {
                    i18n::t_simple(&app.lang, "remote-prompt-take-yes").to_string()
                }
                RemotePromptChoice::TakeNo => {
                    i18n::t_simple(&app.lang, "remote-prompt-take-no").to_string()
                }
                RemotePromptChoice::Folder(folder) => i18n::t(
                    &app.lang,
                    "remote-prompt-folder-here",
                    &[("folder", &folder.display().to_string())],
                )
                .to_string(),
                RemotePromptChoice::FolderManual => {
                    i18n::t_simple(&app.lang, "remote-prompt-folder-manual").to_string()
                }
            };
            ListItem::new(Line::from(Span::raw(label))).style(if index == modal.selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg)
            })
        })
        .collect();
    // The shared list: the question is a list of orders, so the pointer marks
    // one and a click runs it, as Enter does (lote 73).
    app.modal_list = Some(crate::tui::list_view::draw(
        f,
        chunks[1],
        items,
        1,
        modal.selected,
        &mut app.modal_scroll,
        &mut app.modal_list_seen,
    ));

    f.render_widget(
        Paragraph::new(i18n::t_simple(&app.lang, "remote-prompt-keys").to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[2],
    );
}

/// Row within the Target screen's inner area holding the Acción line (with
/// the clickable Push/Pull labels). Shared between the renderer and
/// `app_click.rs`'s `modal_click_action` so clicks line up with what's drawn.
pub const SYNC_TARGET_ACTION_ROW: u16 = 1;
/// Row within the Target screen's inner area where the target list starts
/// (below the title + categoria + action rows).
pub const SYNC_TARGET_LIST_START_ROW: u16 = 5;
/// Row within the Sessions screen's inner area where the diff list starts.
pub const SYNC_SESSIONS_LIST_START_ROW: u16 = 2;
/// Fraction point (as a percentage of Acción row width) that separates a
/// Push click from a Pull click — Push is always drawn left of Pull, so a
/// left/right split of the row is robust regardless of the variable-width
/// "Acción: <label>" prefix text.
pub const SYNC_TARGET_ACTION_SPLIT_PERCENT: u16 = 55;
/// Row within the Confirm screen's inner area holding the
/// "[Enter] Confirmar" line (see `render_sync_confirm_screen`'s `lines` Vec).
pub const SYNC_CONFIRM_BUTTON_ROW: u16 = 6;

fn sync_category_label(app: &App, category: crate::tui::app_sync_modal::SyncCategory) -> String {
    use crate::tui::app_sync_modal::SyncCategory;
    match category {
        SyncCategory::Memory => tr!(app, "sync-category-memory").to_string(),
        SyncCategory::Sessions => tr!(app, "sync-category-sessions").to_string(),
        SyncCategory::Both => tr!(app, "sync-category-both").to_string(),
    }
}

fn sync_diff_tag_label(
    app: &App,
    tag: &crate::tui::app_sync_modal::SessionDiffTag,
) -> (String, bool) {
    // (label, is_warning) — warning-ish tags get the warning color downstream.
    use crate::tui::app_sync_modal::SessionDiffTag;
    match tag {
        SessionDiffTag::Nuevo => (tr!(app, "sync-diff-nuevo").to_string(), false),
        SessionDiffTag::Editado => (tr!(app, "sync-diff-editado").to_string(), true),
        SessionDiffTag::Eliminado => (tr!(app, "sync-diff-eliminado").to_string(), true),
        SessionDiffTag::SinCambios => (tr!(app, "sync-diff-sin-cambios").to_string(), false),
    }
}

/// Render the `/sync` modal — one block per `SyncScreen` variant.
pub fn render_sync_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    use crate::tui::app_sync_modal::SyncScreen;

    let area = centered_rect(70, 75, f.area());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_ref() {
        Some(AppModal::Sync(m)) => m.clone(),
        _ => return,
    };

    f.render_widget(Clear, area);

    let title = match modal.screen {
        SyncScreen::Target => format!(" {} ", tr!(app, "sync-title-target")),
        SyncScreen::Sessions => format!(" {} ", tr!(app, "sync-title-sessions")),
        SyncScreen::Confirm => format!(" {} ", tr!(app, "sync-title-confirm")),
        SyncScreen::BindMemo => format!(" {} ", tr!(app, "sync-title-bindmemo")),
        SyncScreen::Overwrite => format!(" {} ", tr!(app, "sync-title-overwrite")),
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(title)
        .border_style(Style::default().fg(theme.primary));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 2,
    });

    match modal.screen {
        SyncScreen::Target => render_sync_target_screen(f, app, inner, &modal, theme),
        SyncScreen::Sessions => render_sync_sessions_screen(f, app, inner, &modal, theme),
        SyncScreen::Confirm => render_sync_confirm_screen(f, app, inner, &modal, theme),
        SyncScreen::BindMemo => render_sync_bind_memo_screen(f, app, inner, &modal, theme),
        SyncScreen::Overwrite => render_sync_overwrite_screen(f, app, inner, &modal, theme),
    }
}

fn action_label(app: &App, action: Option<crate::tui::app_sync_modal::SyncAction>) -> String {
    use crate::tui::app_sync_modal::SyncAction;
    match action {
        Some(SyncAction::Push) => tr!(app, "sync-action-push").to_string(),
        Some(SyncAction::Pull) => tr!(app, "sync-action-pull").to_string(),
        None => tr!(app, "sync-action-none").to_string(),
    }
}

fn render_sync_target_screen(
    f: &mut Frame,
    app: &App,
    inner: Rect,
    modal: &crate::tui::app_sync_modal::SyncModal,
    theme: &Theme,
) {
    let show_bind = modal.target_index != usize::MAX
        && matches!(
            modal.category,
            crate::tui::app_sync_modal::SyncCategory::Memory
                | crate::tui::app_sync_modal::SyncCategory::Both
        );

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),                             // 0: Categoria
            Constraint::Length(1),                             // 1: Acción
            Constraint::Length(if show_bind { 1 } else { 0 }), // 2: Vínculo
            Constraint::Length(if show_bind { 1 } else { 0 }), // 3: Vínculo picker
            Constraint::Length(1),                             // 4: spacer
            Constraint::Length(1),                             // 5: "Destino:" label
            Constraint::Length(1),                             // 6: spacer
            Constraint::Min(3),                                // 7: Target list
            Constraint::Length(2),                             // 8: Error
            Constraint::Length(1),                             // 9: Footer
        ])
        .split(inner);

    f.render_widget(
        Line::from(vec![
            Span::styled(
                format!("{} ", tr!(app, "sync-label-category")),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(
                format!("< {} >", sync_category_label(app, modal.category)),
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {}", tr!(app, "sync-tab-to-change")),
                Style::default().fg(theme.fg_dim),
            ),
        ]),
        chunks[0],
    );

    f.render_widget(
        Line::from(vec![
            Span::styled(
                format!("{} ", tr!(app, "sync-label-action")),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(
                action_label(app, modal.action),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("   ", Style::default()),
            Span::styled(
                tr!(app, "sync-btn-push").to_string(),
                Style::default()
                    .fg(theme.success)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                if modal.target_index == usize::MAX {
                    tr!(app, "sync-btn-pull-unavailable").to_string()
                } else {
                    tr!(app, "sync-btn-pull").to_string()
                },
                if modal.target_index == usize::MAX {
                    Style::default().fg(theme.fg_dim)
                } else {
                    Style::default()
                        .fg(theme.success)
                        .add_modifier(Modifier::BOLD)
                },
            ),
        ]),
        chunks[1],
    );

    if show_bind {
        let bind_text = match modal.memory_bind_choice.as_ref() {
            Some(target) => format!("→ {target}"),
            None => tr!(app, "sync-memory-bind-own").to_string(),
        };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!("{} ", tr!(app, "sync-memory-bind-label")),
                    Style::default().fg(theme.fg_dim),
                ),
                Span::styled(
                    bind_text,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    tr!(app, "sync-btn-change").to_string(),
                    Style::default().fg(theme.success),
                ),
            ])),
            chunks[2],
        );
        if !modal.memory_bind_targets.is_empty() {
            // The picker is triggered by pressing B; when active, show targets here.
        }
    }

    f.render_widget(
        Paragraph::new(tr!(app, "sync-target-prompt").to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[5],
    );

    let mut items: Vec<ListItem> = Vec::with_capacity(modal.available_slugs.len() + 1);
    let nuevo_selected = modal.target_index == usize::MAX;
    let nuevo_label = if nuevo_selected {
        tr!(app, "sync-new-typing", name = modal.new_slug_name).to_string()
    } else {
        tr!(app, "sync-new").to_string()
    };
    items.push(
        ListItem::new(Line::from(Span::styled(
            nuevo_label,
            if nuevo_selected {
                Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            },
        )))
        .style(if nuevo_selected {
            Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
        } else {
            Style::default()
        }),
    );
    for (idx, folder) in modal.available_slugs.iter().enumerate() {
        let is_selected = modal.target_index == idx;
        items.push(
            ListItem::new(Line::from(Span::styled(
                tr!(
                    app,
                    "sync-slug-sessions",
                    slug = folder.slug,
                    count = folder.sessions
                )
                .to_string(),
                if is_selected {
                    Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg)
                },
            )))
            .style(if is_selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default()
            }),
        );
    }
    f.render_widget(List::new(items), chunks[7]);

    if let Some(err) = modal.error.as_ref() {
        f.render_widget(
            Paragraph::new(err.clone()).style(Style::default().fg(theme.error)),
            chunks[8],
        );
    }

    f.render_widget(
        Paragraph::new(tr!(app, "sync-target-footer").to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[9],
    );
}

fn render_sync_sessions_screen(
    f: &mut Frame,
    app: &App,
    inner: Rect,
    modal: &crate::tui::app_sync_modal::SyncModal,
    theme: &Theme,
) {
    use crate::tui::app_sync_modal::ListFocus;
    let show_sessions = matches!(
        modal.category,
        crate::tui::app_sync_modal::SyncCategory::Sessions
            | crate::tui::app_sync_modal::SyncCategory::Both
    );
    let show_memory = matches!(
        modal.category,
        crate::tui::app_sync_modal::SyncCategory::Memory
            | crate::tui::app_sync_modal::SyncCategory::Both
    );

    let list_count = if show_sessions && show_memory { 2 } else { 1 };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),           // Subtitle
            Constraint::Length(1),           // spacer
            Constraint::Min(3 * list_count), // Lists
            Constraint::Length(1),           // Footer
        ])
        .split(inner);

    if show_sessions {
        let area = Rect::new(
            chunks[2].x,
            chunks[2].y,
            chunks[2].width,
            chunks[2].height / list_count,
        );
        let selected_count = modal.selected_session_ids.len();
        let label = if modal.focused_list == ListFocus::Sessions {
            tr!(app, "sync-sessions-label-focused").to_string()
        } else {
            format!("  {}", tr!(app, "sync-sessions-label"))
        };
        let subtitle = if selected_count == 0 {
            tr!(
                app,
                "sync-list-none-marked",
                label = label,
                count = modal.diff.len()
            )
            .to_string()
        } else {
            tr!(
                app,
                "sync-sessions-marked",
                label = label,
                count = selected_count,
                action = action_label(app, modal.action)
            )
            .to_string()
        };
        f.render_widget(
            Paragraph::new(subtitle).style(Style::default().fg(theme.fg_dim)),
            Rect::new(chunks[0].x, chunks[0].y, chunks[0].width, chunks[0].height),
        );

        let items: Vec<ListItem> = modal
            .diff
            .iter()
            .enumerate()
            .map(|(idx, (id, tag))| {
                let is_cursor =
                    idx == modal.sessions_cursor && modal.focused_list == ListFocus::Sessions;
                let is_checked = modal.selected_session_ids.contains(id);
                let (tag_label, is_warning) = sync_diff_tag_label(app, tag);
                let tag_style = if is_cursor {
                    Style::default().fg(theme.list_selected_fg)
                } else if is_warning {
                    Style::default().fg(theme.warning)
                } else {
                    Style::default().fg(theme.success)
                };
                let checkbox = if is_checked { "[x]" } else { "[ ]" };
                let line = Line::from(vec![
                    Span::styled(
                        format!("{} ", checkbox),
                        if is_cursor {
                            Style::default().fg(theme.list_selected_fg)
                        } else {
                            Style::default().fg(theme.fg_dim)
                        },
                    ),
                    Span::styled(
                        format!("{:<40}", id),
                        if is_cursor {
                            Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(theme.fg)
                        },
                    ),
                    Span::styled(format!(" [{}]", tag_label), tag_style),
                ]);
                ListItem::new(line).style(if is_cursor {
                    Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
                } else {
                    Style::default()
                })
            })
            .collect();
        let mut state = ListState::default().with_selected(Some(modal.sessions_cursor));
        f.render_stateful_widget(List::new(items), area, &mut state);
    }

    if show_memory {
        let area_y = if show_sessions {
            chunks[2].y + chunks[2].height / list_count
        } else {
            chunks[2].y
        };
        let area = Rect::new(
            chunks[2].x,
            area_y,
            chunks[2].width,
            chunks[2].height / list_count,
        );
        let label = if modal.focused_list == ListFocus::Memory {
            tr!(app, "sync-memory-label-focused").to_string()
        } else {
            format!("  {}", tr!(app, "sync-memory-label"))
        };
        let mem_selected = modal.selected_memory_names.len();
        let subtitle = if mem_selected == 0 {
            tr!(
                app,
                "sync-list-none-marked",
                label = label,
                count = modal.memory_diff.len()
            )
            .to_string()
        } else {
            tr!(
                app,
                "sync-memory-marked",
                label = label,
                count = mem_selected
            )
            .to_string()
        };
        f.render_widget(
            Paragraph::new(subtitle).style(Style::default().fg(theme.fg_dim)),
            Rect::new(chunks[0].x, area_y - 1, chunks[0].width, 1),
        );

        let items: Vec<ListItem> = modal
            .memory_diff
            .iter()
            .enumerate()
            .map(|(idx, (name, tag))| {
                let is_cursor =
                    idx == modal.memory_cursor && modal.focused_list == ListFocus::Memory;
                let is_checked = modal.selected_memory_names.contains(name);
                let (tag_label, is_warning) = sync_diff_tag_label(app, tag);
                let tag_style = if is_cursor {
                    Style::default().fg(theme.list_selected_fg)
                } else if is_warning {
                    Style::default().fg(theme.warning)
                } else {
                    Style::default().fg(theme.success)
                };
                let checkbox = if is_checked { "[x]" } else { "[ ]" };
                let line = Line::from(vec![
                    Span::styled(
                        format!("{} ", checkbox),
                        if is_cursor {
                            Style::default().fg(theme.list_selected_fg)
                        } else {
                            Style::default().fg(theme.fg_dim)
                        },
                    ),
                    Span::styled(
                        format!("{:<40}", name),
                        if is_cursor {
                            Style::default().fg(theme.list_selected_fg).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(theme.fg)
                        },
                    ),
                    Span::styled(format!(" [{}]", tag_label), tag_style),
                ]);
                ListItem::new(line).style(if is_cursor {
                    Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
                } else {
                    Style::default()
                })
            })
            .collect();
        let mut state = ListState::default().with_selected(Some(modal.memory_cursor));
        f.render_stateful_widget(List::new(items), area, &mut state);
    }

    let focus_hint = if show_sessions && show_memory {
        format!("  {}  ", tr!(app, "sync-tab-change-list"))
    } else {
        String::new()
    };
    f.render_widget(
        Paragraph::new(tr!(app, "sync-sessions-footer", hint = focus_hint).to_string())
            .style(Style::default().fg(theme.fg_dim)),
        chunks[3],
    );
}

fn render_sync_confirm_screen(
    f: &mut Frame,
    app: &App,
    inner: Rect,
    modal: &crate::tui::app_sync_modal::SyncModal,
    theme: &Theme,
) {
    let target = if modal.target_index == usize::MAX {
        if modal.new_slug_name.trim().is_empty() {
            tr!(app, "sync-target-new-unnamed").to_string()
        } else {
            modal.new_slug_name.clone()
        }
    } else {
        modal
            .available_slugs
            .get(modal.target_index)
            .map(|f| f.slug.clone())
            .unwrap_or_else(|| "?".to_string())
    };
    let selected_count = modal.selected_session_ids.len();
    let sessions_summary = if matches!(
        modal.category,
        crate::tui::app_sync_modal::SyncCategory::Sessions
            | crate::tui::app_sync_modal::SyncCategory::Both
    ) {
        if selected_count == 0 {
            tr!(app, "sync-summary-sessions-all", count = modal.diff.len()).to_string()
        } else {
            tr!(app, "sync-summary-sessions-marked", count = selected_count).to_string()
        }
    } else {
        tr!(app, "sync-summary-sessions-none").to_string()
    };
    let mem_selected = modal.selected_memory_names.len();
    let memory_summary = if matches!(
        modal.category,
        crate::tui::app_sync_modal::SyncCategory::Memory
            | crate::tui::app_sync_modal::SyncCategory::Both
    ) {
        if mem_selected == 0 {
            tr!(
                app,
                "sync-summary-memory-all",
                count = modal.memory_diff.len()
            )
            .to_string()
        } else {
            tr!(app, "sync-summary-memory-marked", count = mem_selected).to_string()
        }
    } else {
        tr!(app, "sync-summary-memory-none").to_string()
    };

    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(
                format!("{} ", tr!(app, "sync-label-target")),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(
                target,
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled(
                format!("{} ", tr!(app, "sync-label-category")),
                Style::default().fg(theme.fg_dim),
            ),
            Span::raw(sync_category_label(app, modal.category)),
        ]),
        Line::from(vec![
            Span::styled(
                format!("{} ", tr!(app, "sync-label-action")),
                Style::default().fg(theme.fg_dim),
            ),
            Span::styled(
                action_label(app, modal.action),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(sessions_summary),
        Line::from(memory_summary),
        Line::from(""),
        Line::from(Span::styled(
            tr!(app, "sync-confirm-footer").to_string(),
            Style::default()
                .fg(theme.success)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: false }),
        inner,
    );
}

/// A pull that found conversations already here stops and asks (21.4):
/// replace them, or keep them and save the pulled ones under another name.
/// Nothing has been written while this is on screen.
fn render_sync_overwrite_screen(
    f: &mut Frame,
    app: &App,
    inner: Rect,
    modal: &crate::tui::app_sync_modal::SyncModal,
    theme: &Theme,
) {
    let (collisions, choice) = match modal.pending_pull.as_ref() {
        Some(pending) => (pending.collisions.as_slice(), pending.choice),
        None => (&[][..], 0),
    };

    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            tr!(app, "sync-overwrite-question", count = collisions.len()).to_string(),
            Style::default().fg(theme.fg_dim),
        )),
    ];
    for id in collisions.iter().take(8) {
        lines.push(Line::from(Span::styled(
            format!("   • {id}"),
            Style::default().fg(theme.fg),
        )));
    }
    if collisions.len() > 8 {
        lines.push(Line::from(Span::styled(
            format!("   … ({})", collisions.len() - 8),
            Style::default().fg(theme.fg_dim),
        )));
    }
    lines.push(Line::from(""));

    let options = [
        (0usize, tr!(app, "sync-overwrite-replace")),
        (1, tr!(app, "sync-overwrite-rename")),
        (2, tr!(app, "sync-overwrite-cancel")),
    ];
    for (index, label) in options {
        let focused = choice == index;
        let marker = if focused { " ▸ " } else { "   " };
        let mut style = Style::default().fg(if focused { theme.accent } else { theme.fg });
        if focused {
            style = style.add_modifier(Modifier::BOLD);
        }
        lines.push(Line::from(Span::styled(
            format!("{marker}{label}"),
            style,
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        tr!(app, "sync-overwrite-footer").to_string(),
        Style::default()
            .fg(theme.success)
            .add_modifier(Modifier::BOLD),
    )));

    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: false }),
        inner,
    );
}

fn render_sync_bind_memo_screen(
    f: &mut Frame,
    app: &App,
    inner: Rect,
    modal: &crate::tui::app_sync_modal::SyncModal,
    theme: &Theme,
) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                tr!(app, "sync-bindmemo-prompt").to_string(),
                Style::default().fg(theme.fg_dim),
            )),
        ]),
        chunks[0],
    );

    let mut list_lines: Vec<Line> = Vec::with_capacity(modal.memory_bind_targets.len() + 1);
    let cursor = modal.memory_bind_cursor;
    list_lines.push(Line::from(Span::styled(
        if cursor == 0 {
            tr!(app, "sync-bindmemo-none-focused").to_string()
        } else {
            tr!(app, "sync-bindmemo-none").to_string()
        },
        if cursor == 0 {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg)
        },
    )));
    for (i, target) in modal.memory_bind_targets.iter().enumerate() {
        let selected = cursor == i + 1;
        list_lines.push(Line::from(Span::styled(
            if selected {
                format!(" ▸ {target}")
            } else {
                format!("   {target}")
            },
            if selected {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg)
            },
        )));
    }

    f.render_widget(List::new(list_lines), chunks[1]);

    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            tr!(app, "sync-confirm-footer").to_string(),
            Style::default()
                .fg(theme.success)
                .add_modifier(Modifier::BOLD),
        ))),
        chunks[2],
    );
}

/// Helper function to create a centered rect using up certain percentage of the available rect `r`
pub fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
// Removed from this history: it came from another project and was rewritten later.
}

/// Trim a modal down to the height its content needs, keeping it centred.
///
/// `centered_rect` hands out a fixed share of the screen, so a list of six
/// entries and a list of eighty drew the same box and the short one left most
/// of the frame blank. `rows` is the content height; the two borders are added
/// here. Never grows past the rect it was given, and never goes under three
/// rows, which is the least that can hold a border and a line between them.
pub fn shrink_to_content(area: Rect, rows: u16) -> Rect {
    let wanted = rows.saturating_add(2).max(3);
    if wanted >= area.height {
        return area;
    }
    Rect {
        x: area.x,
        y: area.y + (area.height - wanted) / 2,
        width: area.width,
        height: wanted,
    }
}

#[cfg(test)]
mod help_tests {
    use super::*;

    #[test]
    fn a_short_list_gets_a_short_box() {
        let area = Rect::new(0, 0, 40, 30);

        let shrunk = shrink_to_content(area, 6);

        assert_eq!(shrunk.height, 8, "six rows plus two borders");
        assert_eq!(shrunk.width, area.width, "width is not ours to change");
        // Still centred: the space it gave back is split above and below.
        assert_eq!(shrunk.y, 11);
    }

    #[test]
    fn a_long_list_keeps_the_whole_box() {
        let area = Rect::new(0, 0, 40, 30);

        let shrunk = shrink_to_content(area, 200);

        assert_eq!(
            shrunk, area,
            "content taller than the screen must not grow it"
        );
    }

    #[test]
    fn an_empty_list_still_has_a_frame() {
        // A filter that matches nothing leaves zero rows; a zero-height box
        // would draw as a single line of border with no inside.
        let shrunk = shrink_to_content(Rect::new(0, 0, 40, 30), 0);

        assert_eq!(shrunk.height, 3);
    }

    #[test]
    fn help_table_is_nonempty_and_keys_are_unique() {
        let entries = help_entries();
        assert!(!entries.is_empty(), "help table must have entries");
        let mut titles: Vec<&str> = entries.iter().map(|e| e.title_key).collect();
        titles.sort_unstable();
        let before = titles.len();
        titles.dedup();
        assert_eq!(before, titles.len(), "duplicate title_key in help table");
    }

    /// Every command the menu offers must be findable in the help by its
    /// own name. The 2026-10-02 inventory found nine missing (models,
    /// usage, context, maxoutput, agents, theme, workspace, apiformat,
    /// matrix) plus the new /status: typing "/models" worked, but the help
    /// modal — the place you go when you don't know the name — was silent.
    #[test]
    fn every_menu_command_is_explained_in_the_help() {
        let lang: unic_langid::LanguageIdentifier = "es".parse().expect("es is valid");
        let titles: Vec<String> = help_entries()
            .iter()
            .map(|e| crate::tui::i18n::t_simple(&lang, e.title_key).to_string())
            .collect();
        let missing: Vec<&str> = crate::tui::utils::COMMANDS
            .iter()
            .map(|spec| spec.name)
            .filter(|name| !titles.iter().any(|t| t.contains(&format!("/{name}"))))
            .collect();
        assert!(
            missing.is_empty(),
            "these commands have no help entry, so the help cannot launch or explain them: {missing:?}"
        );
    }

    /// Titles of the help entries, resolved in one language. A person looks
    /// a key up by its title, so that is where a chord has to be named.
    fn help_titles(lang_tag: &str) -> Vec<String> {
        let lang: unic_langid::LanguageIdentifier = lang_tag.parse().expect("valid tag");
        help_entries()
            .iter()
            .map(|e| crate::tui::i18n::t_simple(&lang, e.title_key).to_string())
            .collect()
    }

    /// Every chord the run loop answers when no modal is open must be named
    /// in the help. Checked by the titles, which is where a person looks.
    /// Written against `run_loop.rs`: the 2026-11-11 audit found Ctrl+T,
    /// Alt+0..9, Ctrl+A/X/Y/W/M and the rest answered by the code and absent
    /// from the help.
    #[test]
    fn every_shortcut_the_handler_answers_is_named_in_the_help() {
        let common = [
            "Ctrl+T",
            "Ctrl+Shift+T",
            "Alt+0",
            "Alt+9",
            "Ctrl+A",
            "Ctrl+X",
            "Ctrl+Z",
            "Ctrl+Y",
            "Ctrl+Shift+Z",
            "Ctrl+W",
            "Ctrl+M",
            "Ctrl+V",
            "Ctrl+L",
            "Ctrl+K",
            "Ctrl+Shift+N",
            "Ctrl+←",
            "Ctrl+→",
            "Shift+Tab",
            "Ctrl+Tab",
            "Alt+→",
        ];
        for (lang_tag, extra) in [("es", "Ctrl+Supr"), ("en", "Ctrl+Delete")] {
            let titles = help_titles(lang_tag);
            let missing: Vec<&str> = common
                .iter()
                .copied()
                .chain(std::iter::once(extra))
                .filter(|chord| !titles.iter().any(|t| t.contains(chord)))
                .collect();
            assert!(
                missing.is_empty(),
                "{lang_tag}: these chords are handled but have no help entry: {missing:?}"
            );
        }
    }

    /// Tab and Shift+Tab do different things (focus versus walking the
    /// sub-agents full screen), so each needs its own entry.
    #[test]
    fn tab_and_shift_tab_each_have_their_own_entry() {
        for lang_tag in ["es", "en"] {
            let lang: unic_langid::LanguageIdentifier = lang_tag.parse().expect("valid tag");
            let entries = help_entries();
            let find = |title: &str| {
                entries.iter().find(|e| {
                    crate::tui::i18n::t_simple(&lang, e.title_key).to_string() == title
                })
            };
            let tab = find("Tab").unwrap_or_else(|| panic!("{lang_tag}: no entry titled Tab"));
            let shift = find("Shift+Tab")
                .unwrap_or_else(|| panic!("{lang_tag}: no entry titled Shift+Tab"));
            assert_ne!(
                crate::tui::i18n::t_simple(&lang, tab.summary_key).to_string(),
                crate::tui::i18n::t_simple(&lang, shift.summary_key).to_string(),
                "{lang_tag}: Tab and Shift+Tab must not share a summary"
            );
        }
    }

    /// Every alias in the command table (`/m`, `/lm`, `/srv`, `/language`…)
    /// must be named in the help as a token of its own. The older check
    /// only looked for the full command name, so a short alias was invisible.
    #[test]
    fn every_menu_alias_is_named_in_the_help_as_its_own_token() {
        for lang_tag in ["es", "en"] {
            let titles = help_titles(lang_tag);
            let tokens: Vec<&str> = titles
                .iter()
                .flat_map(|t| t.split(|c: char| c == ',' || c.is_whitespace()))
                .collect();
            let missing: Vec<&str> = crate::tui::utils::COMMANDS
                .iter()
                .flat_map(|spec| std::iter::once(spec.short).chain(spec.aliases.iter().copied()))
                .filter(|short| {
                    let wanted = format!("/{short}");
                    !tokens.iter().any(|t| *t == wanted)
                })
                .collect();
            assert!(
                missing.is_empty(),
                "{lang_tag}: these aliases are missing from the help titles: {missing:?}"
            );
        }
    }

    /// The paste shortcut that actually arrives on Windows is Ctrl+Alt+V, not
    /// plain Alt+V alone: the help has to name it.
    #[test]
    fn the_paste_help_names_ctrl_alt_v() {
        for lang_tag in ["es", "en"] {
            let lang: unic_langid::LanguageIdentifier = lang_tag.parse().expect("valid tag");
            let entry = help_entries()
                .into_iter()
                .find(|entry| {
                    crate::tui::i18n::t_simple(&lang, entry.title_key).to_string() == "Ctrl+V"
                })
                .unwrap_or_else(|| panic!("{lang_tag}: no Ctrl+V help entry"));
            let detail = crate::tui::i18n::t_simple(&lang, entry.detail_key).to_string();
            assert!(
                detail.contains("Ctrl+Alt+V"),
                "{lang_tag}: {detail}"
            );
        }
    }

    #[test]
    fn every_help_key_resolves_in_both_languages() {
        for lang_tag in ["es", "en"] {
            let lang: unic_langid::LanguageIdentifier = lang_tag.parse().expect("valid tag");
            for entry in help_entries() {
                for key in [entry.title_key, entry.summary_key, entry.detail_key] {
                    let msg = crate::tui::i18n::t_simple(&lang, key);
                    assert!(
                        !msg.starts_with("{missing"),
                        "{key} missing for {lang_tag}: {msg}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod swarm_spawn_approval_tests {
    use super::*;

    fn spec(objective: &str) -> SwarmSpawnMemberSpec {
        SwarmSpawnMemberSpec {
            agent_type: "execute".into(),
            objective: objective.into(),
            workspace: "/tmp/w".into(),
            description: String::new(),
        }
    }

    #[test]
    fn all_selected_by_default_and_cursor_wraps() {
        let mut m = SwarmSpawnApprovalModal::new(
            "t1".into(),
            "s1".into(),
            vec![spec("a"), spec("b"), spec("c")],
        );
        assert!(m.is_batch());
        assert_eq!(m.approved_indices(), vec![0, 1, 2]);
        m.move_cursor(-1);
        assert_eq!(m.cursor, 2, "up from the first row wraps to the last");
        m.move_cursor(1);
        assert_eq!(m.cursor, 0);
    }

    #[test]
    fn toggle_selects_the_subset() {
        let mut m = SwarmSpawnApprovalModal::new(
            "t1".into(),
            "s1".into(),
            vec![spec("a"), spec("b"), spec("c")],
        );
        m.toggle_cursor(); // deselect 0
        m.move_cursor(1);
        m.move_cursor(1);
        m.toggle_cursor(); // deselect 2
        assert_eq!(m.approved_indices(), vec![1]);
        // Toggling everything off is allowed: approve-with-empty-subset is a
        // valid answer (distinct from Esc's reject-all).
        m.move_cursor(-1);
        m.toggle_cursor();
        assert_eq!(m.approved_indices(), Vec::<usize>::new());
    }

    #[test]
    fn single_member_keeps_legacy_behaviour() {
        let mut m = SwarmSpawnApprovalModal::new("t1".into(), "s1".into(), vec![spec("a")]);
        assert!(!m.is_batch());
        // Cursor/toggle are inert: the compact view has no checkboxes and
        // Enter sends a plain payload-less approval.
        m.move_cursor(1);
        assert_eq!(m.cursor, 0);
        m.toggle_cursor();
        assert_eq!(m.approved_indices(), vec![0]);
    }
}

/// The ChatGPT link modal: a code to type, and the state of the login the
/// SERVER is running. Nothing here talks to OpenAI — see app_chatgpt_modal.rs.
pub fn render_chatgpt_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    use crate::tui::app_chatgpt_modal::ChatGptLink;

    let area = centered_rect(60, 40, f.area());
    app.modal_rendered_area = Some(area);

    let modal = match app.modal.as_ref() {
        Some(AppModal::ChatGpt(m)) => m.clone(),
        _ => return,
    };

    // Every line here is catalogue text. The whole screen used to be Spanish
    // literals, so an English session read «Vincular ChatGPT» and «Sin
    // vincular.» in the middle of its own login.
    let lang = app.lang.clone();
    let t = |key: &str| i18n::t_simple(&lang, key).to_string();

    f.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(" {} ", t("chatgpt-modal-title")))
        .border_style(Style::default().fg(theme.primary));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 2,
    });

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(
        i18n::t(
            &lang,
            "chatgpt-server-line",
            &[("url", &App::resolved_server_url())],
        )
        .to_string(),
        Style::default().fg(theme.fg_dim),
    )));
    lines.push(Line::from(""));

    match &modal.link {
        ChatGptLink::Linked => {
            lines.push(Line::from(Span::styled(
                t("chatgpt-linked-badge"),
                Style::default().fg(theme.success),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                t("chatgpt-linked-detail"),
                Style::default().fg(theme.fg_dim),
            )));
        }
        ChatGptLink::Pending {
            user_code,
            verification_uri,
        } => {
            lines.push(Line::from(
                i18n::t(
                    &lang,
                    "chatgpt-pending-go",
                    &[("uri", verification_uri)],
                )
                .to_string(),
            ));
            lines.push(Line::from(t("chatgpt-pending-code-intro")));
            lines.push(Line::from(""));
            // The one thing the user actually has to read across the room.
            lines.push(Line::from(Span::styled(
                format!("   {user_code}"),
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                t("chatgpt-pending-waiting"),
                Style::default().fg(theme.fg_dim),
            )));
            let assistance = match (modal.browser_opened, modal.code_copied) {
                (true, true) => "chatgpt-assist-both",
                (true, false) => "chatgpt-assist-browser",
                (false, true) => "chatgpt-assist-code",
                (false, false) => "chatgpt-assist-hint",
            };
            lines.push(Line::from(Span::styled(
                t(assistance),
                Style::default().fg(theme.fg_dim),
            )));
            lines.push(Line::from(Span::styled(
                t("chatgpt-pending-can-close"),
                Style::default().fg(theme.fg_dim),
            )));
        }
        ChatGptLink::NeedsPush => {
            // The official path's server case. Showing the device code here
            // would send the person to a page whose code the server cannot use.
            lines.push(Line::from(t("chatgpt-needs-push")));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("   {}", super::app_chatgpt_modal::chatgpt_push_command()),
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                t("chatgpt-needs-push-detail"),
                Style::default().fg(theme.fg_dim),
            )));
        }
        ChatGptLink::Expired => {
            lines.push(Line::from(Span::styled(
                t("chatgpt-expired"),
                Style::default().fg(theme.warning),
            )));
        }
        ChatGptLink::Error { message } => {
            lines.push(Line::from(Span::styled(
                message.clone(),
                Style::default().fg(theme.error),
            )));
        }
        ChatGptLink::None => {
            lines.push(Line::from(t("chatgpt-unlinked")));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                t("chatgpt-unlinked-detail"),
                Style::default().fg(theme.fg_dim),
            )));
        }
    }

    lines.push(Line::from(""));
    let hint_key = match modal.link {
        ChatGptLink::Linked => "chatgpt-keys-linked",
        ChatGptLink::Pending { .. } => "chatgpt-keys-pending",
        ChatGptLink::NeedsPush => "chatgpt-keys-needs-push",
        _ => "chatgpt-keys-unlinked",
    };
    lines.push(Line::from(Span::styled(
        t(hint_key),
        Style::default().fg(theme.fg_dim),
    )));

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

#[cfg(test)]
mod origin_badge_tests {
    use super::session_origin_badge;

    #[test]
    fn headless_sessions_wear_their_origin_and_tui_sessions_wear_nothing() {
        assert_eq!(session_origin_badge(Some("mcp")).as_deref(), Some("[mcp]"));
        assert_eq!(session_origin_badge(Some("cli")).as_deref(), Some("[cli]"));
        // An origin this function has never heard of wears its own name: the
        // host accepts any short one (`deck`, `fenixpad`…).
        assert_eq!(
            session_origin_badge(Some("deck")).as_deref(),
            Some("[deck]")
        );
        assert_eq!(session_origin_badge(None), None);
    }
}
