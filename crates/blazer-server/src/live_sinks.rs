//! Where a session's live turn is being written to, and what it has written.
//!
//! A run lives on the server, not in the tab: reloading the page replaces the
//! connection while the agent keeps working. So the destinations are looked up
//! per message instead of captured once, and a client that asks for a session
//! joins its stream.
//!
//! Joining, not claiming. A person has more than one device, and the second one
//! to open the conversation used to take the stream away from the first: one
//! destination per session meant the machine that arrived last watched the
//! answer being written and the other one waited for the turn to end and the
//! transcript to be saved (06-12). Every open connection is a destination now,
//! and the one that arrives late is told what is already written.
//!
//! Claiming it is only half of what a reload needs. A connection that arrives
//! mid-answer has missed every chunk already written, and the transcript on disk
//! carries no reply until the turn ends — so the new connection used to paint an
//! empty bubble and fill it from the next chunk onwards (F5 with an answer in
//! flight). The text and reasoning of the message in flight are kept here for
//! that: a connection that claims a live session is told them before its first
//! new chunk.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::ws::Message as WsMessage;
use blazer_common::protocol::ServerMessage;
use tokio::sync::{mpsc::UnboundedSender, RwLock};

/// What the message being written has produced so far.
///
/// Text and reasoning only: the reply in flight is one bubble, and the surface
/// already knows how to show both halves of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveCatchup {
    pub text: String,
    pub thinking: String,
}

impl LiveCatchup {
    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.thinking.is_empty()
    }

    /// The frame that carries it to a surface.
    pub fn frame(&self, session_id: &str) -> ServerMessage {
        ServerMessage::StreamCatchup {
            text: self.text.clone(),
            thinking: self.thinking.clone(),
            session_id: session_id.to_string(),
        }
    }
}

/// One session's live destinations and the reply they are being written.
///
/// A session outlives a connection — and a person has more than one device. The
/// list is every connection currently watching this turn, not one: the machine
/// that opened the chat while the answer was already being written joins the
/// ones already there instead of taking the stream from them (06-12:
/// two PCs in one conversation, and the second one left the first blind until
/// the turn ended).
struct LiveSession {
    sinks: Vec<UnboundedSender<WsMessage>>,
    written: LiveCatchup,
    /// The calls of this turn that are still waiting on the person's permission,
    /// exactly as they were asked.
    ///
    /// A reload used to lose the card: the transcript on disk carries the calls
    /// that already ran, and the request lives on the wire only. The chat then
    /// sat still with no question on screen and no way to answer from that tab
    /// (decision 21.1). Kept here so a connection that joins is told the card
    /// again — the answer it gives is the same one, because the call is still
    /// the call waiting.
    pending_permissions: Vec<ServerMessage>,
}

impl LiveSession {
    /// Add one connection to the ones watching, unless it is already there.
    ///
    /// The same tab asks twice for the same session — a click on the chat it is
    /// already showing, a re-`load_session` after a reload — and a channel that
    /// appears twice in the list would receive every step twice.
    fn watch(&mut self, tx: &UnboundedSender<WsMessage>) {
        if !self.sinks.iter().any(|sink| sink.same_channel(tx)) {
            self.sinks.push(tx.clone());
        }
    }

    /// Drop the connections whose reader has gone away, and say whether any is
    /// left. A closed channel is a tab that was reloaded or closed; keeping it
    /// would grow the list for the life of the process.
    fn prune(&mut self) -> bool {
        self.sinks.retain(|sink| !sink.is_closed());
        !self.sinks.is_empty()
    }
}

/// The socket (or sockets) a running session is currently speaking to.
///
/// Capturing the sender once, when the run starts, is what made a mid-run
/// refresh go black — every chunk after the reload was written into a channel
/// whose reader had already gone away, and the only way to see progress was to
/// reload again and read the transcript back off disk. On 2026-08-22 a
/// research run went three minutes that way: the GPU audibly working,
/// the screen showing nothing.
#[derive(Clone, Default)]
pub struct LiveSinks(Arc<RwLock<HashMap<String, LiveSession>>>);

