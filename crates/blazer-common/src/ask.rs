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
