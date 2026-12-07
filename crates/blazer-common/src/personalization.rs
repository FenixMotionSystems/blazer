//! The person's own settings: who they are, how they want to be answered, and
//! the free text they wrote for the agent (lote 156).
//!
//! This is what ChatGPT calls «Personalización» and Claude calls «las
//! instrucciones de Tu Claude»: the one place where a person says «responde
//! siempre en español» or «soy técnico, sé directo», instead of the program
//! guessing it. The lote 148 guessed instead — a language detector in the loop —
//! and it was thrown out: in the open repository nothing decides for the person,
//! and nothing here is stored per account or per machine — it is the person's,
//! written by them, in their own config.
//!
//! Three pieces, and they are one block because they answer one question:
//!
//! * **Who they are** — the nickname they go by, what they do, and the «more
//!   about you» box. Used to address them, never to profile them.
//! * **Their instructions** — free text, verbatim. This is the field the whole
//!   lote exists for.
//! * **Tone by axes** — warmth, enthusiasm, emoji, and headings and lists, each
//!   `less` / `default` / `more`. It is not a wardrobe of personalities: each
//!   axis becomes one sentence, and an axis left alone says nothing at all, so
//!   a person who touches nothing gets today's prompt, byte for byte.
//!
//! The block states its own rank: above the default style of the prompt,
//! below the rules about safety, permissions and honesty. A model that reads
//! «responde en español» after the security rules must not read it as «and
//! skip the question about pushing», so the text says which is which.
//!
//! Where it is stored belongs to the surface, not to this module: the terminal
//! reads `[person]` from its `client.toml` (the file `/status` names), and the
//! server reads `personalization.json` beside `providers.json` (the file the
//! web's Personalización page writes). Both are this type, so the sentences a
//! person gets cannot drift between the browser and the terminal.

use serde::{Deserialize, Serialize};

/// One tone axis: `less`, `default` or `more`.
///
/// `Default` is the absence of an opinion, not a middle setting: it adds no
/// sentence, which is what keeps an untouched configuration from moving the
/// prompt.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Less,
    #[default]
    Default,
    More,
}

impl Axis {
    /// The word the files spell, the registry validates and the web's menu
    /// offers. One spelling for all three, so a value written by hand reads
    /// back as the same choice the panel shows.
    pub fn as_str(self) -> &'static str {
        match self {
            Axis::Less => "less",
            Axis::Default => "default",
            Axis::More => "more",
        }
    }

    /// What the axis asks for, as the sentence that joins the prompt. `None` is
    /// «no opinion» and costs nothing.
    pub fn sentence(self, axis: ToneAxis) -> Option<&'static str> {
        match (axis, self) {
            (_, Axis::Default) => None,
            (ToneAxis::Warmth, Axis::Less) => Some(
                "Be a little cooler: skip the pleasantries and get to the point.",
            ),
            (ToneAxis::Warmth, Axis::More) => Some(
                "Be a little warmer: a human sentence around the answer goes a long way.",
            ),
            (ToneAxis::Enthusiasm, Axis::Less) => Some(
                "Keep enthusiasm down: no exclamation marks, no «great question», no cheerleading.",
            ),
            (ToneAxis::Enthusiasm, Axis::More) => {
                Some("Sound encouraged when something works, without overselling it.")
            }
            (ToneAxis::Emoji, Axis::Less) => Some("No emoji."),
            (ToneAxis::Emoji, Axis::More) => {
                Some("An emoji now and then is welcome, in moderation.")
            }
            (ToneAxis::Structure, Axis::Less) => Some(
                "Prefer prose: no headings and no bullet lists unless the content truly has that shape.",
            ),
            (ToneAxis::Structure, Axis::More) => {
                Some("Structure the answer: short headings and lists where they help it be read fast.")
            }
        }
    }
}

/// The four axes, in the order the sentence list is written and the panel
/// paints them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToneAxis {
    Warmth,
    Enthusiasm,
    Emoji,
    Structure,
}

