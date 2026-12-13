//! One `ask_user` call: its questions, their options and each option's preview.
//!
//! These are wire types on purpose: the same question travels from the agent
//! loop to whichever screen is in front — the TUI in-process, the web over the
//! socket, a remote tab watching a TUI — and every surface reads the same
//! shape. The parse that accepts or refuses what the model wrote lives in
//! `blazer-core` (`tools::ask_user`); what is here is the data itself and the
//! limits that never change per surface.
//!
//! Previews (decision 10.3): an option may carry a drawing that helps the
//! person choose — `text` (a character mockup a terminal can paint) or `html`
//! (a small page the web shows inside an isolated frame). The client declares
//! at session start which kinds it can display and the tool description tells
//! the model which one to write, so tokens are not spent on an HTML the TUI
//! cannot paint. Previews are for single-answer questions only, like Claude
//! Code's `AskUserQuestion`.

use serde::{Deserialize, Serialize};

/// How many questions one `ask_user` call may ask at once. Claude Code's
/// `AskUserQuestion` stops at four; more than that is a form, not a question.
pub const MAX_ASK_QUESTIONS: usize = 4;

/// How many options one question may offer. Two to four: one option is no
/// question and a longer list is a menu the person should not read standing.
pub const MAX_ASK_OPTIONS: usize = 4;

/// The largest preview one option may carry. A preview is a drawing, not a
/// document; a model that ships a whole page has misunderstood the field.
pub const MAX_PREVIEW_CHARS: usize = 32_000;

/// The shape a preview comes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskPreviewKind {
    /// A character drawing (boxes, lines, dots) a terminal paints as it is.
    Text,
    /// A small HTML page the web shows inside an isolated frame.
    Html,
}

impl AskPreviewKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Html => "html",
        }
    }
}

/// What the model is told about previews, written for the kinds this surface
/// can actually paint.
///
/// The surface declares its kinds when the agent is built (`AgentConfig::
/// ask_previews`), so a terminal is never asked for an HTML page it cannot
/// paint and a web tab is offered the colours and type it can show. The rule of
/// use is Claude Code's, and the reason is the same: every preview is tokens,
/// and a yes/no question gains nothing from one.
pub fn preview_guidance(kinds: &[AskPreviewKind]) -> String {
    if kinds.is_empty() {
        return "This screen cannot show previews: never write the `preview` field of an option."
            .to_string();
    }
    let mut shapes = Vec::new();
    if kinds.contains(&AskPreviewKind::Text) {
        shapes.push(
            "`{\"type\": \"text\", \"content\": \"…\"}`: a character drawing (boxes, lines, dots) \
             painted exactly as written, in a fixed-width column beside the options",
        );
    }
    if kinds.contains(&AskPreviewKind::Html) {
        shapes.push(
            "`{\"type\": \"html\", \"content\": \"<div>…</div>\"}`: a small self-contained page \
             (no scripts, no network, no external images or fonts — they are blocked) shown in \
             an isolated frame, for real colours, type and spacing",
        );
    }
    format!(
        "An option may carry a `preview` so the person sees what it means before choosing, and \
         only on a question of one answer (`multiple: false`). Here it takes {}: {}. Use a \
         preview only when the choice is better seen than read — a layout mockup, a piece of \
         code, a diagram, a configuration — and never for a yes/no question or a matter of \
         taste: every preview costs tokens, and up to four options carrying one is the ceiling \
         of what helps.",
        if kinds.len() == 1 { "one shape" } else { "two shapes" },
        shapes.join("; or ")
    )
}

