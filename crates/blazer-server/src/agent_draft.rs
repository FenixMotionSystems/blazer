//! The agent designer's draft, on the server.
//!
//! `blazer-core::agent::draft` is the file and the patch rules; this is the
//! part that can only be answered here — which tool names exist, which models
//! the server serves, what the project's documents are called — plus the frame
//! that tells the panel to repaint its form.
//!
//! Two callers write to the same draft: the designer through its tools, and the
//! person through the «Configurar» form. The second one is why `manual_changes`
//! exists: the designer has to hear about an edit the person made, and it hears
//! it at the END of the next user message, never in the system prompt (a
//! changing system prompt is precisely the cache cost this whole design
//! removes).

use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, State};
use blazer_common::protocol::ServerMessage;
use blazer_core::agent::draft::{self as store, Draft};

use crate::live_sinks::LiveSinks;

/// Which caller wrote the draft. Kept as a string because it travels in a
/// frame the panel reads, and a closed set of two would need the web to know
/// Rust's name for it.
pub const FROM_DESIGNER: &str = "designer";
pub const FROM_PERSON: &str = "person";

/// One model this server serves, as the designer reads it. Built from the live
/// backend snapshot each turn: a "recommended model" written from an example
/// that is a year old resolves to nothing (P6).
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRow {
    pub name: String,
    pub provider: String,
    pub context: u32,
    /// `None` when nobody describes the model: not knowing is not the same as
    /// "no".
    pub vision: Option<bool>,
    pub tools: Option<bool>,
    /// USD per million tokens, in and out. `None` when nobody publishes a price
    /// (a local model is free, and saying "$0" would be a different claim).
    pub price: Option<(f64, f64)>,
    pub is_default: bool,
}

/// One document of the project, so an agent's instructions can point at a real
/// one instead of inventing a name (P23).
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentRow {
    pub name: String,
    pub size_kb: f64,
    pub summary: String,
}

/// One of the project's other agents, so the designer does not create a second
/// "Investigador" with another name.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentRow {
    pub slug: String,
    pub name: String,
    pub description: String,
}

/// What the designer can look up this turn. Built by the server, which is the
/// only one that can answer; empty in a test that does not care.
#[derive(Clone, Debug, Default)]
pub struct DesignerCatalog {
    pub models: Vec<ModelRow>,
    pub documents: Vec<DocumentRow>,
    pub agents: Vec<AgentRow>,
}

/// One patch's outcome: the draft as it now stands and what needs fixing.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub draft: Draft,
    /// What the model is told, and what the person sees in the panel.
    pub warnings: Vec<String>,
    /// Whether a field actually changed (a warning can arrive without one).
    pub changed: bool,
}

/// One designer session's draft, plus the frame that tells the panel.
pub struct ServerDesignerDesk {
    sessions_dir: PathBuf,
    session_id: String,
    live_sinks: LiveSinks,
    catalog: DesignerCatalog,
    /// Where a trial run of the draft (`test_agent`) reaches the live server:
    /// the models it serves, the project's knowledge, the tool list. `None` in a
    /// test and in a build with no designer, and `test_agent` says so.
    probe: Option<std::sync::Arc<crate::agent_probe::ProbeSite>>,
}

impl ServerDesignerDesk {
    pub fn new(
        sessions_dir: PathBuf,
        session_id: impl Into<String>,
        live_sinks: LiveSinks,
    ) -> Self {
        Self {
            sessions_dir,
            session_id: session_id.into(),
            live_sinks,
            catalog: DesignerCatalog::default(),
            probe: None,
        }
    }

    /// The catalogues this turn can answer from. Built by `main.rs` from the
    /// live backend and the project's own folders.
    pub fn with_catalog(mut self, catalog: DesignerCatalog) -> Self {
        self.catalog = catalog;
        self
    }

    /// Where `test_agent` runs the agent. Built by `main.rs`, which is the only
    /// place holding the state, and by the trial route.
    pub fn with_probe(
        mut self,
        probe: std::sync::Arc<crate::agent_probe::ProbeSite>,
    ) -> Self {
        self.probe = Some(probe);
        self
    }

    pub fn current(&self) -> Draft {
        store::load(&self.sessions_dir, &self.session_id)
    }

    fn persist(&self, draft: &Draft) -> anyhow::Result<()> {
        store::save(&self.sessions_dir, &self.session_id, draft)
    }

    /// Apply one patch, save it, and tell the panel.
    pub async fn apply(&self, args: &serde_json::Value, source: &str) -> Outcome {
        let mut draft = self.current();
        let mut warnings = Vec::new();
        let mut changed = false;
        match store::apply_patch_checked(&mut draft, args) {
            Ok(fields) => {
                changed = !fields.is_empty();
                warnings.extend(self.judge(&draft));
            }
            Err(problems) => warnings.extend(problems),
        }
        if let Err(error) = self.persist(&draft) {
            warnings.push(format!("the draft could not be saved: {error}"));
        }
        let outcome = Outcome {
            draft,
            warnings,
            changed,
        };
        self.announce(&outcome, source).await;
        outcome
    }