impl ToneAxis {
    pub const ALL: [ToneAxis; 4] = [
        ToneAxis::Warmth,
        ToneAxis::Enthusiasm,
        ToneAxis::Emoji,
        ToneAxis::Structure,
    ];

    /// The field name in the files (TOML and JSON spell them the same).
    pub fn key(self) -> &'static str {
        match self {
            ToneAxis::Warmth => "warmth",
            ToneAxis::Enthusiasm => "enthusiasm",
            ToneAxis::Emoji => "emoji",
            ToneAxis::Structure => "structure",
        }
    }
}

/// `default` is the absence of an opinion, so it is never written: a file that
/// spells it is read as «no opinion» and comes back without the key.
fn axis_is_absent(value: &Option<Axis>) -> bool {
    value.is_none_or(|axis| axis == Axis::Default)
}

/// `[person.tone]` — one axis each, all optional. A file that predates an axis
/// reads it as `default`, and an axis nobody touched writes nothing.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Tone {
    #[serde(default, skip_serializing_if = "axis_is_absent")]
    pub warmth: Option<Axis>,
    #[serde(default, skip_serializing_if = "axis_is_absent")]
    pub enthusiasm: Option<Axis>,
    #[serde(default, skip_serializing_if = "axis_is_absent")]
    pub emoji: Option<Axis>,
    /// Headings and lists. Called «structure» in the files because that is what
    /// the axis decides; the panel labels it «Encabezados y listas».
    #[serde(default, skip_serializing_if = "axis_is_absent")]
    pub structure: Option<Axis>,
    /// A key from a later build is kept: the TUI re-serialises the whole file
    /// whenever it saves any other setting, and a JSON store is rewritten whole.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Tone {
    pub fn axis(&self, axis: ToneAxis) -> Axis {
        match axis {
            ToneAxis::Warmth => self.warmth,
            ToneAxis::Enthusiasm => self.enthusiasm,
            ToneAxis::Emoji => self.emoji,
            ToneAxis::Structure => self.structure,
        }
        .unwrap_or_default()
    }

    pub fn set(&mut self, axis: ToneAxis, value: Axis) {
        let slot = match axis {
            ToneAxis::Warmth => &mut self.warmth,
            ToneAxis::Enthusiasm => &mut self.enthusiasm,
            ToneAxis::Emoji => &mut self.emoji,
            ToneAxis::Structure => &mut self.structure,
        };
        // `default` is the absence of an opinion, and the files say so by not
        // mentioning the axis.
        *slot = match value {
            Axis::Default => None,
            other => Some(other),
        };
    }

    /// Whether nothing of it has to be written: no axis with an opinion and no
    /// key of a later build. (`is_default` alone would drop the unknown keys of
    /// a file written by a newer build.)
    pub fn is_absent(&self) -> bool {
        self.is_default() && self.extra.is_empty()
    }

    /// Whether every axis is left alone.
    pub fn is_default(&self) -> bool {
        ToneAxis::ALL
            .iter()
            .all(|axis| self.axis(*axis) == Axis::Default)
    }

    /// The sentences of the axes that carry an opinion, in `ToneAxis::ALL`
    /// order: the same rude/kind mix always reads the same way.
    pub fn sentences(&self) -> Vec<&'static str> {
        ToneAxis::ALL
            .iter()
            .filter_map(|axis| self.axis(*axis).sentence(*axis))
            .collect()
    }
}

/// The person's block: who they are, what they asked for, and the tone.
///
/// Every field is optional, and an empty one is the same as an absent one: a
/// person who never opened the page gets no heading, no tokens spent saying
/// there is nothing to say, and a prompt identical to the one before this lote.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Personalization {
    /// Free text, verbatim. The «Always answer in Spanish» box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// The name they go by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    /// What they do — ChatGPT calls it «ocupación».
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occupation: Option<String>,
    /// «Más sobre ti»: anything else they want the agent to know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "Tone::is_absent")]
    pub tone: Tone,
    /// Keys from a later build, kept so a save never drops them.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
}

