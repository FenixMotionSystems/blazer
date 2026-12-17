//! The configuration designer: the chat in the web's settings that adds one
//! provider or one generation model, as a draft the person saves.
//!
//! It is the agent designer's twin (`crate::agent::designer`) for everything
//! that made that one work: a session with a workload of its own
//! (`config_designer`), a prompt of its own in `prompts/designer/`, a closed
//! list of tools, and a draft held by the server instead of riding in the
//! prompt. What changes is the work: read a provider's documentation, call its
//! `/models` for real, and write the entry — validated with the same strict
//! readers Blazer loads `providers.json` and `generation-models.json` with —
//! and show it as a diff. There is no tool that saves: saving is the person's
//! button.
//!
//! Two rules are older than this module and matter more than the rest:
//!
//! * **The key never reaches the model.** The panel has a secret field; the
//!   key goes to the probe and to the save and nowhere else. The draft names
//!   the environment variable, never the value.
//! * **Nothing is written until the person says so.** The draft lives beside
//!   the session; the real files are only touched by `apply`, in the server.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::agent::config_draft::{self, Draft, Kind};
use crate::tools::ToolType;

/// The tools the configuration designer can call: read a page, call the
/// endpoint for real, and write the draft in three ways — a provider, a
/// generation model dictated field by field, and a fal model whose schemas
/// decide the endpoints.
///
/// Five and no more. There is no `apply_proposal` here on purpose: the design
/// says applying is a button, and a tool that saves would be an agent writing
/// the person's configuration without them.
pub const TOOLS: [ToolType; 5] = [
    ToolType::WebFetch,
    ToolType::ProbeProvider,
    ToolType::ProposeProvider,
    ToolType::ProposeGenerationModel,
    ToolType::ImportFalModel,
];

/// The designer's own prompt, without the draft (it is a file, DA2's lesson).
pub const PROMPT: &str = include_str!("../../../../prompts/designer/config-designer.md");

/// What the configuration designer's turn carries as host capabilities.
///
/// `runtime.workload` is `config_designer` and not `chat` for the same reason
/// the agent designer's is `designer`: the web chat's allowlist would hide half
/// of these tools, and the generic hint would read the session as a local agent
/// with a workspace it does not have.
pub fn manifest() -> Value {
    serde_json::json!({
        "schema": "blazer.host_capabilities/v1",
        "runtime": {
            "surface": "web",
            "workload": "config_designer",
        },
        "tools": {
            "available": TOOLS
                .iter()
                .map(|tool| {
                    serde_json::json!({
                        "id": tool.name(),
                        "summary": tool.prompt_description(),
                    })
                })
                .collect::<Vec<_>>(),
        },
    })
}

/// The system prompt the turn sends: its own file, and nothing that changes
/// while the conversation goes on. The draft is read with the tools, so this
/// string is the same on the first turn and on the twentieth (the cache cost
/// DA2 paid for once already).
pub fn system_prompt() -> String {
    PROMPT.trim_end().to_string()
}

/// What a save wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub kind: Kind,
    /// The provider id or the family id.
    pub target: String,
    /// The file it went into, for the person to read.
    pub file: String,
}

/// What the probe saw. `answered` is the sign of life the designer needs: a
/// `/models` that lists models but a chat call that 404s is not a provider
/// Blazer can use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProbeReport {
    pub base_url: String,
    pub format: String,
    /// Whether any call got an HTTP answer at all (a connection refused is not
    /// an answer).
    pub answered: bool,
    pub models: Vec<String>,
    /// `None` when `/models` itself did not answer.
    pub models_status: Option<u16>,
    pub chat_model: Option<String>,
    pub chat_status: Option<u16>,
    /// The first words of what the model answered, trimmed hard: enough to prove
    /// it speaks, not enough to spend the turn's context on.
    pub chat_excerpt: Option<String>,
    /// Whether a key was sent. Never the key.
    pub key_sent: bool,
    /// The first failure, in words the designer can act on.
    pub error: Option<String>,
}

impl ProbeReport {
    /// The report as the designer reads it.
    pub fn as_tool_text(&self) -> String {
        let mut text = String::new();
        if !self.answered {
            text.push_str(&format!(
                "{} did not answer at all ({}). Check the address and the port; a server on this \
                 machine starts with http://localhost:<port>/v1.",
                self.base_url,
                self.error.as_deref().unwrap_or("no answer")
            ));
            return text;
        }
        text.push_str(&format!("{} answered, as {}.", self.base_url, self.format));
        match self.models_status {
            Some(status) if status < 400 => {
                if self.models.is_empty() {
                    text.push_str(
                        "\n/models answered with no models: the server is up but this account or \
                         this endpoint lists none. Ask the person which model to use.",
                    );
                } else {
                    text.push_str(&format!(
                        "\n/models lists {} model(s): {}",
                        self.models.len(),
                        self.models.join(", ")
                    ));
                }
            }
            Some(status) => text.push_str(&format!(
                "\n/models answered HTTP {status}{}",
                self.error
                    .as_deref()
                    .map(|error| format!(" ({error})"))
                    .unwrap_or_default()
            )),
            None => text.push_str("\n/models never answered."),
        }
        match (self.chat_status, self.chat_model.as_deref()) {
            (Some(status), Some(model)) if status < 400 => {
                text.push_str(&format!("\nA minimal chat call with «{model}» answered"));
                if let Some(excerpt) = self.chat_excerpt.as_deref() {
                    text.push_str(&format!(": «{excerpt}»"));
                }
                text.push('.');
            }
            (Some(status), Some(model)) => text.push_str(&format!(
                "\nA minimal chat call with «{model}» answered HTTP {status}{}",
                self.error
                    .as_deref()
                    .map(|error| format!(" ({error})"))
                    .unwrap_or_default()
            )),
            (None, Some(model)) => text.push_str(&format!(
                "\nA minimal chat call with «{model}» never answered: the endpoint is up and the \
                 model did not speak."
            )),
            _ => {
                text.push_str(
                    "\nNo model was tried: /models listed none and no model was named. Ask which \
                     one to call.",
                );
            }
        }
        if self.key_sent {
            text.push_str(
                "\nA key from the panel's secret field was used. Never ask for it in the chat.",
            );
        } else {
            text.push_str(
                "\nNo key was sent: fine for a local server. If this provider needs one, say which \
                 variable holds it and that the key goes in the panel's field, not in the chat.",
            );
        }
        text
    }
}

/// Where the designer works: the two files a draft can change, the folder the
/// session's draft lives in, and the secret the person typed in the panel.
///
/// The key is a `Mutex` because the panel writes it while a turn may be
/// running: the route and the turn are two tasks of one process.
pub struct Desk {
    sessions_dir: PathBuf,
    session_id: String,
    providers_path: PathBuf,
    generation_path: PathBuf,
    fal_base: String,
    key: std::sync::Mutex<Option<String>>,
}

