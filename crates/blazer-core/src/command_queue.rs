//! A per-session queue of commands and messages with priorities and arrival order.

use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandPriority {
    /// Stops the current turn before anything else is read.
    Interrupt = 3,
    /// Runs before the person's next message.
    High = 2,
    /// Ordinary messages and orders.
    Normal = 1,
    /// Background work.
    Low = 0,
}

impl PartialOrd for CommandPriority {
    // The numeric value is the rank: Interrupt is highest.
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        let rank = |priority: CommandPriority| priority as u8;
        Some(rank(*self).cmp(&rank(*other)))
    }
}

impl Ord for CommandPriority {
    fn cmp(&self, other: &Self) -> Ordering {
        let rank = |priority: CommandPriority| priority as u8;
        rank(*self).cmp(&rank(*other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueuedCommand {
    SlashCommand(String),
    /// Text the app composes itself: `/ask`, `/goal`, a rejection's redirect,
    /// a mailbox wake. What the person typed is a [`QueuedCommand::UserTurn`]
    /// even when it carries no picture — that is what tells their words from
    /// the app's, now that the entry no longer remembers the panel it came
    /// from.
    UserMessage(String),
    /// What the person typed while the agent was busy, with the images pasted
    /// and the documents cited alongside it. Queuing the text alone sent the
    /// `[Image 1]` marker without the image, and recalling the queue brought
    /// back only the text; the same goes for `[File 1]`, whose content has to
    /// travel with the message that named it.
    UserTurn {
        text: String,
        images: Vec<blazer_common::llm::ImageAttachment>,
        /// Documents attached with `@`. Their text reaches the model through
        /// `citations::citation_note`, never as a bare path.
        citations: Vec<crate::citations::Citation>,
    },
    Reminder {
        /// The client's id for the message: the core reports its delivery
        /// (`UserMessageDelivered`) with the same id, and only then does the
        /// message leave the queue for the transcript.
        id: String,
        text: String,
        images: Vec<blazer_common::llm::ImageAttachment>,
    },
}

/// Text the person wrote and can edit again, as opposed to a command or
/// something the app queued on its own (a mailbox wake, `/ask`, `/goal`).
/// A `UserMessage` is the app's by definition; a `UserTurn` always carries
/// the person's words and pictures, and so does a reminder.
fn is_user_message(command: &QueuedCommand) -> bool {
    matches!(
        command,
        QueuedCommand::UserTurn { .. } | QueuedCommand::Reminder { .. }
    )
}

/// The orders and messages waiting for ONE session's agent, in delivery order.
///
/// One lane per priority; a lane is a FIFO queue, so arrival order is kept
/// inside each priority and nothing has to carry a sequence number.
#[derive(Debug, Clone)]
pub struct CommandQueue {
    lanes: Arc<Mutex<BTreeMap<u8, VecDeque<QueuedCommand>>>>,
}

impl CommandQueue {
    pub fn new() -> Self {
        Self {
            lanes: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn lanes(&self) -> MutexGuard<'_, BTreeMap<u8, VecDeque<QueuedCommand>>> {
        self.lanes.lock().expect("command queue poisoned")
    }

    pub fn push(&self, command: QueuedCommand, priority: CommandPriority) {
        self.lanes()
            .entry(priority as u8)
            .or_default()
            .push_back(command);
    }

    pub fn pop(&self) -> Option<QueuedCommand> {
        let mut lanes = self.lanes();
        let highest = *lanes.keys().next_back()?;
        let lane = lanes.get_mut(&highest)?;
        let command = lane.pop_front();
        if lane.is_empty() {
            lanes.remove(&highest);
        }
        command
    }

    pub fn peek(&self) -> Option<QueuedCommand> {
        let lanes = self.lanes();
        lanes.values().next_back()?.front().cloned()
    }

    /// The first `limit` commands, in the order they would leave the queue.
    /// Read-only, so a caller can show what is waiting without disturbing it.
    pub fn peek_up_to(&self, limit: usize) -> Vec<QueuedCommand> {
        let lanes = self.lanes();
        let mut next = Vec::new();
        for lane in lanes.values().rev() {
            for command in lane {
                if next.len() == limit {
                    return next;
                }
                next.push(command.clone());
            }
        }
        next
    }

    pub fn drain(&self) -> Vec<QueuedCommand> {
        let mut lanes = self.lanes();
        let mut out = Vec::new();
        for lane in lanes.values_mut().rev() {
            out.extend(lane.drain(..));
        }
        lanes.clear();
        out
    }

    pub fn clear(&self) {
        self.lanes().clear();
    }

    /// Take out every message the person wrote, in delivery order, leaving the
    /// rest of the queue as it was. Ctrl+Shift+T recalls them to the composer;
    /// commands and app-composed wakes are not the person's text and keep
    /// waiting.
    pub fn take_user_messages(&self) -> Vec<QueuedCommand> {
        let mut lanes = self.lanes();
        let mut recovered = Vec::new();
        for lane in lanes.values_mut().rev() {
            let mut waiting = VecDeque::new();
            for command in lane.drain(..) {
                if is_user_message(&command) {
                    recovered.push(command);
                } else {
                    waiting.push_back(command);
                }
            }
            *lane = waiting;
        }
        lanes.retain(|_, lane| !lane.is_empty());
        recovered
    }

    /// The ids of the reminders waiting, in no particular order.
    pub fn reminder_ids(&self) -> Vec<String> {
        self.lanes()
            .values()
            .flat_map(|lane| lane.iter())
            .filter_map(|command| match command {
                QueuedCommand::Reminder { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    /// Alt+↑: turn the first message the person wrote from «at the end» into a
    /// reminder waiting in the injection box under `id`. Words and pictures go
    /// with it, and its place in the list and its priority stay put, so the row
    /// does not jump while the person watches. `None` when the first message of
    /// theirs is a reminder already — or when they wrote none. A message that
    /// cites documents with `@` stays «at the end»: a reminder carries words
    /// and pictures only, and the citations must travel with their message.
    pub fn promote_first_user_message(
        &self,
        id: String,
    ) -> Option<(String, Vec<blazer_common::llm::ImageAttachment>)> {
        let before = self.flip_first_user_message(|command| match command {
            QueuedCommand::UserTurn {
                text,
                images,
                citations,
            } if citations.is_empty() => Some(QueuedCommand::Reminder { id, text, images }),
            _ => None,
        })?;
        match before {
            QueuedCommand::UserTurn { text, images, .. } => Some((text, images)),
            _ => None,
        }
    }

    /// The way back, with the same key: a reminder the model has not read yet
    /// goes back to the end of the turn. The id comes back so the caller can
    /// take it out of the box it waits in.
    pub fn demote_first_user_message(&self) -> Option<String> {
        let before = self.flip_first_user_message(|command| match command {
            QueuedCommand::Reminder { text, images, .. } => Some(QueuedCommand::UserTurn {
                text,
                images,
                citations: Vec::new(),
            }),
            _ => None,
        })?;
        match before {
            QueuedCommand::Reminder { id, .. } => Some(id),
            _ => None,
        }
    }

    /// Rewrite the head-most message the person wrote with what `flip` returns
    /// for it, leaving it in the same place. `flip` gets the command it would
    /// replace and answers `None` when this kind is not the one to move; the
    /// command as it was comes back.
    ///
    /// Orders and the app's own wakes are skipped — they are not the person's
    /// to move.
    fn flip_first_user_message(
        &self,
        flip: impl FnOnce(QueuedCommand) -> Option<QueuedCommand>,
    ) -> Option<QueuedCommand> {
        let mut lanes = self.lanes();
        let mut flip = Some(flip);
        for lane in lanes.values_mut().rev() {
            let Some(index) = lane.iter().position(is_user_message) else {
                continue;
            };
            let before = lane[index].clone();
            if let Some(after) = flip.take().and_then(|rewrite| rewrite(before.clone())) {
                lane[index] = after;
                return Some(before);
            }
            return None;
        }
        None
    }

    /// Take the reminder with this id out of the queue, words and pictures
    /// included. A reminder is delivered out of band, so this is how the
    /// client gets what to put in the transcript when the core reports it.
    pub fn take_reminder(
        &self,
        id: &str,
    ) -> Option<(String, Vec<blazer_common::llm::ImageAttachment>)> {
        let mut lanes = self.lanes();
        let mut found = None;
        for lane in lanes.values_mut() {
            let position = lane.iter().position(|command| {
                matches!(command, QueuedCommand::Reminder { id: queued, .. } if queued == id)
            });
            if let Some(position) = position {
                if let Some(QueuedCommand::Reminder { text, images, .. }) = lane.remove(position) {
                    found = Some((text, images));
                }
                break;
            }
        }
        lanes.retain(|_, lane| !lane.is_empty());
        found
    }

    pub fn len(&self) -> usize {
        self.lanes().values().map(VecDeque::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for CommandQueue {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A queue belongs to one session: nothing queued for one is visible,
    /// counted or drained by another (03-12).
    #[test]
    fn one_sessions_queue_says_nothing_about_another() {
        let coordinator = CommandQueue::new();
        let member = CommandQueue::new();
        coordinator.push(
            QueuedCommand::UserTurn {
                text: "revisa el informe".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );

        assert!(member.is_empty(), "the member has nothing waiting");
        assert_eq!(member.peek(), None);
        assert!(member.drain().is_empty());
        assert_eq!(
            coordinator.len(),
            1,
            "and the message is still the coordinator's"
        );
    }

    #[test]
    fn higher_priority_wins() {
        let queue = CommandQueue::new();
        queue.push(
            QueuedCommand::UserMessage("normal".into()),
            CommandPriority::Normal,
        );
        queue.push(
            QueuedCommand::SlashCommand("/compact".into()),
            CommandPriority::High,
        );

        assert_eq!(
            queue.pop(),
            Some(QueuedCommand::SlashCommand("/compact".into()))
        );
        assert_eq!(
            queue.pop(),
            Some(QueuedCommand::UserMessage("normal".into()))
        );
    }

    #[test]
    fn fifo_is_stable_with_same_priority() {
        let queue = CommandQueue::new();
        queue.push(
            QueuedCommand::UserMessage("first".into()),
            CommandPriority::Normal,
        );
        queue.push(
            QueuedCommand::UserMessage("second".into()),
            CommandPriority::Normal,
        );

        assert_eq!(
            queue.drain(),
            vec![
                QueuedCommand::UserMessage("first".into()),
                QueuedCommand::UserMessage("second".into())
            ]
        );
    }

    #[test]
    fn a_reminder_leaves_the_queue_with_its_words_and_pictures() {
        let queue = CommandQueue::new();
        let image = blazer_common::llm::ImageAttachment::from_path("/tmp/captura.png");
        queue.push(
            QueuedCommand::Reminder {
                id: "mio".into(),
                text: "mira esta captura".into(),
                images: vec![image.clone()],
            },
            CommandPriority::Normal,
        );
        queue.push(
            QueuedCommand::UserMessage("otra".into()),
            CommandPriority::Normal,
        );

        assert_eq!(queue.take_reminder("de-otro"), None);
        assert_eq!(
            queue.take_reminder("mio"),
            Some(("mira esta captura".into(), vec![image]))
        );
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.pop(), Some(QueuedCommand::UserMessage("otra".into())));
    }

    #[test]
    fn take_user_messages_leaves_commands_and_internal_wakes_in_order() {
        let queue = CommandQueue::new();
        queue.push(
            QueuedCommand::UserTurn {
                text: "A".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );
        queue.push(
            QueuedCommand::SlashCommand("/compact".into()),
            CommandPriority::High,
        );
        // An app-composed message (`/ask`, a mailbox wake) is not the
        // person's text and must keep waiting.
        queue.push(
            QueuedCommand::UserMessage("[wake] terminó".into()),
            CommandPriority::Normal,
        );
        queue.push(
            QueuedCommand::UserTurn {
                text: "mía".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );

        assert_eq!(
            queue.take_user_messages(),
            vec![
                QueuedCommand::UserTurn {
                    text: "A".into(),
                    images: Vec::new(),
                    citations: Vec::new(),
                },
                QueuedCommand::UserTurn {
                    text: "mía".into(),
                    images: Vec::new(),
                    citations: Vec::new(),
                },
            ]
        );
        assert_eq!(
            queue.drain(),
            vec![
                QueuedCommand::SlashCommand("/compact".into()),
                QueuedCommand::UserMessage("[wake] terminó".into()),
            ]
        );
    }

    #[test]
    fn peek_up_to_lists_the_next_commands_in_delivery_order() {
        let queue = CommandQueue::new();
        queue.push(
            QueuedCommand::UserMessage("primera".into()),
            CommandPriority::Normal,
        );
        queue.push(
            QueuedCommand::SlashCommand("/compact".into()),
            CommandPriority::High,
        );
        queue.push(
            QueuedCommand::UserMessage("segunda".into()),
            CommandPriority::Normal,
        );

        assert_eq!(
            queue.peek_up_to(2),
            vec![
                QueuedCommand::SlashCommand("/compact".into()),
                QueuedCommand::UserMessage("primera".into()),
            ]
        );
        assert_eq!(queue.len(), 3, "peeking must not remove anything");
    }

    #[test]
    fn peek_does_not_remove_front_item() {
        let queue = CommandQueue::new();
        queue.push(
            QueuedCommand::UserMessage("visible".into()),
            CommandPriority::Normal,
        );

        assert_eq!(
            queue.peek(),
            Some(QueuedCommand::UserMessage("visible".into()))
        );
        assert_eq!(
            queue.pop(),
            Some(QueuedCommand::UserMessage("visible".into()))
        );
    }

    /// Alt+↑ (design of 2026-12-03, B): the first message the person wrote
    /// jumps to «now» without leaving its place in the list, and the same key
    /// brings it back with its pictures.
    #[test]
    fn the_first_message_of_theirs_moves_to_now_and_back() {
        let queue = CommandQueue::new();
        let image = blazer_common::llm::ImageAttachment::from_path("/tmp/captura.png");
        queue.push(
            QueuedCommand::UserTurn {
                text: "mira el log".into(),
                images: vec![image.clone()],
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );
        queue.push(
            QueuedCommand::UserTurn {
                text: "y sube la versión".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );

        assert_eq!(
            queue.promote_first_user_message("n1".into()),
            Some(("mira el log".into(), vec![image.clone()])),
            "the words and the pictures come back for the box"
        );
        assert_eq!(
            queue.peek_up_to(2),
            vec![
                QueuedCommand::Reminder {
                    id: "n1".into(),
                    text: "mira el log".into(),
                    images: vec![image.clone()],
                },
                QueuedCommand::UserTurn {
                    text: "y sube la versión".into(),
                    images: Vec::new(),
                    citations: Vec::new(),
                },
            ],
            "it is now a reminder, in the place it had"
        );

        assert_eq!(queue.demote_first_user_message(), Some("n1".into()));
        assert_eq!(
            queue.peek_up_to(2),
            vec![
                QueuedCommand::UserTurn {
                    text: "mira el log".into(),
                    images: vec![image],
                    citations: Vec::new(),
                },
                QueuedCommand::UserTurn {
                    text: "y sube la versión".into(),
                    images: Vec::new(),
                    citations: Vec::new(),
                },
            ]
        );
    }

    /// A message that cites documents with `@` cannot become a reminder: the
    /// reminder would drop the citations. It stays «at the end», untouched.
    #[test]
    fn a_message_with_citations_stays_at_the_end() {
        let queue = CommandQueue::new();
        let citation = crate::citations::Citation::new("/proyecto/informe.md");
        queue.push(
            QueuedCommand::UserTurn {
                text: "lee esto".into(),
                images: Vec::new(),
                citations: vec![citation],
            },
            CommandPriority::Normal,
        );
        assert_eq!(queue.promote_first_user_message("n1".into()), None);
        assert!(matches!(
            queue.peek_up_to(1).first(),
            Some(QueuedCommand::UserTurn { citations, .. }) if citations.len() == 1
        ));
    }

    /// Orders and the app's own wakes are not the person's text: the key
    /// leaves them alone, and skips them to reach the message behind them.
    #[test]
    fn only_the_persons_messages_change_kind() {
        let queue = CommandQueue::new();
        queue.push(
            QueuedCommand::SlashCommand("/model".into()),
            CommandPriority::Normal,
        );
        queue.push(
            QueuedCommand::UserMessage("[wake] terminó".into()),
            CommandPriority::Normal,
        );

        assert_eq!(queue.promote_first_user_message("n1".into()), None);
        assert_eq!(queue.demote_first_user_message(), None);
        assert_eq!(queue.len(), 2);

        queue.push(
            QueuedCommand::UserTurn {
                text: "mía".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );
        assert_eq!(
            queue.promote_first_user_message("n1".into()),
            Some(("mía".into(), Vec::new())),
            "the message behind the order is the one that moves"
        );
        assert_eq!(queue.len(), 3, "and nothing else left the queue");
    }
}