/// The `ask_user` arguments, as the model reads them.
///
/// The schema is written here rather than in `ToolType` because one field —
/// the shape of a preview — depends on the surface in front of the person: the
/// kinds it can paint become the `enum` of `preview.type`, and the rest of the
/// sentence about previews travels with the tool's description.
pub fn ask_user_parameters(kinds: &[AskPreviewKind]) -> serde_json::Value {
    let preview_kinds: Vec<&str> = if kinds.is_empty() {
        Vec::new()
    } else {
        kinds.iter().map(|kind| kind.as_str()).collect()
    };
    let mut preview = serde_json::json!({
        "type": "object",
        "description": "An optional drawing that explains this option: only on a question of one answer, only when the choice is better seen than read.",
        "properties": {
            "type": {
                "type": "string",
                "description": "The shape of the drawing. Write the one this screen can paint."
            },
            "content": {
                "type": "string",
                "description": "The drawing itself: a character mockup for `text`, a small self-contained page for `html` (no scripts, no network). At most 32000 characters."
            }
        },
        "required": ["type", "content"]
    });
    if !preview_kinds.is_empty() {
        preview["properties"]["type"]["enum"] = serde_json::json!(preview_kinds);
    }
    let option = serde_json::json!({
        "type": "object",
        "properties": {
            "label": {
                "type": "string",
                "description": "The option as the person reads it: one short line, no numbering."
            },
            "description": {
                "type": "string",
                "description": "One line saying what choosing it means."
            },
            "preview": preview
        },
        "required": ["label"]
    });
    let question = serde_json::json!({
        "type": "object",
        "properties": {
            "header": {
                "type": "string",
                "description": "A couple of words naming what this question is about («Diseño», «Branch»). Shown above it."
            },
            "question": {
                "type": "string",
                "description": "The question itself, in the person's language."
            },
            "options": {
                "type": "array",
                "items": option,
                "description": "Two to four answers to pick from. Do not include a generic 'other': the host always offers a typed answer."
            },
            "multiple": {
                "type": "boolean",
                "description": "True when several options may be ticked at once. A question of several answers cannot carry previews."
            }
        },
        "required": ["header", "question", "options"]
    });
    serde_json::json!({
        "type": "object",
        "properties": {
            "questions": {
                "type": "array",
                "items": question,
                "description": "One to four questions asked together: the person answers them all and you read every answer in one result. Use this shape when you need more than one thing decided — do not chain one call per question."
            },
            "question": {
                "type": "string",
                "description": "Deprecated: the text of a single question. Use `questions` instead; this shape has no headers, descriptions or previews."
            },
            "options": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Deprecated with `question`: plain labels for the single question. Do not include a generic 'other' option; the host already provides typed input."
            },
            "allow_freeform": {
                "type": "boolean",
                "description": "Deprecated compatibility flag. The host already provides typed input by default."
            }
        },
        "anyOf": [{ "required": ["questions"] }, { "required": ["question"] }]
    })
}

/// The drawing an option carries to explain itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskPreview {
    #[serde(rename = "type")]
    pub kind: AskPreviewKind,
    pub content: String,
}

/// One of a question's answers to pick from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<AskPreview>,
}

/// One question of an `ask_user` call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskQuestion {
    /// Short header shown above the question (a couple of words).
    #[serde(default)]
    pub header: String,
    pub question: String,
    pub options: Vec<AskOption>,
    /// True when the person may tick several options, not just one.
    #[serde(default)]
    pub multiple: bool,
}

impl AskQuestion {
    /// The option labels, the shape the single-question legacy callers read.
    pub fn labels(&self) -> Vec<String> {
        self.options.iter().map(|option| option.label.clone()).collect()
    }
}

/// Where one question sits in a call that asked several: «2 de 3». The
/// surfaces say it above the question, so the person knows how much is left
/// and does not look for a way to skip ahead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskPosition {
    /// Zero-based index into the call's questions.
    pub index: usize,
    /// How many questions the call asked, 1 to [`MAX_ASK_QUESTIONS`].
    pub total: usize,
}

impl AskPosition {
    /// The one-based number shown to the person.
    pub fn number(&self) -> usize {
        self.index + 1
    }
}

/// The answer to one question of the call. The host sends one per question,
/// together: the person answers everything and the model hears it all at once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskAnswer {
    /// Which question of the call this answers (index into its questions).
    #[serde(default)]
    pub question: usize,
    /// The chosen options, zero-based. Empty for a typed answer.
    #[serde(default)]
    pub selected: Vec<usize>,
    /// The answer text: the chosen labels, or what the person typed.
    #[serde(default)]
    pub text: String,
}