    /// What the model did wrong in this draft, in words it can act on.
    ///
    /// A warning never refuses a patch: the person's form is the arbiter, and
    /// half a correct draft they can finish is better than none. This is the
    /// list §3.3 asks for — a tool that does not exist, a model this server does
    /// not serve, instructions that pay for what Blazer already says, starters
    /// that do not fit, a name that is missing or already taken.
    fn judge(&self, draft: &Draft) -> Vec<String> {
        let mut warnings = Vec::new();

        if let Some(model) = draft.recommended_model.as_deref() {
            let served = self
                .catalog
                .models
                .iter()
                .any(|row| row.name.eq_ignore_ascii_case(model));
            if !self.catalog.models.is_empty() && !served {
                let mut similar = self
                    .catalog
                    .models
                    .iter()
                    .filter(|row| looks_alike(&row.name, model))
                    .map(|row| row.name.clone())
                    .take(3)
                    .collect::<Vec<_>>();
                if similar.is_empty() {
                    similar = self
                        .catalog
                        .models
                        .iter()
                        .map(|row| row.name.clone())
                        .take(3)
                        .collect();
                }
                warnings.push(format!(
                    "`recommended_model` says «{model}», which this server does not serve, so the \
                     agent would run on the default model. Call `list_models` and use one of the \
                     names it returns; close ones: {}.",
                    similar.join(", ")
                ));
            }
        }

        // The names come from the one family table (`agent_tool_families`), the
        // same one the form will show: `file_read` was in the form's list and in
        // no enum, so blocking it blocked nothing (P10).
        let known = blazer_common::tools::agent_blockable_tool_names();
        for blocked in &draft.tools_blocked {
            if !known.iter().any(|name| name.eq_ignore_ascii_case(blocked)) {
                let mut similar = known
                    .iter()
                    .filter(|name| looks_alike(name, blocked))
                    .take(3)
                    .copied()
                    .collect::<Vec<_>>();
                if similar.is_empty() {
                    similar = known.iter().take(3).copied().collect();
                }
                warnings.push(format!(
                    "`tools_blocked` names «{blocked}», which is not a tool here, so blocking it \
                     blocks nothing. Call `list_tools` for the real names; close ones: {}.",
                    similar.join(", ")
                ));
            }
        }

        match draft.name.as_deref() {
            None => warnings.push(
                "the agent has no name yet. It is what the person picks it by in the project."
                    .into(),
            ),
            Some(name) => {
                if let Some(taken) = self
                    .catalog
                    .agents
                    .iter()
                    .find(|agent| agent.name.trim().eq_ignore_ascii_case(name.trim()))
                {
                    warnings.push(format!(
                        "the project already has an agent called «{}» ({}). Two agents with one \
                         name are two agents the person cannot tell apart: give this one its own \
                         name or say how it divides the work with that one.",
                        taken.name, taken.slug
                    ));
                }
            }
        }

        if draft.conversation_starters.len() > 6 {
            warnings.push(format!(
                "there are {} conversation starters; more than six do not fit under the empty \
                 chat. Keep the four that show different jobs.",
                draft.conversation_starters.len()
            ));
        }
        for starter in draft
            .conversation_starters
            .iter()
            .filter(|starter| starter.chars().count() > 80)
        {
            warnings.push(format!(
                "the starter «{}» is {} characters; these are buttons, keep them under 80.",
                short(starter),
                starter.chars().count()
            ));
        }

        if let Some(instructions) = draft.instructions.as_deref() {
            let echoes = echoes_that_blazer_already_says(instructions);
            if !echoes.is_empty() {
                warnings.push(format!(
                    "the instructions repeat what Blazer's own prompt already says ({}). It is \
                     said for free in every conversation and paid for again in every message of \
                     this agent: drop it and keep only what is this agent's.",
                    echoes.join("; ")
                ));
            }
        }

        warnings
    }

    /// Store what the person just typed in «Configurar» and tell both the panel
    /// and the designer about it.
    ///
    /// The form sends every field it has; only the ones whose value really moved
    /// become `manual_changes`, so the designer is not told "the person changed
    /// name" every time they retype the same letters.
    pub async fn apply_manual_edit(&self, body: &serde_json::Value) -> Outcome {
        let before = self.current();
        let mut after = before.clone();
        let args = manual_patch_from_form(body);
        let mut warnings = Vec::new();
        match store::apply_patch_checked(&mut after, &args) {
            Ok(_) => {}
            Err(problems) => warnings.extend(problems),
        }
        let mut touched: Vec<String> = before.manual_changes.clone();
        for field in touched_fields(&before, &after) {
            if !touched.iter().any(|seen| seen.as_str() == field) {
                touched.push(field.to_string());
            }
        }
        after.manual_changes = touched;
        if let Err(error) = self.persist(&after) {
            warnings.push(format!("the draft could not be saved: {error}"));
        }
        let outcome = Outcome {
            draft: after,
            warnings,
            changed: true,
        };
        self.announce(&outcome, FROM_PERSON).await;
        outcome
    }

    /// The note the designer reads, delivered once.
    pub async fn take_manual_note(&self) -> Option<String> {
        let draft = self.current();
        let note = store::manual_note(&draft)?;
        let mut cleared = draft;
        cleared.manual_changes.clear();
        if let Err(error) = self.persist(&cleared) {
            tracing::warn!(%error, "the agent draft's manual note could not be cleared");
        }
        Some(note)
    }