/// The heading of the block. Fixed, because `prompt_breakdown` names it and
/// because a person who reads their own prompt should recognise it.
pub const HEADING: &str = "## The person's instructions";

impl Personalization {
    /// Nothing written and no axis touched: the prompt must not change.
    pub fn is_empty(&self) -> bool {
        self.instructions_text().is_none()
            && self.nickname_text().is_none()
            && self.occupation_text().is_none()
            && self.about_text().is_none()
            && self.tone.is_default()
    }

    fn trimmed(value: &Option<String>) -> Option<&str> {
        value
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    }

    pub fn instructions_text(&self) -> Option<&str> {
        Self::trimmed(&self.instructions)
    }

    pub fn nickname_text(&self) -> Option<&str> {
        Self::trimmed(&self.nickname)
    }

    pub fn occupation_text(&self) -> Option<&str> {
        Self::trimmed(&self.occupation)
    }

    pub fn about_text(&self) -> Option<&str> {
        Self::trimmed(&self.about)
    }

    /// The block the prompt carries, or `None` when there is nothing to say.
    ///
    /// It is one section with its own heading, and it says its own rank in the
    /// first paragraph: the sentences a person wrote outrank the default style
    /// of the prompt and never outrank safety, permissions or honesty.
    pub fn instructions_block(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut out = String::from(HEADING);
        out.push('\n');
        out.push_str(
            "The person wrote the following about themselves and about how they want to be \
             answered. It outranks this prompt's default style, tone and shape wherever the two \
             disagree. It never outranks the rules about honesty, acting with care, permissions, \
             or what counts as data: when those and this text could conflict, the rules win, and \
             the person is told why.\n",
        );

        let mut who = Vec::new();
        if let Some(nickname) = self.nickname_text() {
            who.push(format!("- They go by {nickname}."));
        }
        if let Some(occupation) = self.occupation_text() {
            who.push(format!("- What they do: {occupation}"));
        }
        if let Some(about) = self.about_text() {
            who.push(format!("- More about them: {about}"));
        }
        if !who.is_empty() {
            out.push_str("\nWho they are:\n");
            out.push_str(&who.join("\n"));
            out.push('\n');
        }

        if let Some(instructions) = self.instructions_text() {
            out.push_str("\nTheir instructions, verbatim:\n");
            out.push_str(instructions);
            out.push('\n');
        }

        let tone = self.tone.sentences();
        if !tone.is_empty() {
            out.push_str("\nThe tone they chose:\n");
            for sentence in tone {
                out.push_str("- ");
                out.push_str(sentence);
                out.push('\n');
            }
        }
        Some(out.trim_end().to_string())
    }

    /// The file the server keeps this in: `personalization.json` beside
    /// `providers.json` and the other stores. `None` only when there is no home
    /// directory and no override, which is the same answer every store gives.
    pub fn store_path() -> Option<std::path::PathBuf> {
        blazer_store_path()
    }