impl Desk {
    pub fn new(
        sessions_dir: impl Into<PathBuf>,
        session_id: impl Into<String>,
        providers_path: impl Into<PathBuf>,
        generation_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            sessions_dir: sessions_dir.into(),
            session_id: session_id.into(),
            providers_path: providers_path.into(),
            generation_path: generation_path.into(),
            fal_base: blazer_common::generation::import::openapi_base(),
            key: std::sync::Mutex::new(None),
        }
    }

    /// Where fal publishes its schemas. Tests point it at a server of their own;
    /// a real server keeps fal.
    pub fn with_fal_base(mut self, base: impl Into<String>) -> Self {
        self.fal_base = base.into();
        self
    }

    /// The key the person typed in the panel's secret field, if any.
    pub fn with_key(self, key: Option<String>) -> Self {
        *self.key.lock().unwrap_or_else(|e| e.into_inner()) = key;
        self
    }

    /// Where the real `providers.json` is: the save writes there, and a dry run
    /// copies it.
    pub fn providers_path(&self) -> &Path {
        &self.providers_path
    }

    /// Where the real `generation-models.json` is.
    pub fn generation_path(&self) -> &Path {
        &self.generation_path
    }

    pub fn key(&self) -> Option<String> {
        self.key
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .map(|key| key.trim().to_string())
            .filter(|key| !key.is_empty())
    }

    pub fn current(&self) -> Draft {
        config_draft::load(&self.sessions_dir, &self.session_id)
    }

    fn persist(&self, draft: &Draft) -> Option<String> {
        config_draft::save(&self.sessions_dir, &self.session_id, draft)
            .err()
            .map(|error| format!("the draft could not be saved: {error}"))
    }

    /// Store a new draft and answer the model with what it now holds. The
    /// panel reads the same draft through its own route.
    fn settle(&self, mut draft: Draft, extra_problems: Vec<String>) -> String {
        draft.problems.extend(extra_problems);
        let stored = self.persist(&draft);
        let mut answer = self.proposal_answer(&draft);
        if let Some(error) = stored {
            answer.push_str(&format!("\n{error}"));
        }
        answer
    }

    /// The model's view of one proposal: what the file would say, what moved,
    /// and whether it would load.
    fn proposal_answer(&self, draft: &Draft) -> String {
        if draft.entry.is_none() {
            let mut text = String::from(
                "No draft was written: the call could not be read as an entry, so it does NOT \
                 validate and cannot be saved:\n",
            );
            for problem in &draft.problems {
                text.push_str("- ");
                text.push_str(problem);
                text.push('\n');
            }
            text.push_str("Fix it and propose the entry again.");
            return text;
        }
        let mut text = match draft.kind {
            Some(kind) => format!("Draft for {}.\n", kind.file_name()),
            None => "Draft.\n".to_string(),
        };
        if let Some(target) = draft.target.as_deref() {
            text.push_str(&format!("Entry: `{target}`.\n"));
        }
        let before = draft
            .target
            .as_deref()
            .and_then(|target| self.stored_entry(draft.kind, target));
        text.push_str(&config_draft::diff_text(
            before.as_ref(),
            draft.entry.as_ref().expect("checked above"),
        ));
        if draft.problems.is_empty() {
            text.push_str(
                "\nThe strict reader Blazer loads that file with accepts this entry, so it would \
                 work. Nothing is saved yet: the person presses «Guardar» and sees the same diff.",
            );
        } else {
            text.push_str("\nIt does NOT validate, so it cannot be saved:\n");
            for problem in &draft.problems {
                text.push_str("- ");
                text.push_str(problem);
                text.push('\n');
            }
            text.push_str("Fix it and propose the entry again.");
        }
        text
    }

    /// The draft's fields on top of what the file has for that entry.
    ///
    /// `upsert_at` replaces the whole entry, so a draft built from scratch would
    /// silently drop everything the designer does not know about — the per-model
    /// context sizes, the names, the effort ladders the panel writes. Merging
    /// first means a proposal only touches what it names, which is also what
    /// makes the diff readable.
    fn merged_with_stored(&self, kind: Kind, target: &str, entry: Value) -> Value {
        let Some(stored) = self.stored_entry(Some(kind), target) else {
            return entry;
        };
        let (Some(mut merged), Some(fields)) = (stored.as_object().cloned(), entry.as_object()) else {
            return entry;
        };
        for (field, value) in fields {
            merged.insert(field.clone(), value.clone());
        }
        Value::Object(merged)
    }

    /// The entry the file has right now for `target`, as JSON. `None` when it
    /// is not there (a new entry) or the file cannot be read.
    ///
    /// Public because the panel's diff needs the left column: the server sends
    /// it beside the draft, and the browser paints both sides.
    pub fn stored_entry(&self, kind: Option<Kind>, target: &str) -> Option<Value> {
        match kind {
            Some(Kind::Provider) => {
                let store =
                    blazer_common::providers_store::load_strict_at(&self.providers_path).ok()?;
                let entry = store
                    .providers
                    .into_iter()
                    .find(|entry| entry.id.eq_ignore_ascii_case(target))?;
                serde_json::to_value(entry).ok()
            }
            Some(Kind::GenerationModel) => {
                let catalog =
                    blazer_common::generation::GenerationCatalog::load_from(&self.generation_path);
                let family = catalog
                    .families
                    .iter()
                    .find(|family| family.id.eq_ignore_ascii_case(target))?;
                serde_json::to_value(family).ok()
            }
            None => None,
        }
    }

    /// `probe_provider`: ask the endpoint what it serves and whether it speaks.
    pub async fn probe_provider_answer(&self, args: &Value) -> String {
        let base_url = args
            .get("base_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .unwrap_or_default()
            .to_string();
        if base_url.is_empty() {
            return "probe_provider needs `base_url` (for example http://localhost:1234/v1)."
                .to_string();
        }
        let format = match wire_format(args.get("format").and_then(Value::as_str)) {
            Ok(format) => format,
            Err(problem) => return problem,
        };
        let model = args
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string);
        let report = probe(&base_url, &format, self.key().as_deref(), model.as_deref()).await;
        report.as_tool_text()
    }

    /// `propose_provider`: build the entry, dry-run it through the real loader
    /// against a copy of the real file, and store it as the draft.
    pub fn propose_provider_answer(&self, args: &Value) -> String {
        let mut problems = Vec::new();
        if let Some(problem) = key_in_the_chat(args) {
            problems.push(problem);
        }
        let (target, entry) = match provider_entry(args) {
            Ok(pair) => pair,
            Err(found) => {
                let draft = Draft {
                    kind: Some(Kind::Provider),
                    entry: None,
                    problems: found,
                    target: None,
                    fal_import: false,
                };
                return self.settle(draft, problems);
            }
        };
        // What the draft writes is the entry the file has with these fields on
        // top: a proposal never drops the per-model metadata the person set in
        // the panel, and the diff only shows what really moves.
        let entry = self.merged_with_stored(Kind::Provider, &target, entry);
        problems.extend(self.validate_provider(&entry));
        let draft = Draft {
            kind: Some(Kind::Provider),
            entry: Some(entry),
            problems,
            target: Some(target),
            fal_import: false,
        };
        self.settle(draft, Vec::new())
    }

    /// `propose_generation_model`: the family written by hand, or read from fal
    /// when the call names a fal model instead of its endpoints.
    pub async fn propose_generation_model_answer(&self, args: &Value) -> String {
        let mut problems = Vec::new();
        if let Some(problem) = key_in_the_chat(args) {
            problems.push(problem);
        }
        let fal_model = args
            .get("fal_model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if let Some(fal_model) = fal_model {
            let model_id = fal_model.to_string();
            return self.import_fal_model_answer_with(&model_id, problems).await;
        }
        let family = match generation_family(args) {
            Ok(family) => family,
            Err(found) => {
                let draft = Draft {
                    kind: Some(Kind::GenerationModel),
                    entry: None,
                    problems: found,
                    target: None,
                    fal_import: false,
                };
                return self.settle(draft, problems);
            }
        };
        let value = match serde_json::to_value(&family) {
            Ok(value) => value,
            Err(error) => {
                return self.settle(
                    Draft {
                        kind: Some(Kind::GenerationModel),
                        entry: None,
                        problems: vec![format!("the family could not be read back: {error}")],
                        target: None,
                        fal_import: false,
                    },
                    problems,
                )
            }
        };
        let value = self.merged_with_stored(Kind::GenerationModel, &family.id, value);
        problems.extend(self.validate_family(&family));
        let draft = Draft {
            kind: Some(Kind::GenerationModel),
            entry: Some(value),
            problems,
            target: Some(family.id.clone()),
            fal_import: false,
        };
        self.settle(draft, Vec::new())
    }

    /// `import_fal_model`: read fal's schemas for `model_id` — without writing
    /// anything anywhere — and store the family they describe as the draft.
    pub async fn import_fal_model_answer(&self, args: &Value) -> String {
        let mut problems = Vec::new();
        if let Some(problem) = key_in_the_chat(args) {
            problems.push(problem);
        }
        let model_id = args
            .get("model_id")
            .or_else(|| args.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or_default()
            .to_string();
        if model_id.is_empty() {
            return "import_fal_model needs `model_id`, the id fal uses (for example \
                    fal-ai/mai-image-2.7)."
                .to_string();
        }
        self.import_fal_model_answer_with(&model_id, problems).await
    }

    async fn import_fal_model_answer_with(
        &self,
        model_id: &str,
        mut problems: Vec<String>,
    ) -> String {
        match blazer_common::generation::import::describe_fal_model_at(
            &self.fal_base,
            &self.generation_path,
            model_id,
        )
        .await
        {
            Ok(described) => {
                let family = described.family;
                let value = match serde_json::to_value(&family) {
                    Ok(value) => value,
                    Err(error) => {
                        return self.settle(
                            Draft {
                                kind: Some(Kind::GenerationModel),
                                entry: None,
                                problems: vec![format!("fal's family could not be read: {error}")],
                                target: None,
                                fal_import: true,
                            },
                            problems,
                        )
                    }
                };
                problems.extend(self.validate_family(&family));
                let draft = Draft {
                    kind: Some(Kind::GenerationModel),
                    entry: Some(value),
                    problems,
                    target: Some(family.id.clone()),
                    fal_import: true,
                };
                self.settle(draft, Vec::new())
            }
            Err(error) => {
                // The designer's problems are read by the model, so they are
                // said in English (lote 219).
                problems.push(error.text("en"));
                self.settle(
                    Draft {
                        kind: Some(Kind::GenerationModel),
                        entry: None,
                        problems,
                        target: None,
                        fal_import: true,
                    },
                    Vec::new(),
                )
            }
        }
    }

    /// Write the stored draft where it belongs — and only if it still passes
    /// the same check the proposal passed.
    ///
    /// The person's «Guardar» is the only caller. Validating again here is not
    /// belt and braces: the file may have changed since the proposal (a second
    /// tab, a hand edit), and a draft that would no longer load must never be
    /// written. `Err` carries the problems in the words the model already knows.
    pub async fn apply(&self) -> Result<Applied, Vec<String>> {
        let draft = self.current();
        if draft.entry.is_none() || draft.kind.is_none() {
            return Err(vec![
                "there is no draft to save: ask the designer to propose the entry first"
                    .to_string(),
            ]);
        }
        let target = draft
            .target
            .clone()
            .unwrap_or_else(|| "the entry".to_string());
        match draft.kind.expect("checked above") {
            Kind::Provider => {
                let entry = draft.entry.clone().expect("checked above");
                let parsed: blazer_common::llm::DirectProviderCatalogEntry =
                    serde_json::from_value(entry.clone())
                        .map_err(|error| vec![format!("the entry does not read back: {error}")])?;
                let problems = self.validate_provider(&entry);
                if !problems.is_empty() {
                    return Err(problems);
                }
                if let Some(parent) = self.providers_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        vec![format!("{}: {error}", self.providers_path.display())]
                    })?;
                }
                blazer_common::providers_store::upsert_at(&self.providers_path, parsed)
                    .map_err(|error| vec![format!("writing providers.json: {error}")])?;
                Ok(Applied {
                    kind: Kind::Provider,
                    target,
                    file: self.providers_path.display().to_string(),
                })
            }
            Kind::GenerationModel => {
                let entry = draft.entry.clone().expect("checked above");
                let family: blazer_common::generation::ModelFamily =
                    serde_json::from_value(entry).map_err(|error| {
                        vec![format!("the family does not read back: {error}")]
                    })?;
                let problems = self.validate_family(&family);
                if !problems.is_empty() {
                    return Err(problems);
                }
                if draft.fal_import {
                    // The importer, as it is: it reads fal's schemas again and
                    // leaves them beside the JSON, which is what makes the new
                    // model offer its qualities and resolutions.
                    blazer_common::generation::import::add_fal_model_at(
                        &self.fal_base,
                        &self.generation_path,
                        &family.id,
                    )
                    .await
                    .map_err(|error| vec![error.text("en")])?;
                } else {
                    blazer_common::generation::import::save_family(
                        &self.generation_path,
                        &family,
                    )
                    .map_err(|error| vec![error])?;
                }
                Ok(Applied {
                    kind: Kind::GenerationModel,
                    target,
                    file: self.generation_path.display().to_string(),
                })
            }
        }
    }

    /// Dry-run a provider entry through the writers and readers Blazer really
    /// uses: a copy of the file, `upsert_at` on the copy, `load_strict_at` on
    /// the result. Nothing the person has is touched.
    fn validate_provider(&self, entry: &Value) -> Vec<String> {
        let parsed: blazer_common::llm::DirectProviderCatalogEntry =
            match serde_json::from_value(entry.clone()) {
                Ok(parsed) => parsed,
                Err(error) => return vec![format!("the entry does not read back: {error}")],
            };
        let copy = match self.copy_of(&self.providers_path, "providers.json") {
            Ok(copy) => copy,
            Err(error) => return vec![error],
        };
        if let Err(error) = blazer_common::providers_store::upsert_at(&copy, parsed.clone()) {
            return vec![format!("writing that entry would fail: {error}")];
        }
        match blazer_common::providers_store::load_strict_at(&copy) {
            Ok(store) => {
                let found = store
                    .providers
                    .iter()
                    .find(|stored| stored.id.eq_ignore_ascii_case(&parsed.id));
                match found {
                    Some(stored) if stored.base_url.trim().is_empty() => vec![
                        "`base_url` is empty: Blazer could not call this provider.".to_string(),
                    ],
                    Some(_) => Vec::new(),
                    None => vec![format!(
                        "the entry for «{}» did not survive the round trip",
                        parsed.id
                    )],
                }
            }
            Err(error) => vec![format!("the strict reader refuses the result: {error}")],
        }
    }

    /// The same dry run for a generation family: the importer's own writer on a
    /// copy, then the catalog the generation tools read.
    fn validate_family(&self, family: &blazer_common::generation::ModelFamily) -> Vec<String> {
        if let Some(problem) = family.problem() {
            return vec![format!("the model cannot be described: {problem}")];
        }
        let copy = match self.copy_of(&self.generation_path, "generation-models.json") {
            Ok(copy) => copy,
            Err(error) => return vec![error],
        };
        if let Err(error) = blazer_common::generation::import::save_family(&copy, family) {
            return vec![format!("saving that family would fail: {error}")];
        }
        let catalog = blazer_common::generation::GenerationCatalog::load_from(&copy);
        if let Some(warning) = catalog
            .warnings
            .iter()
            .find(|warning| warning.contains(&family.id))
        {
            return vec![format!("the catalogue refuses it: {warning}")];
        }
        // The family's own kind says which one its id must come back as: a
        // name can mean an image model and a video model at once («muse»).
        if catalog.find_for(&family.id, family.kind).is_none() {
            return vec![format!(
                "«{}» did not survive the round trip through the catalogue",
                family.id
            )];
        }
        Vec::new()
    }

    /// A copy of a real configuration file inside the session's own folder, for
    /// a dry run. A file that is not there yet is an empty, well-formed one —
    /// which is what the first write sees.
    fn copy_of(&self, source: &Path, name: &str) -> Result<PathBuf, String> {
        let dir = crate::session_state_dir(&self.sessions_dir, &self.session_id).join("dry-run");
        std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let destination = dir.join(name);
        match std::fs::read_to_string(source) {
            Ok(text) => {
                std::fs::write(&destination, text)
                    .map_err(|error| format!("{}: {error}", destination.display()))?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let empty = if name == "providers.json" {
                    serde_json::json!({ "providers": [] })
                } else {
                    serde_json::json!({ "families": [] })
                };
                std::fs::write(&destination, empty.to_string())
                    .map_err(|error| format!("{}: {error}", destination.display()))?;
            }
            Err(error) => return Err(format!("{}: {error}", source.display())),
        }
        Ok(destination)
    }
}