    /// Tell the panel what the draft is now. Sent even when no field moved: a
    /// refusal with its reasons is the whole point of validating here, and the
    /// form has to see it.
    pub async fn announce(&self, outcome: &Outcome, source: &str) {
        let frame = ServerMessage::AgentDraft {
            session_id: self.session_id.clone(),
            draft: outcome.draft.to_json(),
            warnings: outcome.warnings.clone(),
            source: source.to_string(),
        };
        if let Some(sender) = self.live_sinks.sender_for(&self.session_id).await {
            if let Ok(json) = serde_json::to_string(&frame) {
                let _ = sender.send(axum::extract::ws::Message::Text(json.into()));
            }
        }
    }
}

/// `GET /api/designer-sessions/{session_id}/draft` — the draft a reload finds.
///
/// The browser used to be the only copy, so reloading lost the agent (P17).
/// The panel keeps its designer session id per project and asks here.
pub async fn draft_get_handler(
    State(state): State<std::sync::Arc<crate::AppState>>,
    AxumPath(session_id): AxumPath<String>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !blazer_core::is_safe_session_id(&session_id) {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "bad session id" })),
        )
            .into_response();
    }
    let desk = desk_for_session(&state, &session_id);
    let draft = desk.current();
    axum::Json(serde_json::json!({ "draft": draft.to_json(), "warnings": [] })).into_response()
}

/// `PUT /api/designer-sessions/{session_id}/draft` — the «Configurar» form.
///
/// What the person types by hand is the newest word on a field: it is saved and
/// the designer hears about it at the end of its next message, never in the
/// system prompt (DA2, task 5).
pub async fn draft_put_handler(
    State(state): State<std::sync::Arc<crate::AppState>>,
    AxumPath(session_id): AxumPath<String>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !blazer_core::is_safe_session_id(&session_id) {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "bad session id" })),
        )
            .into_response();
    }
    let desk = desk_for_session(&state, &session_id);
    let outcome = desk.apply_manual_edit(&body).await;
    axum::Json(serde_json::json!({
        "draft": outcome.draft.to_json(),
        "warnings": outcome.warnings,
    }))
    .into_response()
}

/// The desk of one designer session, built from the state alone: the routes that
/// only touch the draft need no catalogues.
fn desk_for_session(state: &crate::AppState, session_id: &str) -> ServerDesignerDesk {
    let sessions_dir = crate::sessions_dir_for_surface(
        &state.config,
        Some(crate::ClientSurface::Web),
    );
    ServerDesignerDesk::new(sessions_dir, session_id.to_string(), state.live_sinks.clone())
}