impl LiveSinks {
    /// A turn is starting: forget whatever the previous one had written, and
    /// count this connection among the ones watching.
    ///
    /// Added, not swapped in. A turn started from one machine is the same turn
    /// in the other one's screen — the person is in two devices, not in two
    /// conversations — so the sockets already watching stay, and the new turn
    /// is written to all of them. Replacing the list here put the second machine
    /// back where it was before the fan-out: it saw nothing until the turn
    /// ended, every turn, however many times it had asked for the session.
    pub async fn bind(&self, session_id: &str, tx: UnboundedSender<WsMessage>) {
        if session_id.is_empty() {
            return;
        }
        let mut map = self.0.write().await;
        let entry = map
            .entry(session_id.to_string())
            .or_insert_with(|| LiveSession {
                sinks: Vec::new(),
                written: LiveCatchup::default(),
                pending_permissions: Vec::new(),
            });
        entry.written = LiveCatchup::default();
        // A new turn asks its own permissions; nothing of the previous one is
        // still waiting on the person.
        entry.pending_permissions.clear();
        entry.watch(&tx);
        entry.prune();
    }

    /// The turn is over: there is nothing left to catch up on, and whoever is
    /// still watching stays a watcher for the next one.
    ///
    /// This is what keeps two devices in step across turns. A run that ends
    /// does not take its session's watchers with it — they are the same people,
    /// and the next message they send (from either machine) is written to all of
    /// them. What goes is the replay: the transcript has the reply now.
    pub async fn settle(&self, session_id: &str) {
        let mut map = self.0.write().await;
        if let Some(live) = map.get_mut(session_id) {
            live.written = LiveCatchup::default();
            // The turn is over: whatever was waiting on a permission was
            // answered, refused or cancelled on the way here.
            live.pending_permissions.clear();
            // Nobody left listening: stop keeping the entry around for the life
            // of the process.
            if !live.prune() {
                map.remove(session_id);
            }
        }
    }

    /// Add a connection to a live run's watchers, and hand it what the run has
    /// written so far as a frame of its own.
    ///
    /// The frame goes out under the same lock that adds the sink. Sent after
    /// releasing it, a step written in between reached the new socket before
    /// the catch-up and was then overwritten by it — the words replace what the
    /// reply holds, so that step was simply lost, which is the bug the catch-up
    /// exists to fix, one chunk smaller.
    ///
    /// `false` when the session has no run in flight: there is nothing to catch
    /// up on, and binding every session a user merely clicks through would grow
    /// the map for the life of the process.
    ///
    /// After the words, the cards of every call still waiting on the person's
    /// permission. A tab that reloads lands here with a transcript that has no
    /// card in it — the request never reached the disk — and the chat would wait
    /// for a yes nobody can give (decision 21.1). The frames go out under the
    /// same lock as the catch-up, so the card cannot arrive after the answer.
    pub async fn attach(
        &self,
        session_id: &str,
        tx: UnboundedSender<WsMessage>,
    ) -> Result<bool, serde_json::Error> {
        let mut map = self.0.write().await;
        let Some(entry) = map.get_mut(session_id) else {
            return Ok(false);
        };
        entry.watch(&tx);
        entry.prune();
        let mut frames: Vec<String> = Vec::new();
        if !entry.written.is_empty() {
            frames.push(serde_json::to_string(&entry.written.frame(session_id))?);
        }
        for step in &entry.pending_permissions {
            frames.push(serde_json::to_string(step)?);
        }
        for frame in frames {
            let _ = tx.send(WsMessage::Text(frame.into()));
        }
        Ok(true)
    }

    /// One open connection watching this session, if any: the newest one, which
    /// is the one that just asked for it. For callers that need *a* socket — an
    /// answer meant for whoever claims the session — not every socket; the
    /// frames of the turn itself go through [`Self::deliver`].
    pub async fn sender_for(&self, session_id: &str) -> Option<UnboundedSender<WsMessage>> {
        let bound = self
            .0
            .read()
            .await
            .get(session_id)
            .and_then(|live| live.sinks.iter().rev().find(|sink| !sink.is_closed()).cloned())?;
        Some(bound)
    }