/// The format as the tool takes it, and as `providers.json` spells it. Two
/// vocabularies on purpose: the model says `openai`, the file says
/// `openai_compat`, and this is the one place that translates.
fn wire_format(format: Option<&str>) -> Result<String, String> {
    let format = format
        .map(str::trim)
        .filter(|format| !format.is_empty())
        .unwrap_or("openai")
        .to_ascii_lowercase();
    match format.as_str() {
        "openai" | "openai_compat" | "compatible" => Ok("openai".to_string()),
        "anthropic" | "anthropic_compat" | "claude" => Ok("anthropic".to_string()),
        other => Err(format!(
            "`format` is «{other}», which is not one of openai or anthropic. Blazer sends OpenAI's \
             shape to almost every provider (LM Studio, llama.cpp, Ollama, Mistral, Groq, DeepSeek) \
             and Anthropic's to Anthropic and the servers that copy it."
        )),
    }
}

/// The `provider` value `providers.json` stores for a format.
fn stored_format(format: &str) -> &'static str {
    match format {
        "anthropic" => "anthropic_compat",
        _ => "openai_compat",
    }
}

fn text_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::String(text)) => text
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// A key in a tool call is refused, not dropped: the model has to hear that the
/// value belongs in the panel's secret field, or it will try again with another
/// spelling of the same key.
fn key_in_the_chat(args: &Value) -> Option<String> {
    const KEY_NAMES: [&str; 6] = ["api_key", "apikey", "key", "token", "secret", "password"];
    let object = args.as_object()?;
    for (name, value) in object {
        if !KEY_NAMES.contains(&name.to_ascii_lowercase().as_str()) {
            continue;
        }
        let carries_something = match value {
            Value::String(text) => !text.trim().is_empty(),
            Value::Null => false,
            _ => true,
        };
        if carries_something {
            return Some(format!(
                "`{name}` was not used: the key never travels through the chat or through you. The \
                 person types it in the panel's secret field, and the probe and the save read it \
                 from there. Keep `api_key_env` as the name of the variable and tell them where \
                 the key goes; if it is missing, say only that."
            ));
        }
    }
    None
}