/// `POST /api/designer-sessions/{session_id}/test-agent` — «Probar».
///
/// The panel used to post the form to `/api/backend/complete` with a preview
/// system prompt and no tools, so what it showed was not the agent being built
/// (P16). Here the body is `{ message, project? }` and the answer is the same
/// report the designer reads from `test_agent`.
pub async fn test_agent_handler(
    State(state): State<std::sync::Arc<crate::AppState>>,
    AxumPath(session_id): AxumPath<String>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !blazer_core::is_safe_session_id(&session_id) {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "bad session id" })),
        )
            .into_response();
    }
    let message = body
        .get("message")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if message.is_empty() {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "a trial needs a message" })),
        )
            .into_response();
    }
    let project = body
        .get("project")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|slug| !slug.is_empty())
        .map(str::to_string);
    let probe = std::sync::Arc::new(crate::agent_probe::ProbeSite {
        state: std::sync::Arc::clone(&state),
        project_slug: project,
    });
    let desk = desk_for_session(&state, &session_id).with_probe(std::sync::Arc::clone(&probe));
    let draft = desk.current();
    match crate::agent_probe::run_probe(&probe, &session_id, &draft, &message).await {
        Ok(report) => axum::Json(serde_json::json!(report)).into_response(),
        Err(error) => (
            axum::http::StatusCode::BAD_GATEWAY,
            axum::Json(serde_json::json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

/// The fields of the form, mapped onto the draft's own names. The form calls
/// the instructions `system_prompt` (that is what the agent file calls them), so
/// the two names are translated here and nowhere else.
pub fn manual_patch_from_form(body: &serde_json::Value) -> serde_json::Value {
    let mut patch = serde_json::Map::new();
    let copy = |into: &str, from: &str, patch: &mut serde_json::Map<String, serde_json::Value>| {
        if let Some(value) = body.get(from) {
            patch.insert(into.to_string(), value.clone());
        }
    };
    copy("name", "name", &mut patch);
    copy("description", "description", &mut patch);
    copy("recommended_model", "recommended_model", &mut patch);
    copy("tools_blocked", "tools_blocked", &mut patch);
    copy("conversation_starters", "conversation_starters", &mut patch);
    // The form keeps the file's name for the step ceiling (`max_iterations` in
    // a saved agent); the draft calls it `max_steps`, which is what the person
    // reads. Both spellings are accepted here, for the same reason
    // `system_prompt` is: the form is the one who decides.
    if let Some(steps) = body.get("max_steps").or_else(|| body.get("max_iterations")) {
        patch.insert("max_steps".to_string(), steps.clone());
    }
    if let Some(instructions) = body.get("instructions").or_else(|| body.get("system_prompt")) {
        patch.insert("instructions".to_string(), instructions.clone());
    }
    serde_json::Value::Object(patch)
}

/// Which fields really moved between two drafts, by their draft names.
fn touched_fields(before: &Draft, after: &Draft) -> Vec<&'static str> {
    let mut touched = Vec::new();
    if before.name != after.name {
        touched.push("name");
    }
    if before.description != after.description {
        touched.push("description");
    }
    if before.instructions != after.instructions {
        touched.push("instructions");
    }
    if before.recommended_model != after.recommended_model {
        touched.push("recommended_model");
    }
    if before.tools_blocked != after.tools_blocked {
        touched.push("tools_blocked");
    }
    if before.conversation_starters != after.conversation_starters {
        touched.push("conversation_starters");
    }
    if before.max_steps != after.max_steps {
        touched.push("max_steps");
    }
    touched
}

/// Instructions that spend tokens saying what Blazer's own prompt already says,
/// in the two languages people write them in. Short on purpose: a long list of
/// "bad phrases" starts warning about legitimate instructions.
const ECHOES: &[(&str, &str)] = &[
    ("responde en el idioma del usuario", "answering in the person's language"),
    ("responde en el idioma de la persona", "answering in the person's language"),
    (
        "answer in the user's language",
        "answering in the person's language",
    ),
    ("answer in the person's language", "answering in the person's language"),
    ("sé honesto", "honesty"),
    ("se honesto", "honesty"),
    ("be honest", "honesty"),
    ("sé útil", "being helpful"),
    ("be helpful", "being helpful"),
    ("usa las herramientas", "how to use tools"),
    ("use the tools when", "how to use tools"),
    ("eres un asistente de ia", "being an assistant"),
    ("you are an ai assistant", "being an assistant"),
];

fn echoes_that_blazer_already_says(instructions: &str) -> Vec<&'static str> {
    let lower = instructions.to_lowercase();
    let mut found: Vec<&'static str> = Vec::new();
    for (phrase, what) in ECHOES {
        if lower.contains(phrase) && !found.contains(what) {
            found.push(what);
        }
    }
    found
}

/// The size the person pays: characters ÷ 4, the same estimate §1.3 uses. Not
/// the model's tokenizer — an order of magnitude is enough to say "this is
/// prose".
pub fn estimated_tokens(text: &str) -> usize {
    (text.chars().count() + 3) / 4
}

fn short(text: &str) -> String {
    let cut: String = text.chars().take(40).collect();
    if text.chars().count() > 40 {
        format!("{cut}…")
    } else {
        cut
    }
}

fn looks_alike(candidate: &str, written: &str) -> bool {
    let candidate = candidate.to_ascii_lowercase();
    let written = written.to_ascii_lowercase();
    candidate.contains(&written) || written.contains(&candidate)
}

/// The models this server serves, chat ones only: a person cannot recommend an
/// image model for an agent that has to answer.
pub fn catalog_models(snapshot: &crate::backend::BackendStateView) -> Vec<ModelRow> {
    let active = snapshot.active_model.clone();
    let mut rows = Vec::new();
    for provider in &snapshot.providers {
        for model in &provider.chat_models {
            let capabilities = provider
                .model_capabilities
                .get(model)
                .cloned()
                .unwrap_or_default();
            let price = provider
                .model_pricing
                .get(model)
                .map(|cost| (cost.input, cost.output));
            let described = !capabilities.is_empty();
            rows.push(ModelRow {
                name: model.clone(),
                provider: provider.label.clone(),
                context: provider
                    .model_context_sizes
                    .get(model)
                    .copied()
                    .filter(|size| *size > 0)
                    .unwrap_or(provider.context_size),
                vision: described.then(|| capabilities.iter().any(|cap| cap == "vision")),
                tools: described.then(|| capabilities.iter().any(|cap| cap == "tools")),
                price,
                is_default: active.as_deref() == Some(model.as_str()),
            });
        }
    }
    rows
}

/// The project's knowledge documents, with the first line as the summary: the
/// same shape `knowledge_manifest` gives the agent, so the designer points at a
/// name the agent will really find.
pub fn catalog_documents(project_dir: &Path) -> Vec<DocumentRow> {
    let dir = crate::agentes::knowledge_dir(project_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let size_kb = std::fs::metadata(&path)
            .map(|meta| meta.len() as f64 / 1024.0)
            .unwrap_or(0.0);
        let summary = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| {
                text.lines().find(|line| !line.trim().is_empty()).map(|line| {
                    let trimmed = line.trim_start_matches('#').trim();
                    if trimmed.chars().count() > 80 {
                        format!("{}…", blazer_core::char_safe_prefix(trimmed, 77))
                    } else {
                        trimmed.to_string()
                    }
                })
            })
            .unwrap_or_else(|| "no preview".to_string());
        rows.push(DocumentRow {
            name: name.to_string(),
            size_kb,
            summary,
        });
    }
    rows.sort_by(|left, right| left.name.cmp(&right.name));
    rows
}

