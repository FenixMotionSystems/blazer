//! Where a session's live turn is being written to, and what it has written.
//!
//! A run lives on the server, not in the tab: reloading the page replaces the
//! connection while the agent keeps working. So the destination is looked up per
//! message instead of captured once, and a client that asks for a session claims
//! its stream.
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

/// One session's live destination and the reply it is writing.
struct LiveSession {
    sink: UnboundedSender<WsMessage>,
    written: LiveCatchup,
}

/// The socket a running session is currently speaking to.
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
    /// A turn is starting: point its events at this connection, and forget
    /// whatever the previous turn had written.
    pub async fn bind(&self, session_id: &str, tx: UnboundedSender<WsMessage>) {
        if session_id.is_empty() {
            return;
        }
        let written = LiveCatchup::default();
        self.0
            .write()
            .await
            .insert(session_id.to_string(), LiveSession { sink: tx, written });
    }

    /// Move a live run's stream to this connection, and hand it what the run
    /// has written so far as the FIRST frame it receives from it.
    ///
    /// The frame goes out under the same lock that moves the sink. Sent after
    /// releasing it, a step written in between reached the new socket before
    /// the catch-up and was then overwritten by it — the words replace what the
    /// reply holds, so that step was simply lost, which is the bug the catch-up
    /// exists to fix, one chunk smaller.
    ///
    /// `false` when the session has no run in flight: there is nothing to catch
    /// up on, and binding every session a user merely clicks through would grow
    /// the map for the life of the process.
    pub async fn attach(
        &self,
        session_id: &str,
        tx: UnboundedSender<WsMessage>,
    ) -> Result<bool, serde_json::Error> {
        let mut map = self.0.write().await;
        let Some(entry) = map.get_mut(session_id) else {
            return Ok(false);
        };
        entry.sink = tx.clone();
        if !entry.written.is_empty() {
            let frame = serde_json::to_string(&entry.written.frame(session_id))?;
            let _ = tx.send(WsMessage::Text(frame.into()));
        }
        Ok(true)
    }

    /// Stop tracking a session — its run is over.
    pub async fn release(&self, session_id: &str) {
        self.0.write().await.remove(session_id);
    }

    /// The sender to use for this session, if one is bound and still open.
    pub async fn sender_for(&self, session_id: &str) -> Option<UnboundedSender<WsMessage>> {
        let bound = self
            .0
            .read()
            .await
            .get(session_id)
            .map(|l| l.sink.clone())?;
        (!bound.is_closed()).then_some(bound)
    }

    /// Send one step of a live turn to whoever is watching it, keeping what the
    /// step says about the reply in flight.
    ///
    /// One call, not two on purpose. The connection that watches and the words
    /// kept are read under the same lock: reading them apart leaves a window
    /// where a tab that reloads is told the words written *before* a step and
    /// then never receives that step at all, because it went to the socket that
    /// had already left. That is the lost-sentence-mid-answer this exists to
    /// prevent.
    pub async fn deliver(
        &self,
        session_id: &str,
        step: &ServerMessage,
        fallback: &UnboundedSender<WsMessage>,
    ) -> Result<(), serde_json::Error> {
        let frame = serde_json::to_string(step)?;
        let sink = {
            let mut map = self.0.write().await;
            match map.get_mut(session_id) {
                Some(live) => {
                    live.keep(step);
                    if live.sink.is_closed() {
                        fallback.clone()
                    } else {
                        live.sink.clone()
                    }
                }
                None => fallback.clone(),
            }
        };
        let _ = sink.send(WsMessage::Text(frame.into()));
        Ok(())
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
            ServerMessage::NewGeneration { .. } => self.written = LiveCatchup::default(),
            _ => {}
        }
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

    /// The connection that just arrived is the one the rest of the answer goes
    /// to, and the one that left hears nothing more.
    #[tokio::test]
    async fn the_next_chunk_goes_to_the_connection_that_just_arrived() {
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

        assert!(old.try_recv().is_err(), "the reloaded socket is gone");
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

    /// A finished run leaves nothing behind: the next connection reads the
    /// transcript from disk, not a replay of a turn that already ended.
    #[tokio::test]
    async fn a_finished_run_is_forgotten() {
        let sinks = LiveSinks::default();
        let (started, _started_rx) = socket();
        sinks.bind("s1", started.clone()).await;
        sinks
            .deliver("s1", &chunk("respuesta entera"), &started)
            .await
            .unwrap();
        sinks.release("s1").await;

        let (next, _next_rx) = socket();
        assert!(!sinks.attach("s1", next).await.expect("no run"));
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
}