/// The provider entry a `propose_provider` call describes, in the exact shape
/// `providers.json` stores: the same field names `upsert_at` deserializes.
pub fn provider_entry(args: &Value) -> Result<(String, Value), Vec<String>> {
    let mut problems = Vec::new();
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| id.to_ascii_lowercase())
        .unwrap_or_default();
    if id.is_empty() {
        problems.push(
            "`id` is required: lowercase, no spaces, the way the person would say it (`mistral`, \
             `lmstudio-casa`)."
                .to_string(),
        );
    } else if id.chars().any(char::is_whitespace) {
        problems.push(format!(
            "`id` is «{id}»: an id cannot carry spaces, because it is the name the file and the \
             routes use."
        ));
    }

    let base_url = args
        .get("base_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_string();
    if base_url.is_empty() {
        problems.push(
            "`base_url` is required: the root Blazer appends `/models` and `/chat/completions` to."
                .to_string(),
        );
    } else if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
        problems.push(format!(
            "`base_url` is «{base_url}», which is not an address: it has to start with http:// or \
             https://. A server on this machine looks like http://localhost:1234/v1."
        ));
    } else if base_url.ends_with("/chat/completions") || base_url.ends_with("/messages") {
        problems.push(format!(
            "`base_url` is «{base_url}», which already names the endpoint: Blazer appends that \
             part itself. Leave the root, ending in `/v1` when the provider uses one."
        ));
    }

    let format = match wire_format(args.get("format").and_then(Value::as_str)) {
        Ok(format) => format,
        Err(problem) => {
            problems.push(problem);
            "openai".to_string()
        }
    };

    let mut models = text_list(args.get("models"));
    let default_model = args
        .get("default_model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string);
    if let Some(model) = default_model.as_deref() {
        if !models.iter().any(|name| name == model) {
            models.push(model.to_string());
        }
    }

    let api_key_env = args
        .get("api_key_env")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    if let Some(name) = api_key_env.as_deref() {
        // A variable name is not a key: `sk-…` in this field is the model
        // putting the value where the name goes.
        if name.contains(' ')
            || name.len() < 3
            || name.chars().filter(|c| c.is_ascii_uppercase()).count() == 0
            || name.to_ascii_lowercase().starts_with("sk-")
        {
            problems.push(format!(
                "`api_key_env` is «{name}», which is not a variable name. It is the NAME of the \
                 environment variable (`MISTRAL_API_KEY`), never the key itself."
            ));
        }
    }

    let source = match args
        .get("source")
        .and_then(Value::as_str)
        .map(|source| source.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("cloud") => "cloud",
        Some("lan") => "lan",
        Some("local") => "local",
        Some(other) => {
            problems.push(format!(
                "`source` is «{other}»: it is `cloud`, `local` or `lan`. A local server labelled \
                 `cloud` gets the cloud timeouts and fails on the first slow answer."
            ));
            guessed_source(&base_url)
        }
        None => guessed_source(&base_url),
    };

    if !problems.is_empty() {
        return Err(problems);
    }

    // `providers.json` is camelCase (`baseUrl`, `apiKeyEnv`): the entry is built
    // with the names the file has, so the diff the person reads matches it.
    let mut entry = serde_json::Map::new();
    entry.insert("id".into(), Value::String(id.clone()));
    if let Some(label) = args
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|label| !label.is_empty())
    {
        entry.insert("label".into(), Value::String(label.to_string()));
    }
    entry.insert("baseUrl".into(), Value::String(base_url));
    entry.insert(
        "provider".into(),
        Value::String(stored_format(&format).to_string()),
    );
    entry.insert("source".into(), Value::String(source.to_string()));
    if !models.is_empty() {
        entry.insert(
            "models".into(),
            Value::Array(models.into_iter().map(Value::String).collect()),
        );
    }
    if let Some(model) = default_model {
        entry.insert("defaultModel".into(), Value::String(model));
    }
    if let Some(name) = api_key_env {
        entry.insert("apiKeyEnv".into(), Value::String(name));
    }
    if let Some(size) = args.get("context_size").and_then(Value::as_u64) {
        entry.insert("contextSize".into(), Value::from(size));
    }
    Ok((id, Value::Object(entry)))
}

