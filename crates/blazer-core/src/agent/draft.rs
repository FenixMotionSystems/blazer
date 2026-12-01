//! The agent draft the designer fills, kept on the server.
//!
//! Before DA2 the draft lived in the browser: the panel sent the whole thing
//! with every message, the server glued it to the end of the designer's system
//! prompt, and a reload lost it. That had two costs. The prompt changed every
//! time a field did, so the model server re-read the whole conversation behind
//! it (P2); and the designer could not read its own draft back, so
//! `get_agent_draft` answered "I say so above" (P7).
//!
//! Here the draft is a file next to the designer session, the tool that changes
//! it runs on the server, and the prompt stays fixed for the whole conversation.
//! What the person sees is the same JSON, sent to the panel as an
//! `agent_draft` frame whenever it changes.
//!
//! This module is the storage and the patch rules; the validation of what a
//! patch says (a tool that does not exist, a model with no provider) lives in
//! the server, next to the catalogues it must ask.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// The fields of an agent the designer can write, in the order the form shows
/// them. Anything else in a patch is refused by name rather than dropped in
/// silence: a model that writes `knowledge` must be told the field is gone, not
/// believe it was saved.
///
/// `max_steps` joined in DA3, with the lot that applies it: an agent with a step
/// ceiling is a thing the agent loop now honours (`builder.max_iterations`), so
/// the designer may set it. `mcp`, permissions and temperature still exist in a
/// saved agent and are still not editable here: nothing applies them from this
/// form, and a field nobody applies is what this design retires (P12).
pub const FIELDS: [&str; 7] = [
    "name",
    "description",
    "instructions",
    "recommended_model",
    "tools_blocked",
    "conversation_starters",
    "max_steps",
];

/// One draft, as the panel and the designer both see it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    /// `None` until the designer or the person names it.
    pub name: Option<String>,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub recommended_model: Option<String>,
    pub tools_blocked: Vec<String>,
    pub conversation_starters: Vec<String>,
    /// The most tool calls one message of this agent may take. `None` = the
    /// profile's own ceiling, which is what every agent had before DA3.
    pub max_steps: Option<usize>,
    /// Fields the person edited by hand since the designer last looked. The
    /// next turn tells the designer about them at the END of the user message,
    /// never in the system prompt (that would break the cache, which is the
    /// whole point of moving the draft here).
    pub manual_changes: Vec<String>,
}

