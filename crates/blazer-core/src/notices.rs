//! Notices for the person that a tool produced, out of band.
//!
//! Most of what a tool has to say goes back to the model as its result and the
//! transcript keeps it. Some things do not fit there: they are about the machine
//! rather than about the answer, and the person is not reading the turn — the
//! executor's memory watchdog killing a command is one of them (decision
//! 2026-12-11, 18.4): the error still reaches the chat, and the person also gets
//! a notice in the inbox their phone and their desktop already read.
//!
//! That inbox lives in `blazer-server`, so the server subscribes here once and
//! puts what it reads into the events the mobile and the desktop poll. A surface
//! that never subscribes — the TUI — simply never hears it: this is
//! information, not an answer, and nothing fails when nobody listens.

use tokio::sync::mpsc;

/// Something that happened inside a tool and that the person should hear about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonNotice {
    /// The OOM watchdog of the executor killed a command, so the turn's work was
    /// cut short although nothing the model did was wrong.
    CommandKilledByMemory { tool: String },
}

type Sender = mpsc::UnboundedSender<PersonNotice>;

/// One list per process: the server is the one surface that has an inbox to put
/// these in, and it subscribes when it starts.
fn subscribers() -> &'static std::sync::Mutex<Vec<Sender>> {
    static SUBSCRIBERS: std::sync::OnceLock<std::sync::Mutex<Vec<Sender>>> =
        std::sync::OnceLock::new();
    SUBSCRIBERS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Everything published from now on arrives here.
pub fn subscribe() -> mpsc::UnboundedReceiver<PersonNotice> {
    let (tx, rx) = mpsc::unbounded_channel();
    subscribers().lock().unwrap().push(tx);
    rx
}

/// Hand `notice` to everyone listening. A subscriber that went away is dropped
/// and a process with no subscriber does nothing: nobody is obliged to care.
pub fn publish(notice: PersonNotice) {
    let mut subscribers = subscribers().lock().unwrap();
    subscribers.retain(|tx| tx.send(notice.clone()).is_ok());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_published_notice_reaches_a_subscriber_and_a_gone_one_is_dropped() {
        let mut rx = subscribe();
        // A name no other test publishes, so the bus of the whole test binary
        // (which runs in parallel) cannot answer for this one.
        let mine = PersonNotice::CommandKilledByMemory {
            tool: "notices-test-tool".into(),
        };
        publish(mine.clone());
        let mut seen = Vec::new();
        while let Ok(notice) = rx.try_recv() {
            seen.push(notice);
        }
        assert!(seen.contains(&mine), "the notice did not arrive: {seen:?}");

        // The subscriber goes away; publishing again is not an error and the
        // dead sender is not kept.
        drop(rx);
        publish(mine);
    }
}