/// `cloud` for a public host, `local` for this machine, `lan` for the network:
/// the label decides the timeouts, so a guess that is not made is a provider
/// that times out on its first slow answer.
fn guessed_source(base_url: &str) -> &'static str {
    let host = base_url
        .split("://")
        .nth(1)
        .unwrap_or(base_url)
        .split('/')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let private = host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || host.ends_with(".local")
        || host.starts_with("192.168.")
        || host.starts_with("10.")
        || (host.starts_with("172.")
            && host
                .split('.')
                .nth(1)
                .and_then(|octet| octet.parse::<u8>().ok())
                .map(|octet| (16..=31).contains(&octet))
                .unwrap_or(false));
    if host == "localhost" || host == "127.0.0.1" || host == "::1" {
        "local"
    } else if private {
        "lan"
    } else {
        "cloud"
    }
}

/// The family a `propose_generation_model` call describes. Serde does the shape
/// check — the same struct `generation-models.json` is read into — and
/// `problem()` the rest.
pub fn generation_family(
    args: &Value,
) -> Result<blazer_common::generation::ModelFamily, Vec<String>> {
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or_default();
    if id.is_empty() {
        return generation_family_problems(&[
            "`id` is required: the family's short name (`mai-image`), or the fal id it describes.",
        ]);
    }
    let mut family = serde_json::Map::new();
    family.insert("id".into(), Value::String(id.to_string()));
    family.insert(
        "display_name".into(),
        Value::String(
            args.get("display_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(id)
                .to_string(),
        ),
    );
    family.insert(
        "provider".into(),
        Value::String(
            args.get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|provider| !provider.is_empty())
                .unwrap_or("fal")
                .to_string(),
        ),
    );
    let kind = args
        .get("kind")
        .and_then(Value::as_str)
        .map(|kind| kind.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "image".to_string());
    if !matches!(kind.as_str(), "image" | "video") {
        return generation_family_problems(&[&format!(
            "`kind` is «{kind}»: it is `image` or `video`, and it decides which generation tools \
             can use this model."
        )]);
    }
    family.insert("kind".into(), Value::String(kind));
    match args.get("endpoints") {
        Some(Value::Object(endpoints)) if !endpoints.is_empty() => {
            family.insert("endpoints".into(), Value::Object(endpoints.clone()));
        }
        _ => {
            return generation_family_problems(&[
                "`endpoints` is required: one fal endpoint per operation, like \
                 {\"create_image\": \"fal-ai/mai-image-2.7\"}. If the model is on fal, \
                 `import_fal_model` reads them for you.",
            ])
        }
    }
    for optional in ["aliases", "price", "price_by_quality"] {
        if let Some(value) = args.get(optional).filter(|value| !value.is_null()) {
            family.insert(optional.into(), value.clone());
        }
    }
    match serde_json::from_value::<blazer_common::generation::ModelFamily>(Value::Object(family)) {
        Ok(family) => {
            if let Some(problem) = family.problem() {
                return generation_family_problems(&[&format!(
                    "the model cannot be described: {problem}"
                )]);
            }
            Ok(family)
        }
        Err(error) => generation_family_problems(&[&format!("the family does not read back: {error}")]),
    }
}

fn generation_family_problems(
    problems: &[&str],
) -> Result<blazer_common::generation::ModelFamily, Vec<String>> {
    Err(problems.iter().map(|problem| problem.to_string()).collect())
}

/// The probe itself: `/models` and one tiny chat call, against a server that
/// may need a key, no key (LM Studio, llama.cpp, Ollama in its OpenAI mode), or
/// answer nothing at all.
pub async fn probe(
    base_url: &str,
    format: &str,
    key: Option<&str>,
    model: Option<&str>,
) -> ProbeReport {
    let base = base_url.trim().trim_end_matches('/').to_string();
    let mut report = ProbeReport {
        base_url: base.clone(),
        format: format.to_string(),
        key_sent: key.is_some(),
        ..Default::default()
    };
    let client = match reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(6))
        .timeout(std::time::Duration::from_secs(25))
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            report.error = Some(error.to_string());
            return report;
        }
    };

    let request = client.get(models_url(&base));
    let request = with_auth(request, format, key);

    match request.send().await {
        Ok(response) => {
            report.answered = true;
            report.models_status = Some(response.status().as_u16());
            let status = response.status();
            match response.text().await {
                Ok(body) => {
                    if status.is_success() {
                        report.models = parse_models(&body);
                    } else {
                        report.error = Some(excerpt(&body));
                    }
                }
                Err(error) => report.error = Some(error.to_string()),
            }
        }
        Err(error) => {
            report.error = Some(if error.is_connect() {
                format!("could not connect: {error}")
            } else {
                error.to_string()
            });
        }
    }

    let chosen = model
        .map(str::to_string)
        .or_else(|| report.models.first().cloned());
    let Some(chosen) = chosen else {
        return report;
    };
    report.chat_model = Some(chosen.clone());

    let (url, body) = match format {
        "anthropic" => (
            format!("{}/messages", api_base(&base)),
            serde_json::json!({
                "model": chosen,
                "max_tokens": 16,
                "messages": [{ "role": "user", "content": "ping" }],
            }),
        ),
        _ => (
            format!("{}/chat/completions", api_base(&base)),
            serde_json::json!({
                "model": chosen,
                "max_tokens": 16,
                "stream": false,
                "messages": [{ "role": "user", "content": "ping" }],
            }),
        ),
    };
    let post = with_auth(client.post(&url).json(&body), format, key);
    match post.send().await {
        Ok(response) => {
            report.answered = true;
            report.chat_status = Some(response.status().as_u16());
            let status = response.status();
            match response.text().await {
                Ok(body) => {
                    if status.is_success() {
                        report.chat_excerpt = answer_of(&body, format);
                    } else {
                        report.error = Some(excerpt(&body));
                    }
                }
                Err(error) => report.error = Some(error.to_string()),
            }
        }
        Err(error) => report.error = Some(error.to_string()),
    }
    report
}