    /// Send one step of a live turn to every device watching it, keeping what
    /// the step says about the reply in flight.
    ///
    /// One call, not two on purpose. The connections that watch and the words
    /// kept are read under the same lock: reading them apart leaves a window
    /// where a tab that reloads is told the words written *before* a step and
    /// then never receives that step at all, because it went to the sockets
    /// that were listed at that moment. That is the lost-sentence-mid-answer
    /// this exists to prevent.
    pub async fn deliver(
        &self,
        session_id: &str,
        step: &ServerMessage,
        fallback: &UnboundedSender<WsMessage>,
    ) -> Result<(), serde_json::Error> {
        let frame = serde_json::to_string(step)?;
        let sinks = {
            let mut map = self.0.write().await;
            match map.get_mut(session_id) {
                Some(live) => {
                    live.keep(step);
                    live.prune();
                    (!live.sinks.is_empty()).then(|| live.sinks.clone())
                }
                None => None,
            }
        };
        match sinks {
            Some(sinks) => {
                for sink in sinks {
                    let _ = sink.send(WsMessage::Text(frame.clone().into()));
                }
            }
            // Nobody is watching — or nobody that would hear it: the turn still
            // talks to the connection that started it, which is what a closed
            // tab's run has always done.
            None => {
                let _ = fallback.send(WsMessage::Text(frame.into()));
            }
        }
        Ok(())
    }

    /// Send a frame to every device watching this session, without touching the
    /// catch-up: what a tab that joins later is told is the reply's words, and
    /// only the reply's words.
    pub async fn broadcast(
        &self,
        session_id: &str,
        step: &ServerMessage,
        fallback: &UnboundedSender<WsMessage>,
    ) -> Result<(), serde_json::Error> {
        let frame = serde_json::to_string(step)?;
        let sinks = {
            let mut map = self.0.write().await;
            match map.get_mut(session_id) {
                Some(live) => {
                    let listening = live.prune();
                    listening.then(|| live.sinks.clone())
                }
                None => None,
            }
        };
        match sinks {
            Some(sinks) => {
                for sink in sinks {
                    let _ = sink.send(WsMessage::Text(frame.clone().into()));
                }
            }
            None => {
                let _ = fallback.send(WsMessage::Text(frame.into()));
            }
        }
        Ok(())
    }

    /// How many devices are listening to this session right now. A connection
    /// whose reader has gone away is not one of them.
    #[cfg(test)]
    async fn destinations(&self, session_id: &str) -> usize {
        let mut map = self.0.write().await;
        match map.get_mut(session_id) {
            Some(live) => {
                live.prune();
                live.sinks.len()
            }
            None => 0,
        }
    }
}

impl LiveSession {
    /// What a step adds to the reply in flight.
    ///
    /// A new generation inside the same turn opens its own bubble on the
    /// surface, so it also starts this one over. Everything else (tool rows,
    /// counters) is not the message's words and is not replayed.
    fn keep(&mut self, step: &ServerMessage) {
        match step {
            ServerMessage::Chunk { content, .. } => self.written.text.push_str(content),
            ServerMessage::Thinking { content, .. } => self.written.thinking.push_str(content),
            ServerMessage::NewGeneration { .. } => {
                self.written = LiveCatchup::default();
                // A generation that starts over has no call waiting on anybody:
                // the turn could not go on while one was.
                self.pending_permissions.clear();
            }
            // A call that needs the person is kept until it is answered: a tab
            // that reloads is told the card again, with the same id, so its
            // answer still reaches the call that is waiting.
            ServerMessage::ToolRequest {
                requires_approval: true,
                id,
                ..
            } => {
                if !self
                    .pending_permissions
                    .iter()
                    .any(|pending| tool_id(pending) == Some(id.as_str()))
                {
                    self.pending_permissions.push(step.clone());
                }
            }
            // Any frame that names the call is news of it: it ran, it is
            // running, it was refused, or it never went out. Either way it is no
            // longer waiting on a permission.
            _ => {
                if let Some(id) = tool_id(step) {
                    self.pending_permissions
                        .retain(|pending| tool_id(pending) != Some(id));
                }
            }
        }
    }
}