impl Draft {
    /// The JSON the panel receives and the model reads back: exactly the fields
    /// above, with absent ones left out so an empty draft is `{}` and not six
    /// nulls the model has to reason about.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        if let Some(value) = &self.name {
            map.insert("name".into(), Value::String(value.clone()));
        }
        if let Some(value) = &self.description {
            map.insert("description".into(), Value::String(value.clone()));
        }
        if let Some(value) = &self.instructions {
            map.insert("instructions".into(), Value::String(value.clone()));
        }
        if let Some(value) = &self.recommended_model {
            map.insert("recommended_model".into(), Value::String(value.clone()));
        }
        if !self.tools_blocked.is_empty() {
            map.insert(
                "tools_blocked".into(),
                Value::Array(self.tools_blocked.iter().cloned().map(Value::String).collect()),
            );
        }
        if !self.conversation_starters.is_empty() {
            map.insert(
                "conversation_starters".into(),
                Value::Array(
                    self.conversation_starters
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        if let Some(steps) = self.max_steps {
            map.insert("max_steps".into(), Value::from(steps as u64));
        }
        Value::Object(map)
    }

    /// Read back what was stored. Unknown keys are ignored here and were
    /// refused when the patch arrived, so a file written by a newer build
    /// still opens.
    pub fn from_json(value: &Value) -> Self {
        let string = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let list = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|item| !item.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            name: string("name"),
            description: string("description"),
            instructions: string("instructions"),
            recommended_model: string("recommended_model"),
            tools_blocked: list("tools_blocked"),
            conversation_starters: list("conversation_starters"),
            max_steps: value
                .get("max_steps")
                .and_then(Value::as_u64)
                .filter(|steps| *steps > 0)
                .map(|steps| steps as usize),
            manual_changes: list("manual_changes"),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.description.is_none()
            && self.instructions.is_none()
            && self.recommended_model.is_none()
            && self.tools_blocked.is_empty()
            && self.conversation_starters.is_empty()
            && self.max_steps.is_none()
    }
}

/// Apply the arguments of one `update_agent_draft` call.
///
/// Only the fields named are touched, which is what lets the designer change
/// one thing per call and not restate the agent. The return value is what
/// changed, field by field, so the caller can tell the model and the panel
/// without diffing two JSON blobs; an empty result means the call changed
/// nothing and the model is told so instead of being congratulated.
///
/// `Ok` carries the changed fields; `Err` is the list of problems with the
/// patch itself (an unknown field, a value of the wrong type) — things that are
/// wrong whatever the server's catalogues say.
pub fn apply_patch(draft: &mut Draft, args: &Value) -> Result<Vec<&'static str>, Vec<String>> {
    let Some(object) = args.as_object() else {
        return Err(vec!["update_agent_draft needs an object of fields".into()]);
    };
    let mut problems = Vec::new();
    for key in object.keys() {
        // `knowledge` and `mcp` are the two fields this design retires. A model
        // that still sends them gets told they are gone instead of believing
        // it wrote them.
        if !FIELDS.contains(&key.as_str()) {
            let hint = match key.as_str() {
                "knowledge" => {
                    "the project's documents belong to the project; there is no per-agent list"
                }
                "mcp" => "MCP servers are not part of an agent",
                "system_prompt" => "the field is called `instructions`",
                "max_iterations" | "steps" => "the field is called `max_steps`",
                _ => "it is not a field of an agent",
            };
            problems.push(format!("`{key}` was not saved: {hint}"));
        }
    }

    let mut changed = Vec::new();
    // A string field: present and a string replaces what was there; an explicit
    // empty string clears it, which is how the designer takes something back.
    let mut take_string = |key: &'static str, slot: &mut Option<String>| {
        let Some(value) = object.get(key) else {
            return;
        };
        // `null` is what the «Configurar» form sends for a field it has emptied,
        // and a model that wants to take something back sends an empty string:
        // both mean "this field has no value now".
        if value.is_null() {
            *slot = None;
            changed.push(key);
            return;
        }
        match value.as_str() {
            Some(text) if text.trim().is_empty() => {
                *slot = None;
                changed.push(key);
            }
            Some(text) => {
                *slot = Some(text.trim().to_string());
                changed.push(key);
            }
            None => problems.push(format!("`{key}` was not saved: it needs text")),
        }
    };
    take_string("name", &mut draft.name);
    take_string("description", &mut draft.description);
    take_string("instructions", &mut draft.instructions);
    take_string("recommended_model", &mut draft.recommended_model);

    let mut take_list = |key: &'static str, slot: &mut Vec<String>| {
        let Some(value) = object.get(key) else {
            return;
        };
        match value.as_array() {
            Some(items) => {
                *slot = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect();
                changed.push(key);
            }
            None => problems.push(format!("`{key}` was not saved: it needs a list of text")),
        }
    };
    take_list("tools_blocked", &mut draft.tools_blocked);
    take_list("conversation_starters", &mut draft.conversation_starters);

    // A whole number of steps. Zero or `null` means "no ceiling of its own", the
    // same value an agent that never set one has; a negative or fractional
    // number is refused instead of rounded, because a step cap the model did not
    // ask for is a bug that only shows up as a turn stopping early.
    if let Some(value) = object.get("max_steps") {
        if value.is_null() {
            draft.max_steps = None;
            changed.push("max_steps");
        } else {
            match value.as_u64() {
                Some(steps) => {
                    draft.max_steps = if steps == 0 {
                        None
                    } else {
                        Some(steps as usize)
                    };
                    changed.push("max_steps");
                }
                None => problems.push(
                    "`max_steps` was not saved: it needs a whole number of steps (0 or null = no \
                     ceiling of its own)"
                        .to_string(),
                ),
            }
        }
    }

    if problems.is_empty() {
        Ok(changed)
    } else {
        Err(problems)
    }
}

/// [`apply_patch`], all-or-nothing: a patch with a problem in it changes
/// nothing at all.
///
/// Half a patch is worse than none. The designer sends the fields it is sure
/// about next to one it is not — `name` beside an invented `knowledge` — and
/// applying the first while refusing the second leaves the draft in a state
/// neither the model nor the person believes in, and the model reads "refused"
/// and re-sends the same call over a draft that has already moved.
pub fn apply_patch_checked(draft: &mut Draft, args: &Value) -> Result<Vec<&'static str>, Vec<String>> {
    let mut candidate = draft.clone();
    match apply_patch(&mut candidate, args) {
        Ok(changed) => {
            *draft = candidate;
            Ok(changed)
        }
        Err(problems) => Err(problems),
    }
}