/// The project's other agents.
pub fn catalog_agents(project_dir: &Path) -> Vec<AgentRow> {
    crate::agentes::list_project_agents(project_dir)
        .into_iter()
        .map(|agent| AgentRow {
            slug: agent.slug,
            name: agent.name,
            description: agent.description,
        })
        .collect()
}

/// `list_models`, as the designer reads it.
pub fn models_text(rows: &[ModelRow]) -> String {
    if rows.is_empty() {
        return "This server serves no chat model right now, so leave `recommended_model` \
                empty and the agent will run on the default."
            .to_string();
    }
    let mut text = format!(
        "Models this server serves ({}). Leave `recommended_model` empty and the agent runs on \
         the default (marked below).\n",
        rows.len()
    );
    for row in rows {
        let mut facts = vec![format!("{}, {}k context", row.provider, row.context / 1000)];
        if row.vision == Some(true) {
            facts.push("sees images".into());
        }
        if row.tools == Some(true) {
            facts.push("handles tool calls".into());
        }
        match row.price {
            Some((input, output)) => facts.push(format!(
                "${input:.2}/${output:.2} per million tokens"
            )),
            None => facts.push("no published price".into()),
        }
        if row.is_default {
            facts.push("default".into());
        }
        text.push_str(&format!("- {} ({})\n", row.name, facts.join(", ")));
    }
    text
}

/// `list_knowledge`, as the designer reads it.
pub fn documents_text(rows: &[DocumentRow]) -> String {
    if rows.is_empty() {
        return "This project has no knowledge documents yet. Do not point the instructions at \
                one: say the person can upload them in the project and that every agent of the \
                project will see them."
            .to_string();
    }
    let mut text = format!(
        "The project's documents ({}). Every agent of this project reads them; there is no \
         per-agent list.\n",
        rows.len()
    );
    for row in rows {
        text.push_str(&format!(
            "- {} ({:.1} KB): {}\n",
            row.name, row.size_kb, row.summary
        ));
    }
    text
}

/// `list_project_agents`, as the designer reads it.
pub fn agents_text(rows: &[AgentRow]) -> String {
    if rows.is_empty() {
        return "This project has no saved agents yet: this one would be the first.".to_string();
    }
    let mut text = format!("Other agents this project already has ({}):\n", rows.len());
    for row in rows {
        text.push_str(&format!(
            "- {} ({}): {}\n",
            row.name, row.slug, row.description
        ));
    }
    text
}

/// The families as the designer reads them: one line each, real names, and what
/// turning one on costs. Same table the form uses (`agent_tool_families`), so a
/// name here is a name there.
pub fn tools_text() -> String {
    let mut text = String::from(
        "Tools a saved agent can use, by family. Block one by the name in parentheses with \
         `tools_blocked`; an invented name blocks nothing.\n",
    );
    for family in blazer_common::tools::agent_tool_families() {
        let names = family
            .tools
            .iter()
            .map(|tool| tool.name())
            .collect::<Vec<_>>()
            .join(", ");
        let mut notes = Vec::new();
        if family.paid {
            notes.push("paid");
        }
        if family.reaches_outside {
            notes.push("reaches outside Blazer");
        }
        let suffix = if notes.is_empty() {
            String::new()
        } else {
            format!(" [{}]", notes.join(", "))
        };
        text.push_str(&format!("- {}: {}{}\n", family.label, names, suffix));
    }
    text
}

