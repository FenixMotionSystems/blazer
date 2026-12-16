//! The opening of a conversation — its instructions and its tools — kept on
//! disk already read, so a new chat does not read them again.
//!
//! A slot remembers what it last read, but only while it is the same text from
//! the start, and a hybrid model can only go back to a few saved points. After
//! a conversation of a handful of turns the point at the end of the
//! instructions is gone, so the next new chat in that slot reads the ~18,000
//! tokens again: 41.6 s measured on 16-12, against 2.8 s to load them plus
//! 0.6 s to answer.
//!
//! So the first answer of a chat whose instructions have been seen before is
//! followed by a save of the slot, and the next new chat with the same
//! instructions loads that file first. The prompt sent is always the whole one
//! and llama-server compares it with what it loaded: a file that does not match
//! costs time, never a wrong answer.

use std::collections::{HashMap, VecDeque};

use sha2::Digest;

use crate::llm::ChatInput;

/// How many openings one provider keeps. The names are reused, because
/// llama-server has no way to delete a file: at ~0.5 GB each this is the whole
/// of what they can ever take.
pub(super) const MAX_OPENINGS: usize = 4;

/// Shorter than this (about 4,000 tokens) reading again is as quick as loading.
const MIN_OPENING_CHARS: usize = 16_000;

/// A first message longer than this is not saved along with the instructions.
const MAX_FIRST_MESSAGE_CHARS: usize = 8_000;

/// A loaded opening that leaves fewer tokens than this in use did not match.
const MIN_REUSED_TOKENS: u64 = 1_000;

/// How many instructions are remembered as seen.
const MAX_SEEN: usize = 64;

/// What a new conversation starts with, by its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Opening {
    /// The text as it is sent.
    exact: String,
    /// The same text without its dates. The instructions carry the day, so
    /// every morning they are new to the letter and the same as yesterday's.
    family: String,
    /// What follows the instructions is short, so saving the slot saves little
    /// else. A chat that starts with a long document still loads a file; it
    /// just does not write one.
    light: bool,
}

impl Opening {
    /// The opening of `input`, when it is the first turn of a conversation and
    /// long enough to be worth a file.
    pub(super) fn of(input: &ChatInput, adapter: Option<&str>) -> Option<Self> {
        if input.messages.iter().any(|message| message.role == "assistant") {
            return None;
        }
        let tools = input
            .tools
            .as_ref()
            .and_then(|tools| serde_json::to_string(tools).ok())
            .unwrap_or_default();
        if input.system.len() + tools.len() < MIN_OPENING_CHARS {
            return None;
        }
        let template = input
            .chat_template_kwargs
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let hash = |system: &str| {
            let mut sha = sha2::Sha256::new();
            for part in [adapter.unwrap_or(""), &template, &tools, system] {
                sha.update(part.as_bytes());
                sha.update([0]);
            }
            sha.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        Some(Self {
            exact: hash(&input.system),
            family: hash(&without_dates(&input.system)),
            light: input.messages.iter().all(|message| message.images.is_empty())
                && input.messages.iter().map(|message| message.content.len()).sum::<usize>()
                    <= MAX_FIRST_MESSAGE_CHARS,
        })
    }
}

/// `text` with every `2026-12-16` taken out.
fn without_dates(text: &str) -> String {
    let bytes = text.as_bytes();
    let is_date = |at: usize| {
        bytes.get(at..at + 10).is_some_and(|date| {
            date.iter().enumerate().all(|(i, byte)| match i {
                4 | 7 => *byte == b'-',
                _ => byte.is_ascii_digit(),
            })
        })
    };
    let mut out = String::with_capacity(text.len());
    let (mut from, mut at) = (0, 0);
    while at < bytes.len() {
        if is_date(at) {
            out.push_str(&text[from..at]);
            at += 10;
            from = at;
        } else {
            at += 1;
        }
    }
    out.push_str(&text[from..]);
    out
}

/// What to do around a request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct OpeningPlan {
    /// Load this file into the slot before the request.
    pub(super) load: Option<usize>,
    /// Save the slot once the answer is complete.
    pub(super) save: bool,
}

#[derive(Debug)]
struct SavedOpening {
    file: usize,
    exact: String,
}

/// The openings of one provider.
#[derive(Debug, Default)]
pub(super) struct Openings {
    /// Files on disk, the one used longest ago first.
    saved: Vec<SavedOpening>,
    seen: VecDeque<String>,
    /// Slot → the opening it has just answered, and nothing after it: the next
    /// new chat there finds it in memory and has nothing to load.
    warm: HashMap<u32, String>,
}

impl Openings {
    /// Decide for a request about to run in `slot`. `None` is any request that
    /// does not open a conversation; it uses up whatever the slot had.
    pub(super) fn plan(&mut self, slot: u32, opening: Option<&Opening>) -> OpeningPlan {
        let warm = self.warm.remove(&slot);
        let Some(opening) = opening else {
            return OpeningPlan::default();
        };
        // Only instructions that come back are worth a file: a session of the
        // terminal carries its own folder and may never start the same way.
        let comes_back = self.seen.contains(&opening.family);
        if !comes_back {
            self.seen.push_back(opening.family.clone());
            if self.seen.len() > MAX_SEEN {
                self.seen.pop_front();
            }
        }
        let on_disk = self.saved.iter().position(|saved| saved.exact == opening.exact);
        match on_disk {
            None => OpeningPlan {
                load: None,
                save: comes_back && opening.light,
            },
            Some(_) if warm.as_deref() == Some(&opening.exact) => OpeningPlan::default(),
            Some(position) => {
                let saved = self.saved.remove(position);
                let file = saved.file;
                self.saved.push(saved);
                OpeningPlan {
                    load: Some(file),
                    save: false,
                }
            }
        }
    }