/// The call a frame is about, when it is about one.
fn tool_id(step: &ServerMessage) -> Option<&str> {
    match step {
        ServerMessage::ToolRequest { id, .. }
        | ServerMessage::ToolNotRun { id, .. }
        | ServerMessage::ToolResult { id, .. }
        | ServerMessage::ToolProgress { id, .. } => Some(id.as_str()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::LiveSinks;
    use axum::extract::ws::Message as WsMessage;
    use blazer_common::protocol::ServerMessage;
    use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

    fn chunk(text: &str) -> ServerMessage {
        ServerMessage::Chunk {
            content: text.to_string(),
            session_id: "s1".to_string(),
        }
    }

    fn thought(text: &str) -> ServerMessage {
        ServerMessage::Thinking {
            content: text.to_string(),
            session_id: "s1".to_string(),
        }
    }

    fn new_generation() -> ServerMessage {
        ServerMessage::NewGeneration {
            session_id: "s1".to_string(),
            discards_previous: false,
        }
    }

    /// A socket, its reader, and what arrives on it.
    fn socket() -> (UnboundedSender<WsMessage>, UnboundedReceiver<WsMessage>) {
        mpsc::unbounded_channel()
    }

    fn frame(rx: &mut UnboundedReceiver<WsMessage>) -> serde_json::Value {
        match rx.try_recv().expect("a frame") {
            WsMessage::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
            other => panic!("expected a text frame, got {other:?}"),
        }
    }

    /// F5 while an answer is being written: the tab comes back to a run that
    /// never stopped, and it has to be told the words already on the wire — the
    /// transcript on disk has no reply in it yet, so the bubble started blank
    /// and only grew from the next chunk on.
    #[tokio::test]
    async fn a_reloaded_tab_is_told_what_the_reply_has_written_so_far() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &thought("miro el fichero"), &started)
            .await
            .unwrap();
        sinks
            .deliver("s1", &chunk("Hola, est"), &started)
            .await
            .unwrap();

        let (next, mut next_rx) = socket();
        assert!(sinks.attach("s1", next).await.expect("a run is writing"));

        let catchup = frame(&mut next_rx);
        assert_eq!(catchup["text"], "Hola, est");
        assert_eq!(catchup["thinking"], "miro el fichero");
    }

    /// The connection that just arrived is told the words first and the rest of
    /// the answer after them, in that order — a catch-up is not a chunk.
    #[tokio::test]
    async fn the_connection_that_just_arrived_is_told_the_words_then_the_rest() {
        let sinks = LiveSinks::default();
        let (started, mut old) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &chunk("antes"), &started)
            .await
            .unwrap();
        assert_eq!(frame(&mut old)["content"], "antes");

        let (next, mut new) = socket();
        assert!(sinks.attach("s1", next).await.expect("a run is writing"));
        assert_eq!(
            frame(&mut new)["text"],
            "antes",
            "the catch-up arrives first, and it is the words, not a chunk"
        );
        sinks
            .deliver("s1", &chunk("despues"), &started)
            .await
            .unwrap();

        assert_eq!(frame(&mut new)["content"], "despues");
    }

    /// A step written after the reload reaches the new connection once, and a
    /// third connection to the same generation is told the whole of it — never
    /// a word twice, never a word missing.
    #[tokio::test]
    async fn what_is_written_after_the_reload_is_not_replayed_twice() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks.deliver("s1", &chunk("Hola"), &started).await.unwrap();

        let (second, mut second_rx) = socket();
        assert!(sinks.attach("s1", second).await.expect("live"));
        assert_eq!(frame(&mut second_rx)["text"], "Hola");
        sinks
            .deliver("s1", &chunk(", mundo"), &started)
            .await
            .unwrap();
        assert_eq!(frame(&mut second_rx)["content"], ", mundo");

        let (third, mut third_rx) = socket();
        assert!(sinks.attach("s1", third).await.expect("live"));
        assert_eq!(frame(&mut third_rx)["text"], "Hola, mundo");
    }

    /// A second generation inside one turn opens its own bubble on the surface,
    /// so the message being written starts over rather than replaying the words
    /// of the generation before it into the new bubble.
    #[tokio::test]
    async fn a_new_generation_starts_the_message_over() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &thought("primera idea"), &started)
            .await
            .unwrap();
        sinks
            .deliver("s1", &chunk("Cierro el lote."), &started)
            .await
            .unwrap();
        sinks
            .deliver("s1", &new_generation(), &started)
            .await
            .unwrap();
        sinks
            .deliver("s1", &chunk("Bien el resultado es 4."), &started)
            .await
            .unwrap();

        let (next, mut next_rx) = socket();
        assert!(sinks.attach("s1", next).await.expect("a run is writing"));

        let catchup = frame(&mut next_rx);
        assert_eq!(catchup["text"], "Bien el resultado es 4.");
        assert_eq!(catchup["thinking"], "");
    }

    /// An idle session has nothing to replay, and asking about it must not
    /// leave an entry behind for the life of the process. A turn nobody claims
    /// still talks to the socket that started it.
    #[tokio::test]
    async fn an_idle_session_has_nothing_to_catch_up_on() {
        let sinks = LiveSinks::default();
        let (started, mut started_rx) = socket();
        assert!(!sinks.attach("nadie", started.clone()).await.expect("no run"));
        assert!(sinks.sender_for("nadie").await.is_none());

        sinks
            .deliver("nadie", &chunk("hola"), &started)
            .await
            .unwrap();
        assert_eq!(frame(&mut started_rx)["content"], "hola");
    }

    /// A finished turn leaves nothing to replay: the next connection reads the
    /// transcript from disk. The devices that were watching stay watching — the
    /// next message, from either of them, is written to both.
    #[tokio::test]
    async fn a_finished_turn_leaves_nothing_to_replay() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &chunk("respuesta entera"), &started)
            .await
            .unwrap();
        sinks.settle("s1").await;

        // Still an entry — the tab is open — and nothing to catch up on.
        assert!(sinks.attach("s1", started.clone()).await.expect("watched"));
        assert_eq!(sinks.destinations("s1").await, 1);

        // The turn after it, started from another machine, reaches this one.
        let (desktop, mut desktop_rx) = socket();
        sinks.bind("s1", desktop).await;
        sinks.deliver("s1", &chunk("otra"), &started).await.unwrap();
        assert_eq!(frame(&mut desktop_rx)["content"], "otra");
    }

    /// A turn is written to every device that has the conversation open, not
    /// only to the one that sent the message — and a turn started from the other
    /// device does not leave this one behind.
    #[tokio::test]
    async fn a_turn_started_on_one_device_is_painted_on_the_other() {
        let sinks = LiveSinks::default();
        let (laptop, mut laptop_rx) = socket();
        let (desktop, mut desktop_rx) = socket();
        sinks.bind("s1", laptop.clone()).await;
        assert!(sinks.attach("s1", desktop.clone()).await.expect("live"));

        // The next message comes from the desktop.
        sinks.bind("s1", desktop).await;
        sinks.deliver("s1", &chunk("desde el otro"), &laptop).await.unwrap();

        assert_eq!(frame(&mut laptop_rx)["content"], "desde el otro");
        assert_eq!(frame(&mut desktop_rx)["content"], "desde el otro");
    }

    /// 06-12: two machines in the same conversation. The second one to
    /// open the chat used to TAKE the stream (`attach` replaced the sink), so
    /// the first watched nothing until the turn ended. Every connection open to
    /// the session sees it now, and neither of them steals it from the other.
    #[tokio::test]
    async fn every_connection_open_to_the_session_sees_the_turn() {
        let sinks = LiveSinks::default();
        let (laptop, mut laptop_rx) = socket();
        let (desktop, mut desktop_rx) = socket();
        sinks.bind("s1", laptop.clone()).await;
        assert!(sinks.attach("s1", desktop.clone()).await.expect("live"));

        sinks
            .deliver("s1", &chunk("Hola a los dos"), &laptop)
            .await
            .unwrap();

        assert_eq!(frame(&mut laptop_rx)["content"], "Hola a los dos");
        assert_eq!(frame(&mut desktop_rx)["content"], "Hola a los dos");
    }

    /// The one that arrives late is told what is already written, once, and
    /// both devices see the rest of the turn from the same place.
    #[tokio::test]
    async fn the_device_that_joins_mid_answer_is_caught_up_and_the_turn_goes_on_for_both() {
        let sinks = LiveSinks::default();
        let (laptop, mut laptop_rx) = socket();
        sinks.bind("s1", laptop.clone()).await;
        sinks
            .deliver("s1", &chunk("La respuesta va por"), &laptop)
            .await
            .unwrap();
        assert_eq!(frame(&mut laptop_rx)["content"], "La respuesta va por");

        let (phone, mut phone_rx) = socket();
        assert!(sinks.attach("s1", phone.clone()).await.expect("live"));
        let catchup = frame(&mut phone_rx);
        assert_eq!(catchup["type"], "stream_catchup");
        assert_eq!(catchup["text"], "La respuesta va por");

        sinks
            .deliver("s1", &chunk(" la mitad."), &laptop)
            .await
            .unwrap();

        // The device that was already watching is not told its own words
        // again: it has them. It only gets the step.
        assert_eq!(frame(&mut laptop_rx)["content"], " la mitad.");
        assert_eq!(frame(&mut phone_rx)["content"], " la mitad.");
    }

    /// A device that closed its tab does not become a hole: its channel is
    /// dropped from the list the next time a step is written, and the others
    /// keep receiving.
    #[tokio::test]
    async fn a_device_that_went_away_stops_being_a_destination() {
        let sinks = LiveSinks::default();
        let (laptop, _laptop_rx) = socket();
        let (phone, mut phone_rx) = socket();
        sinks.bind("s1", laptop.clone()).await;
        assert!(sinks.attach("s1", phone.clone()).await.expect("live"));
        // The laptop's tab is gone: its receiver is dropped.
        drop(_laptop_rx);

        sinks.deliver("s1", &chunk("sigue"), &phone).await.unwrap();
        assert_eq!(frame(&mut phone_rx)["content"], "sigue");

        // And the dead one is no longer listed.
        assert_eq!(sinks.destinations("s1").await, 1);
    }

    /// Asking for the same session twice from the same connection (a click on
    /// the chat it is already showing) does not make it receive every step
    /// twice.
    #[tokio::test]
    async fn the_same_connection_is_not_added_twice() {
        let sinks = LiveSinks::default();
        let (laptop, mut laptop_rx) = socket();
        sinks.bind("s1", laptop.clone()).await;
        assert!(sinks.attach("s1", laptop.clone()).await.expect("live"));
        assert_eq!(sinks.destinations("s1").await, 1);

        sinks.deliver("s1", &chunk("una vez"), &laptop).await.unwrap();
        assert_eq!(frame(&mut laptop_rx)["content"], "una vez");
        assert!(
            laptop_rx.try_recv().is_err(),
            "one step, one frame, one socket"
        );
    }

    /// The words are a catch-up, not a delta: the frame says they replace what
    /// the surface has for that reply, so it can be sent twice safely.
    #[tokio::test]
    async fn the_catch_up_travels_as_a_frame_the_web_understands() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &thought("pienso"), &started)
            .await
            .unwrap();
        sinks.deliver("s1", &chunk("Hola"), &started).await.unwrap();

        let (next, mut next_rx) = socket();
        assert!(sinks.attach("s1", next).await.expect("a run is writing"));
        let json = frame(&mut next_rx);

        assert_eq!(json["type"], "stream_catchup");
        assert_eq!(json["session_id"], "s1");
        assert_eq!(json["text"], "Hola");
        assert_eq!(json["thinking"], "pienso");
    }

    // ── 21.1: la tarjeta del permiso vuelve al recargar ────────────────────

    fn permission(tool_id: &str) -> ServerMessage {
        ServerMessage::ToolRequest {
            id: tool_id.to_string(),
            name: "WriteFile".to_string(),
            args: serde_json::json!({ "path": "notas.md" }),
            requires_approval: true,
            risk_warning: None,
            preview: None,
            session_id: "s1".to_string(),
        }
    }

    fn tool_request_without_question(tool_id: &str) -> ServerMessage {
        ServerMessage::ToolRequest {
            id: tool_id.to_string(),
            name: "ReadFile".to_string(),
            args: serde_json::json!({ "path": "notas.md" }),
            requires_approval: false,
            risk_warning: None,
            preview: None,
            session_id: "s1".to_string(),
        }
    }

    fn tool_result(tool_id: &str) -> ServerMessage {
        ServerMessage::ToolResult {
            id: tool_id.to_string(),
            output: "hecho".to_string(),
            session_id: "s1".to_string(),
            success: true,
            error: None,
        }
    }

    /// F5 con el agente esperando un permiso: la tarjeta vuelve. El turno no se
    /// ha movido —sigue esperando lo mismo— y desde la pestaña nueva se puede
    /// aprobar, porque la tarjeta lleva el mismo id que la llamada en espera.
    #[tokio::test]
    async fn a_tab_that_reloads_is_told_about_the_permission_that_is_waiting() {
        let sinks = LiveSinks::default();
        let (started, mut started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &permission("tool-1"), &started)
            .await
            .unwrap();
        // The old tab saw it; it reloads and a new connection claims the run.
        assert_eq!(frame(&mut started_rx)["type"], "tool_request");

        let (next, mut next_rx) = socket();
        assert!(sinks.attach("s1", next).await.expect("the turn is waiting"));

        let card = frame(&mut next_rx);
        assert_eq!(card["type"], "tool_request");
        assert_eq!(card["id"], "tool-1");
        assert_eq!(card["requires_approval"], true);
        assert_eq!(card["name"], "WriteFile");
        assert_eq!(card["session_id"], "s1");
    }

    /// Una llamada que no pregunta no se reenvía: no hay tarjeta que volver a
    /// pintar, y el carrusel de llamadas no es una pregunta.
    #[tokio::test]
    async fn a_call_that_asked_nothing_is_not_replayed() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &tool_request_without_question("tool-1"), &started)
            .await
            .unwrap();

        let (next, mut next_rx) = socket();
        assert!(sinks.attach("s1", next).await.expect("live"));
        assert!(
            next_rx.try_recv().is_err(),
            "nothing to replay: no words and no card"
        );
    }

    /// Aprobado (o rechazado) desde la otra pestaña, el permiso deja de estar
    /// pendiente: una pestaña que llega después no ve una tarjeta que ya no
    /// pregunta nada.
    #[tokio::test]
    async fn an_answered_permission_is_not_replayed() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &permission("tool-1"), &started)
            .await
            .unwrap();
        sinks
            .deliver("s1", &tool_result("tool-1"), &started)
            .await
            .unwrap();

        let (next, mut next_rx) = socket();
        assert!(sinks.attach("s1", next).await.expect("live"));
        assert!(next_rx.try_recv().is_err(), "the call already ran");
    }

    /// Dos permisos pendientes a la vez, y la respuesta a uno: la tarjeta que
    /// sigue esperando vuelve, la otra no.
    #[tokio::test]
    async fn only_the_permissions_still_waiting_come_back() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &permission("tool-1"), &started)
            .await
            .unwrap();
        sinks
            .deliver("s1", &permission("tool-2"), &started)
            .await
            .unwrap();
        sinks
            .deliver("s1", &tool_result("tool-1"), &started)
            .await
            .unwrap();

        let (next, mut next_rx) = socket();
        assert!(sinks.attach("s1", next).await.expect("live"));
        assert_eq!(frame(&mut next_rx)["id"], "tool-2");
        assert!(next_rx.try_recv().is_err(), "tool-1 was answered");
    }

    /// El fin del turno se lleva lo pendiente: la transcripción ya cuenta lo
    /// que pasó, y una tarjeta de un turno que acabó no se puede aprobar.
    #[tokio::test]
    async fn the_end_of_the_turn_takes_the_pending_permission_with_it() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &permission("tool-1"), &started)
            .await
            .unwrap();
        sinks.settle("s1").await;

        let (next, mut next_rx) = socket();
        assert!(sinks.attach("s1", next).await.expect("watched"));
        assert!(next_rx.try_recv().is_err(), "the turn is over");
    }

    /// El turno siguiente pregunta lo suyo: lo que esperaba el anterior no se
    /// cuela en la pestaña que abra el chat después.
    #[tokio::test]
    async fn the_next_turn_starts_with_no_permission_waiting() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &permission("tool-1"), &started)
            .await
            .unwrap();
        // A turn that starts over on this session (the person stopped it and
        // sent the message again).
        sinks.bind("s1", started.clone()).await;

        let (next, mut next_rx) = socket();
        assert!(sinks.attach("s1", next).await.expect("live"));
        assert!(next_rx.try_recv().is_err(), "the old card is gone");
    }
}