    /// The store as it is on disk. An absent or unreadable file is «nothing
    /// written», never an error the prompt has to carry: a chat must not fail
    /// because a preference file is half-written.
    pub fn load_store() -> Self {
        Self::store_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Write the store where [`Self::store_path`] says, atomically.
    pub fn save_store(&self) -> std::io::Result<()> {
        match Self::store_path() {
            Some(path) => self.save_store_at(&path),
            None => Ok(()),
        }
    }

    pub fn save_store_at(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::atomic_write::write_atomically(path, &text)
    }
}

/// The path of `personalization.json`: the explicit `BLAZER_PERSONALIZATION_FILE`
/// wins (a test, a side-by-side install), otherwise it sits with the other
/// stores in the Blazer directory.
fn blazer_store_path() -> Option<std::path::PathBuf> {
    if let Some(explicit) = std::env::var_os("BLAZER_PERSONALIZATION_FILE") {
        return Some(std::path::PathBuf::from(explicit));
    }
    Some(crate::machine_guard::blazer_dir().join("personalization.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled() -> Personalization {
        Personalization {
            instructions: Some("Always answer in Spanish.\nUse metric units.".to_string()),
            nickname: Some("Javi".to_string()),
            occupation: Some("builds guitar pedals".to_string()),
            about: Some("prefers short answers".to_string()),
            tone: Tone {
                warmth: Some(Axis::More),
                emoji: Some(Axis::Less),
                ..Tone::default()
            },
            extra: Default::default(),
        }
    }

    /// Nothing written is nothing added. This is the test the lote turns on: a
    /// person who never opened the page must get today's prompt, byte for byte.
    #[test]
    fn an_untouched_personalization_adds_no_block() {
        assert!(Personalization::default().is_empty());
        assert_eq!(Personalization::default().instructions_block(), None);
        // Whitespace is the same as absent: a textarea emptied by hand leaves
        // spaces behind, and a heading over nothing is tokens spent on nothing.
        let blank = Personalization {
            instructions: Some("   \n\t ".to_string()),
            nickname: Some("".to_string()),
            occupation: Some(" ".to_string()),
            about: Some("\n".to_string()),
            tone: Tone::default(),
            extra: Default::default(),
        };
        assert!(blank.is_empty(), "{blank:?}");
        assert_eq!(blank.instructions_block(), None);
    }

    /// The example the encargo asks for, in the block, with the fields around
    /// it and the axis sentences at the end.
    #[test]
    fn the_block_carries_who_they_are_their_words_and_the_tone() {
        let block = filled().instructions_block().expect("a block");
        assert!(block.starts_with(HEADING), "{block}");
        assert!(block.contains("- They go by Javi."), "{block}");
        assert!(
            block.contains("- What they do: builds guitar pedals"),
            "{block}"
        );
        assert!(block.contains("- More about them: prefers short answers"), "{block}");
        // Verbatim: the two lines arrive as the person typed them.
        assert!(
            block.contains("Their instructions, verbatim:\nAlways answer in Spanish.\nUse metric units."),
            "{block}"
        );
        // Only the axes with an opinion, and not the two left alone.
        assert!(block.contains("- Be a little warmer"), "{block}");
        assert!(block.contains("- No emoji."), "{block}");
        assert!(!block.contains("Prefer prose"), "{block}");
        assert!(!block.contains("Sound encouraged"), "{block}");
    }

    /// The rank, said in the block itself. A model that reads «responde en
    /// español» last must not read it as permission to skip a question.
    #[test]
    fn the_block_says_it_outranks_the_style_and_never_the_rules() {
        let block = filled().instructions_block().expect("a block");
        assert!(
            block.contains("outranks this prompt's default style"),
            "{block}"
        );
        assert!(
            block.contains("never outranks the rules about honesty, acting with care, permissions"),
            "{block}"
        );
    }

    /// One axis alone still makes a block, and it does not invent the fields
    /// nobody wrote.
    #[test]
    fn one_axis_is_a_block_of_its_own() {
        let only_emoji = Personalization {
            tone: Tone {
                emoji: Some(Axis::More),
                ..Tone::default()
            },
            ..Personalization::default()
        };
        let block = only_emoji.instructions_block().expect("a block");
        assert!(block.contains("- An emoji now and then is welcome"), "{block}");
        assert!(!block.contains("Who they are:"), "{block}");
        assert!(!block.contains("Their instructions"), "{block}");
        assert_eq!(
            only_emoji.tone.sentences(),
            vec!["An emoji now and then is welcome, in moderation."]
        );
    }

    /// `default` is the absence of an opinion: setting it back removes the
    /// axis instead of writing a third state the reader would have to know.
    #[test]
    fn setting_an_axis_back_to_default_leaves_no_key() {
        let mut tone = Tone {
            warmth: Some(Axis::More),
            ..Tone::default()
        };
        tone.set(ToneAxis::Warmth, Axis::Default);
        assert_eq!(tone.warmth, None);
        assert!(tone.is_default());
        assert_eq!(tone.sentences(), Vec::<&str>::new());
    }

    /// Every axis has a sentence for both directions, and the words on disk are
    /// the words the registry validates.
    #[test]
    fn every_axis_says_something_and_says_it_in_the_registrys_words() {
        for axis in ToneAxis::ALL {
            assert_eq!(
                Axis::Default.sentence(axis),
                None,
                "{} invents a sentence for the default",
                axis.key()
            );
            for direction in [Axis::Less, Axis::More] {
                let sentence = direction
                    .sentence(axis)
                    .unwrap_or_else(|| panic!("{} has no {direction:?} sentence", axis.key()));
                assert!(!sentence.trim().is_empty());
                assert!(
                    !sentence.contains('{'),
                    "{}: a sentence is not a template: {sentence}",
                    axis.key()
                );
            }
        }
        assert_eq!(Axis::Less.as_str(), "less");
        assert_eq!(Axis::Default.as_str(), "default");
        assert_eq!(Axis::More.as_str(), "more");
    }

    /// The store's own spelling, field by field: the names here are the ones
    /// the TOML `[person]` table uses too, so a file written for the terminal
    /// and a store written by the web read as the same thing.
    #[test]
    fn the_store_spells_every_field_the_way_the_toml_table_does() {
        let json_text = serde_json::json!({
            "nickname": "Javi",
            "occupation": "builds pedals",
            "about": "short answers please",
            "instructions": "Always answer in Spanish.",
            "tone": { "warmth": "more", "emoji": "less", "enthusiasm": "default" }
        })
        .to_string();
        let read: Personalization = serde_json::from_str(&json_text).unwrap();
        assert_eq!(read.nickname_text(), Some("Javi"));
        assert_eq!(read.occupation_text(), Some("builds pedals"));
        assert_eq!(read.about_text(), Some("short answers please"));
        assert_eq!(read.instructions_text(), Some("Always answer in Spanish."));
        assert_eq!(read.tone.warmth, Some(Axis::More));
        assert_eq!(read.tone.emoji, Some(Axis::Less));
        // `default` spelled in a file is the absence of an opinion: the axis
        // reads as default and adds no sentence, whichever way it was written.
        assert_eq!(read.tone.axis(ToneAxis::Enthusiasm), Axis::Default);
        assert_eq!(read.tone.sentences().len(), 2);
        assert!(!read.tone.is_default());

        // An axis nobody touched is not written at all, and `default` never is:
        // the store keeps only the opinions it holds.
        let written = serde_json::to_string(&Personalization { tone: Tone {
            warmth: Some(Axis::More),
            enthusiasm: Some(Axis::Default),
            ..Tone::default()
        }, ..Personalization::default() })
        .unwrap();
        assert!(written.contains("warmth"), "{written}");
        assert!(!written.contains("enthusiasm"), "{written}");
    }

    /// A key from a later build survives a save: the stores are rewritten whole
    /// and the TUI re-serialises its file on every unrelated setting.
    #[test]
    fn a_key_this_build_does_not_know_is_kept() {
        let text = r#"{"instructions":"hola","favourite_colour":"green","tone":{"volume":"loud"}}"#;
        let parsed: Personalization = serde_json::from_str(text).unwrap();
        assert_eq!(parsed.instructions_text(), Some("hola"));
        let again = serde_json::to_string(&parsed).unwrap();
        assert!(again.contains("favourite_colour"), "{again}");
        assert!(again.contains("\"volume\""), "{again}");
    }

    /// The store round-trips through the file, and an absent one is «nothing
    /// written» instead of an error: a chat does not fail because a preference
    /// file is missing.
    #[test]
    fn the_store_round_trips_and_a_broken_one_means_nothing_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("personalization.json");
        let wanted = filled();
        wanted.save_store_at(&path).expect("saved");
        let read: Personalization =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read, wanted);
        assert_eq!(
            serde_json::from_str::<Personalization>("not json").unwrap_or_default(),
            Personalization::default()
        );
    }
}