/// The line the designer reads at the very END of the next person message after
/// a hand edit in the «Configurar» form.
///
/// It goes there and nowhere else: a note in the system prompt would change it
/// and throw away the model server's cache, which is the whole reason the draft
/// left the prompt (P2). `None` when the person changed nothing.
pub fn manual_note(draft: &Draft) -> Option<String> {
    let mut fields: Vec<String> = draft
        .manual_changes
        .iter()
        .map(|field| field.trim().to_string())
        .filter(|field| !field.is_empty())
        .collect();
    if fields.is_empty() {
        return None;
    }
    // The form's order, not the alphabet's: the note reads like the panel the
    // person just used.
    fields.sort_by_key(|field| {
        FIELDS
            .iter()
            .position(|known| known == field)
            .unwrap_or(FIELDS.len())
    });
    fields.dedup();
    Some(format!(
        "The person edited these fields by hand in the «Configure» form since your last turn: {}. \
         Read the draft again with `get_agent_draft` before writing over them.",
        fields.join(", ")
    ))
}

/// The user message as the designer receives it: the person's words, then the
/// hand-edit note when there is one.
///
/// A helper and not three lines inline because it is the one place that decides
/// where the note goes, and the answer is the user message: put in the system
/// prompt it would change it, and the model server would re-read the whole
/// conversation from there (P2).
pub fn with_manual_note(content: &str, note: Option<&str>) -> String {
    match note.map(str::trim).filter(|note| !note.is_empty()) {
        Some(note) => format!("{}\n\n{note}", content.trim_end()),
        None => content.to_string(),
    }
}

/// Where one designer session's draft lives: a file beside the session, so it
/// is deleted with it and a reload of the panel reads the same copy back.
pub fn draft_path(sessions_dir: &Path, session_id: &str) -> PathBuf {
    crate::session_state_dir(sessions_dir, session_id).join("agent_draft.json")
}

/// Read the draft stored for a session. A session with none is an empty draft,
/// not an error: the first message of a designer chat arrives before anything
/// has been written.
pub fn load(sessions_dir: &Path, session_id: &str) -> Draft {
    let path = draft_path(sessions_dir, session_id);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Draft::default();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => Draft::from_json(&value),
        // A half-written file (the server died mid-save) must not take the
        // designer down with it: the draft is the cheapest thing to lose.
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "unreadable agent draft ignored");
            Draft::default()
        }
    }
}