    /// The answer is complete. `reused` is what the server said it did not have
    /// to read; after a load, next to nothing means the file was not this one.
    pub(super) fn answered(
        &mut self,
        slot: u32,
        opening: &Opening,
        loaded: bool,
        reused: Option<u64>,
    ) {
        self.warm.insert(slot, opening.exact.clone());
        if loaded && reused.is_some_and(|tokens| tokens < MIN_REUSED_TOKENS) {
            self.forget(opening);
        }
    }

    pub(super) fn forget(&mut self, opening: &Opening) {
        self.saved.retain(|saved| saved.exact != opening.exact);
    }

    /// The file the next save goes to: a free name, or the one used longest
    /// ago, which stops being loadable from this moment.
    pub(super) fn claim_file(&mut self) -> usize {
        let free = (0..MAX_OPENINGS).find(|file| self.saved.iter().all(|s| s.file != *file));
        free.unwrap_or_else(|| self.saved.remove(0).file)
    }

    pub(super) fn note_saved(&mut self, file: usize, opening: &Opening) {
        self.saved
            .retain(|saved| saved.file != file && saved.exact != opening.exact);
        self.saved.push(SavedOpening {
            file,
            exact: opening.exact.clone(),
        });
    }
}

/// The name of an opening's file, next to the conversations' own.
pub(super) fn opening_file_name(provider_id: &str, file: usize) -> String {
    super::cache_file_name(provider_id, &format!("opening-{file}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ChatMessage;

    fn input(system: &str) -> ChatInput {
        ChatInput {
            system: format!("{system}{}", "x".repeat(MIN_OPENING_CHARS)),
            messages: vec![ChatMessage::text("user", "hi")],
            ..Default::default()
        }
    }

    fn opening(system: &str) -> Opening {
        Opening::of(&input(system), None).expect("a long first turn")
    }

    #[test]
    fn only_a_long_first_turn_has_an_opening() {
        let short = ChatInput {
            system: "short".into(),
            ..input("")
        };
        assert_eq!(Opening::of(&short, None), None);
        let mut later = input("a");
        later.messages.push(ChatMessage::text("assistant", "hello"));
        assert_eq!(Opening::of(&later, None), None);
        assert_ne!(
            Opening::of(&input("a"), None),
            Opening::of(&input("a"), Some("ear")),
            "a variant is another memory"
        );
    }

    #[test]
    fn a_new_day_is_the_same_family_and_another_text() {
        let (today, tomorrow) = (opening("día 2026-12-16 ñ"), opening("día 2026-12-17 ñ"));
        assert_eq!(today.family, tomorrow.family);
        assert_ne!(today.exact, tomorrow.exact);
        assert_eq!(without_dates("ñ 2026-12-16, 12-16-2026"), "ñ , 12-16-2026");
    }

    #[test]
    fn it_is_saved_the_second_time_and_the_next_morning_at_once() {
        let mut openings = Openings::default();
        let today = opening("2026-12-16");
        assert!(!openings.plan(0, Some(&today)).save, "seen once");
        assert!(openings.plan(1, Some(&today)).save, "it comes back");
        assert!(openings.plan(0, Some(&opening("2026-12-17"))).save);
    }

    #[test]
    fn a_long_first_message_loads_a_file_and_never_writes_one() {
        let mut openings = Openings::default();
        let mut document = input("chat");
        document.messages = vec![ChatMessage::text("user", "x".repeat(MAX_FIRST_MESSAGE_CHARS + 1))];
        let document = Opening::of(&document, None).expect("a long first turn");
        openings.plan(0, Some(&document));
        assert_eq!(openings.plan(1, Some(&document)), OpeningPlan::default());

        assert!(openings.plan(0, Some(&opening("chat"))).save, "the short one does");
        openings.note_saved(0, &opening("chat"));
        assert_eq!(openings.plan(1, Some(&document)).load, Some(0));
    }

    #[test]
    fn a_slot_that_still_holds_it_loads_nothing() {
        let mut openings = Openings::default();
        let chat = opening("chat");
        openings.note_saved(0, &chat);
        assert_eq!(openings.plan(1, Some(&chat)).load, Some(0));
        openings.answered(1, &chat, true, Some(18_000));
        assert_eq!(openings.plan(1, Some(&chat)), OpeningPlan::default());

        // A second turn pushes it out of the slot.
        openings.answered(1, &chat, false, None);
        openings.plan(1, None);
        assert_eq!(openings.plan(1, Some(&chat)).load, Some(0));
    }

    #[test]
    fn a_file_that_did_not_serve_is_written_again() {
        let mut openings = Openings::default();
        let chat = opening("chat");
        openings.plan(0, Some(&chat));
        openings.note_saved(0, &chat);
        openings.plan(0, Some(&chat));
        openings.answered(0, &chat, true, Some(0));
        assert_eq!(
            openings.plan(1, Some(&chat)),
            OpeningPlan { load: None, save: true }
        );
    }

    #[test]
    fn the_files_never_pass_the_limit_and_the_oldest_gives_way() {
        let mut openings = Openings::default();
        for n in 0..MAX_OPENINGS {
            let file = openings.claim_file();
            openings.note_saved(file, &opening(&format!("chat {n}")));
        }
        // The first one is used, so the second is now the oldest.
        openings.plan(0, Some(&opening("chat 0")));
        let file = openings.claim_file();
        assert!(file < MAX_OPENINGS);
        openings.note_saved(file, &opening("new"));
        assert_eq!(openings.plan(0, Some(&opening("chat 1"))).load, None);
        assert!(openings.plan(0, Some(&opening("chat 0"))).load.is_some());
    }
}