/// The model's view of one patch's outcome: what the draft is now, and what
/// still needs fixing. Deliberately the whole draft — the model used to be told
/// "it is above, in your instructions", and could not see that a field it wrote
/// two turns ago had been edited by hand since.
pub fn tool_answer(outcome: &Outcome) -> String {
    let mut text = String::from("Draft now:\n");
    text.push_str(
        &serde_json::to_string_pretty(&outcome.draft.to_json()).unwrap_or_else(|_| "{}".into()),
    );
    if let Some(instructions) = outcome.draft.instructions.as_deref() {
        text.push_str(&format!(
            "\n\nInstructions: ~{} tokens, paid on every message of this agent.",
            estimated_tokens(instructions)
        ));
    }
    if outcome.warnings.is_empty() {
        text.push_str("\n\nNo problems found in this draft.");
    } else {
        text.push_str("\n\nFix these before going on:\n");
        for warning in &outcome.warnings {
            text.push_str("- ");
            text.push_str(warning);
            text.push('\n');
        }
    }
    if !outcome.changed {
        text.push_str(
            "\nNothing changed in this call: no field of the draft was named. Send the field \
             and its actual value in the same call.",
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_sessions(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "blazer-server-draft-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn desk_for(dir: &std::path::Path) -> ServerDesignerDesk {
        ServerDesignerDesk::new(dir.to_path_buf(), "designer-1", LiveSinks::default())
    }

    fn catalog() -> DesignerCatalog {
        DesignerCatalog {
            models: vec![
                ModelRow {
                    name: "inkling".into(),
                    provider: "Local".into(),
                    context: 256_000,
                    vision: None,
                    tools: Some(true),
                    price: None,
                    is_default: true,
                },
                ModelRow {
                    name: "mistral-large-latest".into(),
                    provider: "Mistral".into(),
                    context: 128_000,
                    vision: Some(true),
                    tools: Some(true),
                    price: Some((2.0, 6.0)),
                    is_default: false,
                },
            ],
            documents: vec![DocumentRow {
                name: "tarifas-2026".into(),
                size_kb: 12.4,
                summary: "Precios 2026".into(),
            }],
            agents: vec![AgentRow {
                slug: "investigador".into(),
                name: "Investigador".into(),
                description: "Busca y cita fuentes.".into(),
            }],
        }
    }

    fn desk_with_catalog(dir: &std::path::Path) -> ServerDesignerDesk {
        desk_for(dir).with_catalog(catalog())
    }

    /// A blocked tool that is not a tool is named back with real names beside
    /// it: `file_read` does not exist, and blocking it blocked nothing (P10).
    #[tokio::test]
    async fn blocking_a_tool_that_does_not_exist_says_so_with_real_names() {
        let dir = temp_sessions("badtool");
        let desk = desk_with_catalog(&dir);
        // `mail_write` is real; only `file_read` is invented. Leaving the real
        // one in the patch keeps the test honest: the warning must name the
        // invented one and no other.
        let outcome = desk
            .apply(
                &json!({ "name": "Traductor", "tools_blocked": ["mail_write", "file_read"] }),
                FROM_DESIGNER,
            )
            .await;
        let warnings = outcome.warnings.join(" ");
        assert!(
            warnings.contains("«file_read», which is not a tool"),
            "{warnings}"
        );
        assert!(
            !warnings.contains("«mail_write»"),
            "a real name must not be reported: {warnings}"
        );
        assert!(
            warnings.contains("`list_tools`"),
            "the warning should send it to the table: {warnings}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A model the server does not serve is called out, and the model is sent
    /// to `list_models` instead of guessing again (P6).
    #[tokio::test]
    async fn a_model_the_server_does_not_serve_is_called_out() {
        let dir = temp_sessions("badmodel");
        let desk = desk_with_catalog(&dir);
        let outcome = desk
            .apply(
                &json!({ "name": "Traductor", "recommended_model": "gemma2" }),
                FROM_DESIGNER,
            )
            .await;
        let answer = tool_answer(&outcome);
        assert!(answer.contains("gemma2"), "{answer}");
        assert!(answer.contains("list_models"), "{answer}");
        let _ = std::fs::remove_dir_all(&dir);

        let dir = temp_sessions("goodmodel");
        let desk = desk_with_catalog(&dir);
        let outcome = desk
            .apply(
                &json!({ "name": "Traductor", "recommended_model": "inkling" }),
                FROM_DESIGNER,
            )
            .await;
        assert!(
            !tool_answer(&outcome).contains("list_models"),
            "a model the server has must not be questioned"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Instructions that repeat Blazer's own prompt are paid for in every
    /// message of the agent, forever (P8). The warning names the echo and says
    /// what it costs.
    #[tokio::test]
    async fn instructions_that_echo_blazer_are_called_out() {
        let dir = temp_sessions("echo");
        let desk = desk_with_catalog(&dir);
        let outcome = desk
            .apply(
                &json!({
                    "name": "Redactor",
                    "instructions": "Eres un redactor. Sé honesto y responde en el idioma del usuario."
                }),
                FROM_DESIGNER,
            )
            .await;
        let warnings = outcome.warnings.join(" ");
        assert!(warnings.contains("already says"), "{warnings}");
        assert!(warnings.contains("honesty"), "{warnings}");
        assert!(
            warnings.contains("the person's language"),
            "both echoes, one mention each: {warnings}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The size of the instructions is part of every answer: it is the number
    /// the person pays, and the designer has to see it grow (§3.3).
    #[tokio::test]
    async fn the_answer_says_what_the_instructions_cost() {
        let dir = temp_sessions("tokens");
        let desk = desk_with_catalog(&dir);
        let instructions = "a".repeat(400);
        let outcome = desk
            .apply(
                &json!({ "name": "Redactor", "instructions": instructions }),
                FROM_DESIGNER,
            )
            .await;
        let answer = tool_answer(&outcome);
        assert!(
            answer.contains("Instructions: ~100 tokens, paid on every message"),
            "{answer}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// More than six starters do not fit under the empty chat, and one that is
    /// a paragraph is not a button (§3.3).
    #[tokio::test]
    async fn starters_that_do_not_fit_are_called_out() {
        let dir = temp_sessions("starters");
        let desk = desk_with_catalog(&dir);
        let long = "x".repeat(81);
        let starters = vec![
            json!("uno"),
            json!("dos"),
            json!("tres"),
            json!("cuatro"),
            json!("cinco"),
            json!("seis"),
            json!("siete"),
            json!(long),
        ];
        let outcome = desk
            .apply(
                &json!({ "name": "Redactor", "conversation_starters": starters }),
                FROM_DESIGNER,
            )
            .await;
        let warnings = outcome.warnings.join(" ");
        assert!(warnings.contains("8 conversation starters"), "{warnings}");
        assert!(warnings.contains("81 characters"), "{warnings}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A name the project already uses is how two agents end up doing one job
    /// and nobody can tell them apart (§3.3). The other agents come from the
    /// project's own folder, so this is the real list.
    #[tokio::test]
    async fn a_name_another_agent_already_has_is_called_out() {
        let dir = temp_sessions("clash");
        let desk = desk_with_catalog(&dir);
        let outcome = desk
            .apply(&json!({ "name": " investigador " }), FROM_DESIGNER)
            .await;
        let warnings = outcome.warnings.join(" ");
        assert!(
            warnings.contains("already has an agent called «Investigador»"),
            "{warnings}"
        );
        assert!(warnings.contains("investigador"), "{warnings}");

        let outcome = desk
            .apply(&json!({ "name": "Traductor" }), FROM_DESIGNER)
            .await;
        assert!(
            !outcome.warnings.join(" ").contains("already has an agent"),
            "a free name must not be questioned"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A draft with no name cannot be picked in the project, and the old tool
    /// answered `{"ok":true}` to that too.
    #[tokio::test]
    async fn a_draft_with_no_name_is_called_out() {
        let dir = temp_sessions("noname");
        let desk = desk_with_catalog(&dir);
        let outcome = desk
            .apply(&json!({ "description": "Busca y cita." }), FROM_DESIGNER)
            .await;
        assert!(
            outcome.warnings.join(" ").contains("has no name yet"),
            "{:?}",
            outcome.warnings
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DA2, task 1: two turns with a draft change between them compose the SAME
    /// system prompt. That is the whole point of the draft leaving the prompt —
    /// the model server caches what does not change, and a draft that moved in
    /// every turn made it re-read the prompt and the conversation behind it
    /// (P2). The second half keeps the guard honest: the DA1 composition, the
    /// same prompt with the draft glued on, does change its fingerprint.
    #[tokio::test]
    async fn two_turns_with_a_draft_change_between_them_compose_the_same_prompt() {
        let dir = temp_sessions("cache");
        let desk = desk_for(&dir);
        let prompt = blazer_core::agent::designer::system_prompt();
        let first = crate::host_capabilities::prompt_fingerprint(&[("system", &prompt)]);
        desk.apply(&json!({ "name": "Traductor" }), FROM_DESIGNER)
            .await;
        desk.apply(
            &json!({ "name": "Traductor", "instructions": "Traduce notas." }),
            FROM_DESIGNER,
        )
        .await;
        let later = crate::host_capabilities::prompt_fingerprint(&[("system", &prompt)]);
        assert_eq!(first, later, "the designer's prompt must not move");

        let da1_way_early = format!("{prompt}\n\n{}", json!({ "name": "Traductor" }));
        let da1_way_late = format!(
            "{prompt}\n\n{}",
            json!({ "name": "Traductor", "instructions": "Traduce notas." })
        );
        assert_ne!(
            crate::host_capabilities::prompt_fingerprint(&[("system", &da1_way_early)]),
            crate::host_capabilities::prompt_fingerprint(&[("system", &da1_way_late)]),
            "gluing the draft on is what broke the cache, and it still does"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The manual edit stores what the form says and marks only the fields that
    /// really moved, so the designer is not told the same thing on every
    /// keystroke.
    #[tokio::test]
    async fn a_hand_edit_marks_only_the_fields_that_moved() {
        let dir = temp_sessions("manual");
        let desk = desk_for(&dir);
        desk.apply(
            &json!({ "name": "Traductor", "description": "Traduce notas." }),
            FROM_DESIGNER,
        )
        .await;

        // The form sends every field it has; only the description changed.
        let outcome = desk
            .apply_manual_edit(&json!({
                "name": "Traductor",
                "description": "Traduce notas al inglés.",
                "system_prompt": "",
                "tools_blocked": [],
                "conversation_starters": [],
                "recommended_model": null,
            }))
            .await;
        assert_eq!(
            outcome.draft.description.as_deref(),
            Some("Traduce notas al inglés.")
        );
        assert_eq!(
            outcome.draft.manual_changes,
            vec!["description".to_string()],
            "{:?}",
            outcome.draft.manual_changes
        );

        // And the note reaches the next message once, not twice.
        let note = ServerDesignerDesk::take_manual_note(&desk).await;
        assert!(note.unwrap().contains("description"), "a note");
        assert_eq!(
            ServerDesignerDesk::take_manual_note(&desk).await,
            None,
            "the designer hears about an edit once"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `list_models` reads two providers, the context of each model, whether it
    /// sees images and what it costs: the designer recommends with numbers, not
    /// with a year-old example (P6).
    #[test]
    fn list_models_reads_two_providers_with_their_numbers() {
        let text = models_text(&catalog().models);
        assert!(text.contains("- inkling (Local, 256k context, handles tool calls, no published price, default)"), "{text}");
        assert!(
            text.contains("- mistral-large-latest (Mistral, 128k context, sees images, handles tool calls, $2.00/$6.00 per million tokens)"),
            "{text}"
        );
    }

    /// `list_knowledge` reads the project's own folder: two documents, their
    /// size and their first line, which is what the instructions can name (P23).
    #[test]
    fn list_knowledge_reads_the_projects_documents() {
        let project = temp_sessions("knowledge");
        let dir = crate::agentes::knowledge_dir(&project);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tarifas-2026.md"), "# Precios 2026

Tabla.
").unwrap();
        std::fs::write(dir.join("guia-ventas.md"), "Guía de ventas

Cómo vender.
").unwrap();
        std::fs::write(dir.join("notas.txt"), "no entra").unwrap();

        let rows = catalog_documents(&project);
        assert_eq!(
            rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
            vec!["guia-ventas", "tarifas-2026"],
            "only the .md files the agent can read"
        );
        let text = documents_text(&rows);
        assert!(text.contains("The project's documents (2)"), "{text}");
        assert!(
            text.contains("- tarifas-2026 (0.0 KB): Precios 2026"),
            "{text}"
        );
        assert!(text.contains("- guia-ventas (0.0 KB): Guía de ventas"), "{text}");
        let _ = std::fs::remove_dir_all(&project);
    }

    /// `list_project_agents` reads the agents the project already saved.
    #[test]
    fn list_project_agents_reads_the_projects_agents() {
        let project = temp_sessions("agents");
        let dir = crate::agentes::agents_dir(&project);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("investigador.md"),
            "---\nname: Investigador\ndescription: Busca y cita fuentes.\n---\n\nBusca.\n",
        )
        .unwrap();
        let rows = catalog_agents(&project);
        assert_eq!(rows.len(), 1, "{rows:?}");
        let text = agents_text(&rows);
        assert!(
            text.contains("- Investigador (investigador): Busca y cita fuentes."),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&project);
    }

    /// The model reads the draft it just changed. Before DA2 the answer was
    /// `{"ok":true}` for any call at all, so the designer could not see that it
    /// had written a field twice or that the person had edited one since (P7).
    #[tokio::test]
    async fn the_answer_carries_the_whole_draft_as_it_now_stands() {
        let dir = temp_sessions("answer");
        let desk = desk_for(&dir);
        let outcome = desk
            .apply(
                &json!({ "name": "Investigador", "description": "Busca y cita." }),
                FROM_DESIGNER,
            )
            .await;
        let answer = tool_answer(&outcome);
        assert!(answer.contains("\"name\": \"Investigador\""), "{answer}");
        assert!(answer.contains("Busca y cita."), "{answer}");
        assert!(!answer.contains("Nothing changed"), "{answer}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A call that names no field is not congratulated: the old tool answered
    /// `{"ok":true}` to `{}` and the model re-called it every couple of seconds.
    #[tokio::test]
    async fn a_call_that_names_no_field_says_nothing_changed() {
        let dir = temp_sessions("nochange");
        let desk = desk_for(&dir);
        let outcome = desk.apply(&json!({}), FROM_DESIGNER).await;
        assert!(!outcome.changed);
        let answer = tool_answer(&outcome);
        assert!(answer.contains("Nothing changed"), "{answer}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The patch is saved: a second read (a reloaded panel, a new turn) sees it.
    /// This is the "reloading recovers the draft" half the panel cannot do on
    /// its own: the browser used to be the only copy (P17).
    #[tokio::test]
    async fn what_the_designer_writes_is_still_there_for_the_next_turn() {
        let dir = temp_sessions("persist");
        let desk = desk_for(&dir);
        desk.apply(&json!({ "name": "Traductor" }), FROM_DESIGNER)
            .await;
        let again = desk_for(&dir);
        let outcome = again
            .apply(&json!({ "description": "Traduce." }), FROM_DESIGNER)
            .await;
        assert_eq!(outcome.draft.name.as_deref(), Some("Traductor"));
        assert_eq!(outcome.draft.description.as_deref(), Some("Traduce."));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[async_trait::async_trait]
impl blazer_core::tools::DesignerDesk for ServerDesignerDesk {
    async fn update(&self, args: &serde_json::Value) -> anyhow::Result<String> {
        let outcome = self.apply(args, FROM_DESIGNER).await;
        Ok(tool_answer(&outcome))
    }

    async fn tools(&self) -> anyhow::Result<String> {
        Ok(tools_text())
    }

    async fn models(&self) -> anyhow::Result<String> {
        Ok(models_text(&self.catalog.models))
    }

    async fn knowledge(&self) -> anyhow::Result<String> {
        Ok(documents_text(&self.catalog.documents))
    }

    async fn project_agents(&self) -> anyhow::Result<String> {
        Ok(agents_text(&self.catalog.agents))
    }

    async fn take_manual_note(&self) -> anyhow::Result<Option<String>> {
        Ok(ServerDesignerDesk::take_manual_note(self).await)
    }

    async fn read(&self) -> anyhow::Result<String> {
        let draft = self.current();
        Ok(format!(
            "Draft now:\n{}",
            serde_json::to_string_pretty(&draft.to_json()).unwrap_or_else(|_| "{}".into())
        ))
    }

    /// DA3, task 1: run the draft agent once, for real, and read back what it
    /// did. The trial is the agent a save would produce (its instructions, its
    /// model, its tools, the project's documents), and a call that would leave
    /// Blazer is answered instead of made.
    async fn test_agent(&self, message: &str) -> anyhow::Result<String> {
        let Some(probe) = self.probe.as_ref() else {
            return Ok(blazer_core::tools::NOT_A_DESIGNER_TEXT.to_string());
        };
        if message.trim().is_empty() {
            anyhow::bail!("test_agent needs a message to answer");
        }
        let draft = self.current();
        let report = crate::agent_probe::run_probe(
            probe,
            &self.session_id,
            &draft,
            message,
        )
        .await?;
        Ok(report.as_tool_text())
    }
}