/// The key, on the header each format expects: `Authorization: Bearer` for
/// everything OpenAI-compatible, `x-api-key` (and the bearer, for the servers
/// that copy Anthropic's shape while expecting the other) for Anthropic. No key
/// means no header at all — a local server must not be sent an empty bearer.
fn with_auth(
    request: reqwest::RequestBuilder,
    format: &str,
    key: Option<&str>,
) -> reqwest::RequestBuilder {
    match (format, key) {
        ("anthropic", Some(key)) => request
            .header("x-api-key", key)
            .bearer_auth(key)
            .header("anthropic-version", "2023-06-01"),
        ("anthropic", None) => request.header("anthropic-version", "2023-06-01"),
        (_, Some(key)) => request.bearer_auth(key),
        (_, None) => request,
    }
}

/// Where a format lists its models. A base that already ends in `/v1` is a
/// version, not a root: appending another one produced `/v1/v1/models`.
fn models_url(base: &str) -> String {
    if base.ends_with("/v1") {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    }
}

/// The root an endpoint path hangs from: a base that already carries its
/// version (`…/v1`) is used as it is, and one that does not gets `/v1`, which is
/// where every OpenAI- and Anthropic-shaped server puts its routes.
fn api_base(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/v1") {
        base.to_string()
    } else {
        format!("{base}/v1")
    }
}