/// Write it back. Same shape as every other file a session keeps.
pub fn save(sessions_dir: &Path, session_id: &str, draft: &Draft) -> anyhow::Result<()> {
    let path = draft_path(sessions_dir, session_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut json = draft.to_json();
    if !draft.manual_changes.is_empty() {
        if let Some(object) = json.as_object_mut() {
            object.insert(
                "manual_changes".into(),
                Value::Array(
                    draft
                        .manual_changes
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
    }
    let text = serde_json::to_string_pretty(&json)?;
    // Written beside the target and renamed: a reader either sees the old
    // draft or the new one, never half of either.
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, &path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "blazer-draft-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// DA2, task 1. The draft used to live in the browser and be thrown away
    /// with the tab: reloading the page lost the conversation and the agent
    /// with it (P17). Now it is a file beside the session, and a second read
    /// gives back exactly what was written.
    #[test]
    fn a_saved_draft_comes_back_whole() {
        let dir = temp_dir("roundtrip");
        let mut draft = Draft::default();
        apply_patch(
            &mut draft,
            &json!({
                "name": "Traductor",
                "description": "Traduce notas al inglés.",
                "instructions": "Traduces notas breves al inglés.",
                "recommended_model": "inkling",
                "tools_blocked": ["mail_write"],
                "conversation_starters": ["Traduce esto"],
            }),
        )
        .expect("a well-formed patch");
        save(&dir, "s1", &draft).unwrap();

        let back = load(&dir, "s1");
        assert_eq!(back, draft);
        assert_eq!(back.name.as_deref(), Some("Traductor"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A session whose draft was never written reads as an empty draft, not as
    /// an error: the designer's first turn arrives before there is anything.
    #[test]
    fn a_session_without_a_draft_reads_as_an_empty_one() {
        let dir = temp_dir("missing");
        let draft = load(&dir, "never-written");
        assert!(draft.is_empty(), "{draft:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only the fields named change: that is what lets the designer fix one
    /// thing without restating the agent, and it is why the tool's own schema
    /// has every field optional.
    #[test]
    fn a_patch_touches_only_what_it_names() {
        let mut draft = Draft::default();
        apply_patch(&mut draft, &json!({ "name": "Investigador" })).unwrap();
        apply_patch(&mut draft, &json!({ "description": "Busca y cita." })).unwrap();
        assert_eq!(draft.name.as_deref(), Some("Investigador"));
        assert_eq!(draft.description.as_deref(), Some("Busca y cita."));
        apply_patch(&mut draft, &json!({ "name": "" })).unwrap();
        assert_eq!(draft.name, None, "an empty string takes a field back");
        assert_eq!(
            draft.description.as_deref(),
            Some("Busca y cita."),
            "clearing one field must not clear the neighbours"
        );
    }

    /// The form sends `null` for the fields it has emptied; that is a clear, not
    /// a wrong type. Without this the panel's own save came back as a problem
    /// every time somebody erased the recommended model.
    #[test]
    fn a_null_from_the_form_clears_a_field() {
        let mut draft = Draft::default();
        apply_patch(&mut draft, &json!({ "recommended_model": "inkling" })).unwrap();
        assert_eq!(draft.recommended_model.as_deref(), Some("inkling"));
        let changed = apply_patch(&mut draft, &json!({ "recommended_model": null })).unwrap();
        assert_eq!(draft.recommended_model, None);
        assert_eq!(changed, vec!["recommended_model"]);
    }

    /// A field that is not an agent's is refused by name, with where it went.
    /// Answering `{"ok":true}` taught the model that an invented field worked,
    /// and it kept writing `knowledge` lists nobody read (P7, P21).
    #[test]
    fn a_field_that_is_not_an_agents_is_refused_with_where_it_went() {
        let mut draft = Draft::default();
        let problems = apply_patch_checked(
            &mut draft,
            &json!({ "name": "X", "knowledge": ["tarifas.md"], "mcp": ["fs"] }),
        )
        .expect_err("unknown fields are not a success");
        let text = problems.join(" ");
        assert!(text.contains("`knowledge`"), "{text}");
        assert!(text.contains("belong to the project"), "{text}");
        assert!(text.contains("`mcp`"), "{text}");
        assert!(draft.is_empty(), "a refused patch writes nothing");
    }

    /// A call that changes nothing says so instead of answering success: the
    /// old tool answered `{"ok":true}` to `{}` and the model called it again
    /// every couple of seconds.
    #[test]
    fn a_patch_with_no_fields_changes_nothing() {
        let mut draft = Draft::default();
        let changed = apply_patch(&mut draft, &json!({})).expect("an empty object is well-formed");
        assert!(changed.is_empty(), "{changed:?}");
    }

    /// What the panel receives carries the fields of the form, and does not
    /// invent `null`s for the ones that are not set: an empty draft is `{}`.
    #[test]
    fn the_json_the_panel_receives_holds_only_what_is_set() {
        let draft = Draft::default();
        assert_eq!(draft.to_json(), json!({}));
        let mut draft = Draft::default();
        apply_patch(
            &mut draft,
            &json!({ "name": "Redactor", "tools_blocked": ["mail_write"] }),
        )
        .unwrap();
        assert_eq!(
            draft.to_json(),
            json!({ "name": "Redactor", "tools_blocked": ["mail_write"] })
        );
    }

    /// A draft saved by an older build with fields this one retired still
    /// opens: losing the file is worse than ignoring a key.
    #[test]
    fn an_older_draft_file_with_retired_fields_still_opens() {
        let dir = temp_dir("legacy");
        let path = draft_path(&dir, "s1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"name":"Viejo","knowledge":["a.md"],"mcp":[],"system_prompt":"viejo"}"#,
        )
        .unwrap();
        let draft = load(&dir, "s1");
        assert_eq!(draft.name.as_deref(), Some("Viejo"));
        assert!(draft.instructions.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DA2, task 5. The note goes in the person's message, at the end, and the
    /// system prompt stays the same string it was on the first turn.
    #[test]
    fn the_hand_edit_note_rides_in_the_user_message_not_the_prompt() {
        let note = "The person edited these fields by hand: name.";
        let message = with_manual_note("Renómbralo, por favor.", Some(note));
        assert_eq!(message, format!("Renómbralo, por favor.\n\n{note}"));
        assert_eq!(
            with_manual_note("Renómbralo.", None),
            "Renómbralo.",
            "no note, no empty paragraph"
        );
        assert_eq!(
            with_manual_note("Renómbralo.", Some("   ")),
            "Renómbralo.",
            "a blank note is not a note"
        );
        assert!(
            !crate::agent::designer::system_prompt().contains("edited these fields by hand"),
            "the prompt must not carry the note"
        );
    }

    /// DA2, task 5. What the person types in the «Configurar» form travels to
    /// the designer as a note, and it travels in the person's own message: the
    /// system prompt is the same string it was on the first turn, or the model
    /// server re-reads the whole conversation (P2).
    #[test]
    fn a_hand_edit_becomes_a_note_naming_the_fields() {
        let mut draft = Draft::default();
        assert_eq!(manual_note(&draft), None, "nothing edited, nothing to say");
        draft.manual_changes = vec!["instructions".into(), "name".into(), "name".into()];
        let note = manual_note(&draft).expect("a note");
        assert!(note.contains("name, instructions"), "{note}");
        assert!(note.contains("get_agent_draft"), "{note}");
        assert!(
            !note.contains("name, name"),
            "one mention per field: {note}"
        );
    }
}