/// The ids a `/models` answer lists, in the three shapes providers send: OpenAI's
/// `data[].id`, Ollama's `models[].name`, and a bare list of names.
pub fn parse_models(body: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
    else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    for item in items {
        let name = item.as_str().map(str::to_string).or_else(|| {
            ["id", "name", "model"]
                .iter()
                .find_map(|field| item.get(*field).and_then(Value::as_str))
                .map(str::to_string)
        });
        if let Some(name) = name.map(|name| name.trim().to_string()) {
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The words a chat answer carries, cut to something the model can read without
/// spending the turn on it.
fn answer_of(body: &str, format: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let text = if format == "anthropic" {
        value
            .get("content")
            .and_then(Value::as_array)
            .and_then(|blocks| {
                blocks
                    .iter()
                    .find_map(|block| block.get("text").and_then(Value::as_str))
            })
            .map(str::to_string)
    } else {
        value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    text.map(|text| excerpt(&text))
}

fn excerpt(text: &str) -> String {
    let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = cleaned.chars().take(120).collect();
    if cleaned.chars().count() > 120 {
        format!("{cut}…")
    } else {
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "blazer-config-designer-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn desk_for(dir: &Path) -> Desk {
        Desk::new(
            dir,
            "config-1",
            dir.join("providers.json"),
            dir.join("generation-models.json"),
        )
    }

    /// 30-11 (DA1): the agent designer was handed the web chat's prompt and a
    /// section saying it overrode all of it. This one is his own file and says
    /// what it has, so the same mistake is not made twice.
    #[test]
    fn the_config_designers_prompt_is_its_own_and_fits() {
        let prompt = system_prompt();
        for from_the_web_chat in ["artifact_publish", "read_file", "SuperShell", "OVERRIDE"] {
            assert!(
                !prompt.contains(from_the_web_chat),
                "the config designer reads {from_the_web_chat}"
            );
        }
        for must_say in [
            "configuration designer",
            "probe_provider",
            "propose_provider",
            "import_fal_model",
            "providers.json",
            "no tool that saves",
            "[clave quitada: ponla en el campo de la clave]",
        ] {
            assert!(
                prompt.contains(must_say),
                "the config designer never says {must_say}"
            );
        }
        assert!(
            prompt.len() < 9_000,
            "the prompt is {} characters",
            prompt.len()
        );
    }

    /// The manifest and the tool list are one thing, and the workload is its own:
    /// `chat` would hide half of the tools behind the web chat's allowlist.
    #[test]
    fn the_manifest_advertises_the_five_tools_as_a_config_designer() {
        let manifest = manifest();
        assert_eq!(manifest["runtime"]["surface"], "web");
        assert_eq!(manifest["runtime"]["workload"], "config_designer");
        let advertised = manifest["tools"]["available"]
            .as_array()
            .expect("available tools")
            .iter()
            .map(|entry| entry["id"].as_str().unwrap_or_default().to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            advertised,
            TOOLS.iter().map(|tool| tool.name()).collect::<Vec<_>>()
        );
        for name in [
            "web_fetch",
            "probe_provider",
            "propose_provider",
            "propose_generation_model",
            "import_fal_model",
        ] {
            assert!(advertised.iter().any(|tool| tool == name), "{advertised:?}");
        }
        assert!(
            !advertised.iter().any(|tool| tool.contains("apply")),
            "there is no tool that saves: {advertised:?}"
        );
    }

    /// The prompt is the same string on the first turn and on the twentieth: the
    /// draft is a file, not part of it (the cache cost DA2 paid for).
    #[test]
    fn the_prompt_is_the_same_whatever_the_draft_holds() {
        assert_eq!(system_prompt(), system_prompt());
        assert_eq!(system_prompt(), PROMPT.trim_end());
    }

    // --- The fake provider the probe is tested against ----------------------
    //
    // No test here touches the network: a `TcpListener` on 127.0.0.1 answers
    // the two routes the probe asks for, and remembers what it was asked.

    /// What one request looked like from the server's side.
    #[derive(Clone, Debug, Default)]
    struct Seen {
        request_line: String,
        headers: String,
        body: String,
    }

    struct Fake {
        base: String,
        seen: std::sync::Arc<std::sync::Mutex<Vec<Seen>>>,
        shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    }

    impl Fake {
        fn requests(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            // The listener task ends with this signal: the test never leaves a
            // listening socket behind for the next one.
            if let Some(shutdown) = self.shutdown.take() {
                let _ = shutdown.send(());
            }
        }
    }

    /// A provider of one route set: `/models` and `/chat/completions` (or
    /// `/messages`), each with a status and a body. `status: 0` means "close the
    /// connection without answering", which is what a dead port does.
    async fn fake_provider(models: (u16, &'static str), chat: (u16, &'static str)) -> Fake {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_for_task = std::sync::Arc::clone(&seen);
        let (shutdown, mut stop) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    _ = &mut stop => break,
                    accepted = listener.accept() => accepted,
                };
                let Ok((mut socket, _)) = accepted else {
                    break;
                };
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    match socket.read(&mut chunk).await {
                        Ok(0) => break buf.len(),
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) =
                                buf.windows(4).position(|window| window == b"\r\n\r\n")
                            {
                                break pos + 4;
                            }
                        }
                        Err(_) => break buf.len(),
                    }
                };
                let head_end = head_end.min(buf.len());
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse().ok())
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + length {
                    match socket.read(&mut chunk).await {
                        Ok(0) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        Err(_) => break,
                    }
                }
                let request_line = head.lines().next().unwrap_or_default().to_string();
                let body = String::from_utf8_lossy(&buf[head_end.min(buf.len())..]).to_string();
                seen_for_task.lock().unwrap().push(Seen {
                    request_line: request_line.clone(),
                    headers: head.clone(),
                    body,
                });
                let (status, payload) = if request_line.contains("/models") {
                    models
                } else if request_line.starts_with("POST") {
                    chat
                } else {
                    (404, "{}")
                };
                if status == 0 {
                    let _ = socket.shutdown().await;
                    continue;
                }
                let response = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: \
                     {}\r\nconnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        Fake {
            base: format!("http://{addr}"),
            seen,
            shutdown: Some(shutdown),
        }
    }

    /// A provider with a key: `/models` is asked with the key on the header, the
    /// chat call is made with the first model the list gave, and the report says
    /// both worked. The key itself never appears in the report.
    #[tokio::test]
    async fn a_provider_with_a_key_is_probed_with_the_key_and_answers() {
        let fake = fake_provider(
            (
                200,
                r#"{"data":[{"id":"mistral-large-latest"},{"id":"mistral-small-latest"}]}"#,
            ),
            (
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"hola"}}]}"#,
            ),
        )
        .await;
        let report = probe(&fake.base, "openai", Some("sk-test-key-1234567890"), None).await;
        assert!(report.answered, "{report:?}");
        assert_eq!(
            report.models,
            vec![
                "mistral-large-latest".to_string(),
                "mistral-small-latest".to_string()
            ]
        );
        assert_eq!(report.chat_model.as_deref(), Some("mistral-large-latest"));
        assert_eq!(report.chat_status, Some(200));
        assert_eq!(report.chat_excerpt.as_deref(), Some("hola"));
        assert!(report.key_sent);

        let seen = fake.requests();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(
            seen[0].request_line.starts_with("GET /v1/models"),
            "{}",
            seen[0].request_line
        );
        assert!(
            seen[0]
                .headers
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-test-key-1234567890"),
            "the key travels on the header, and only there: {}",
            seen[0].headers
        );
        assert!(
            seen[1].request_line.starts_with("POST /v1/chat/completions"),
            "the version belongs on the path even when the base has none: {}",
            seen[1].request_line
        );
        let body: Value = serde_json::from_str(&seen[1].body).unwrap();
        assert_eq!(body["model"], "mistral-large-latest");
        assert_eq!(body["max_tokens"], 16);
        let answer = report.as_tool_text();
        assert!(
            !answer.contains("sk-test-key-1234567890"),
            "the report must not carry the key: {answer}"
        );
        assert!(
            answer.contains("A key from the panel's secret field"),
            "{answer}"
        );
    }

    /// A local server without a key is the case that must never be refused: no
    /// header, no complaint, and the models it lists are the ones to propose.
    #[tokio::test]
    async fn a_local_server_without_a_key_is_probed_without_one() {
        let fake = fake_provider(
            (200, r#"{"data":[{"id":"ornith-1.5-35b"}]}"#),
            (
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#,
            ),
        )
        .await;
        let report = probe(&fake.base, "openai", None, None).await;
        assert!(report.answered, "{report:?}");
        assert_eq!(report.models, vec!["ornith-1.5-35b".to_string()]);
        assert!(!report.key_sent);
        let seen = fake.requests();
        assert!(!seen.is_empty());
        for request in &seen {
            assert!(
                !request.headers.to_ascii_lowercase().contains("authorization"),
                "a local server must not be sent an empty bearer: {}",
                request.headers
            );
        }
        let answer = report.as_tool_text();
        assert!(answer.contains("No key was sent"), "{answer}");
        assert!(answer.contains("ornith-1.5-35b"), "{answer}");
    }

    /// A server that answers nothing is not a provider: the report says so and
    /// says where to look, instead of failing the turn.
    #[tokio::test]
    async fn a_server_that_does_not_answer_is_reported_not_raised() {
        // A port nobody listens on: bind it, read it, drop it.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let report = probe(&format!("http://127.0.0.1:{port}/v1"), "openai", None, None).await;
        assert!(!report.answered, "{report:?}");
        assert_eq!(report.models_status, None);
        let answer = report.as_tool_text();
        assert!(answer.contains("did not answer at all"), "{answer}");
        assert!(answer.contains("localhost:<port>"), "{answer}");
    }

    /// A provider that answers `/models` but refuses the chat call is half a
    /// provider, and the report shows both halves.
    #[tokio::test]
    async fn a_chat_call_that_fails_is_named_with_its_status() {
        let fake = fake_provider(
            (200, r#"{"data":[{"id":"gpt-oss-120b"}]}"#),
            (404, r#"{"error":{"message":"model not found"}}"#),
        )
        .await;
        let report = probe(&fake.base, "openai", None, None).await;
        assert!(report.answered);
        assert_eq!(report.models_status, Some(200));
        assert_eq!(report.chat_status, Some(404));
        let answer = report.as_tool_text();
        assert!(answer.contains("answered HTTP 404"), "{answer}");
    }

    /// A draft that does not load is not accepted: the problems come back, the
    /// draft is invalid, and the real file is untouched.
    #[test]
    fn a_draft_that_does_not_validate_is_refused_and_writes_nothing() {
        let dir = temp_dir("invalid");
        let desk = desk_for(&dir);
        // A base URL that is not an address: the entry cannot be built at all.
        let answer = desk.propose_provider_answer(&json!({
            "id": "mistral",
            "base_url": "api.mistral.ai/v1",
            "format": "openai",
        }));
        assert!(answer.contains("does NOT validate"), "{answer}");
        assert!(answer.contains("http://"), "{answer}");
        let draft = desk.current();
        assert!(!draft.is_valid(), "{draft:?}");
        assert!(draft.entry.is_none(), "nothing was proposed: {draft:?}");

        // And an entry that cannot be built is refused the same way.
        let answer = desk.propose_provider_answer(&json!({
            "id": "con espacios",
            "base_url": "https://api.mistral.ai/v1",
            "format": "openrouter",
        }));
        assert!(answer.contains("does NOT validate"), "{answer}");
        assert!(!desk.current().is_valid());
        assert!(
            !dir.join("providers.json").exists(),
            "the real file is never touched by a proposal"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The good path, whole: a provider proposed from a probe's answer is a
    /// valid draft, its diff reads as a new entry, and the real `providers.json`
    /// is still not there.
    #[test]
    fn a_valid_proposal_is_a_diff_and_nothing_is_written() {
        let dir = temp_dir("valid");
        let desk = desk_for(&dir);
        let answer = desk.propose_provider_answer(&json!({
            "id": "mistral",
            "label": "Mistral",
            "base_url": "https://api.mistral.ai/v1/",
            "format": "openai",
            "models": ["mistral-large-latest", "mistral-small-latest"],
            "default_model": "mistral-large-latest",
            "api_key_env": "MISTRAL_API_KEY",
        }));
        assert!(answer.contains("accepts this entry"), "{answer}");
        assert!(answer.contains("New entry"), "{answer}");
        assert!(
            answer.contains("baseUrl: — → https://api.mistral.ai/v1"),
            "{answer}"
        );
        let draft = desk.current();
        assert!(draft.is_valid(), "{draft:?}");
        assert_eq!(draft.kind, Some(Kind::Provider));
        assert_eq!(draft.target.as_deref(), Some("mistral"));
        let entry = draft.entry.as_ref().unwrap();
        assert_eq!(entry["provider"], "openai_compat");
        assert_eq!(entry["source"], "cloud", "a public host is cloud");
        assert_eq!(entry["apiKeyEnv"], "MISTRAL_API_KEY");
        assert!(
            !dir.join("providers.json").exists(),
            "no proposal writes the real file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A key in a tool call is refused by name: the value belongs in the panel's
    /// field, and the model has to hear that instead of trying again.
    #[test]
    fn a_key_in_a_tool_call_is_refused_with_where_it_goes() {
        let dir = temp_dir("keyinargs");
        let desk = desk_for(&dir);
        let answer = desk.propose_provider_answer(&json!({
            "id": "mistral",
            "base_url": "https://api.mistral.ai/v1",
            "format": "openai",
            "api_key": "sk-live-1234567890abcdef",
        }));
        assert!(answer.contains("does NOT validate"), "{answer}");
        assert!(answer.contains("secret field"), "{answer}");
        assert!(
            !answer.contains("sk-live-1234567890abcdef"),
            "the key must not be echoed, not even to refuse it: {answer}"
        );
        assert!(!desk.current().is_valid());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A local address is a `local`/`lan` provider and a provider that already
    /// names its endpoint is corrected, not accepted: the entries Blazer can
    /// call.
    #[test]
    fn the_entry_is_the_shape_that_providers_file_stores() {
        let dir = temp_dir("entry");
        let desk = desk_for(&dir);
        desk.propose_provider_answer(&json!({
            "id": "LMStudio-Casa",
            "base_url": "http://192.168.1.20:1234/v1",
            "format": "openai",
            "models": ["qwen3-32b"],
        }));
        let draft = desk.current();
        let entry = draft.entry.as_ref().unwrap();
        assert_eq!(entry["id"], "lmstudio-casa", "ids are lowercase");
        assert_eq!(entry["source"], "lan");
        assert!(draft.is_valid(), "{draft:?}");

        let answer = desk.propose_provider_answer(&json!({
            "id": "mistral",
            "base_url": "https://api.mistral.ai/v1/chat/completions",
            "format": "openai",
        }));
        assert!(answer.contains("already names the endpoint"), "{answer}");
        assert!(!desk.current().is_valid());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The diff of a proposal against a file that already has that provider:
    /// only the field that moved, and the saved entry is what the dry run read.
    #[test]
    fn a_proposal_against_an_existing_provider_diffs_what_moved() {
        let dir = temp_dir("existing");
        std::fs::write(
            dir.join("providers.json"),
            serde_json::to_string_pretty(&json!({
                "providers": [{
                    "id": "mistral",
                    "label": "Mistral",
                    "baseUrl": "https://old.example/v1",
                    "provider": "openai_compat",
                    "source": "cloud",
                    "models": ["mistral-large-latest"],
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let desk = desk_for(&dir);
        let answer = desk.propose_provider_answer(&json!({
            "id": "mistral",
            "base_url": "https://api.mistral.ai/v1",
            "format": "openai",
            "models": ["mistral-large-latest"],
        }));
        assert!(
            answer.contains("baseUrl: https://old.example/v1 → https://api.mistral.ai/v1"),
            "{answer}"
        );
        assert!(
            !answer.contains("label:") && !answer.contains("label: "),
            "a field that did not move is not in the diff: {answer}"
        );
        assert!(desk.current().is_valid());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fal import is read, not written: the family is described from the fake
    /// fal's schemas, the draft validates, and the real catalog file stays
    /// absent.
    #[tokio::test]
    async fn a_fal_model_is_imported_as_a_draft_and_not_written() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown, mut stop) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    _ = &mut stop => break,
                    accepted = listener.accept() => accepted,
                };
                let Ok((mut socket, _)) = accepted else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let schema = if head.contains("text-to-image") {
                    r#"{"components":{"schemas":{"Input":{"properties":{"prompt":{"type":"string"},"image_size":{"type":"string"}}}}}}"#
                } else {
                    ""
                };
                let response = if schema.is_empty() {
                    "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        .to_string()
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: \
                         {}\r\nconnection: close\r\n\r\n{schema}",
                        schema.len()
                    )
                };
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        let dir = temp_dir("fal");
        let desk = desk_for(&dir).with_fal_base(format!("http://{addr}"));
        let answer = desk
            .import_fal_model_answer(&json!({ "model_id": "fal-ai/mai-image-2.7" }))
            .await;
        assert!(answer.contains("accepts this entry"), "{answer}");
        let draft = desk.current();
        assert!(draft.fal_import, "{draft:?}");
        assert_eq!(draft.target.as_deref(), Some("fal-ai/mai-image-2.7"));
        assert!(draft.is_valid(), "{draft:?}");
        assert!(
            !dir.join("generation-models.json").exists(),
            "an import into a draft writes nothing"
        );
        let _ = shutdown.send(());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A family written by hand is judged by the same writer the importer uses:
    /// an endpoint that is not a fal id does not pass.
    #[tokio::test]
    async fn a_hand_written_family_is_validated_by_the_catalog() {
        let dir = temp_dir("family");
        let desk = desk_for(&dir);
        let answer = desk
            .propose_generation_model_answer(&json!({
                "id": "mai-image",
                "display_name": "Mai Image",
                "kind": "image",
                "endpoints": { "create_image": "not a fal endpoint" },
            }))
            .await;
        assert!(answer.contains("does NOT validate"), "{answer}");
        assert!(!desk.current().is_valid(), "{:?}", desk.current());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The machine barrier: a test build never resolves the person's real
    /// `~/.blazer`, which is what makes these tests safe to run anywhere.
    #[test]
    fn the_barrier_is_on_so_no_test_touches_the_real_home() {
        assert!(
            blazer_common::machine_guard::active(),
            "the test-barrier feature is the promise that this suite writes nothing of the \
             person's"
        );
        let dir = blazer_common::machine_guard::temp_blazer_dir();
        assert!(
            !dir.ends_with(".blazer"),
            "a test build's home is its own: {}",
            dir.display()
        );
    }
}
