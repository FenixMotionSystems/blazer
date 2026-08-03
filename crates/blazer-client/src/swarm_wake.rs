use blazer_core::{AgentSessionId, MailboxWake, WakePolicy};
use std::collections::{HashSet, VecDeque};

/// Coalesced, session-addressed wake hints for a local host.
///
/// The queue intentionally stores no event payload. The durable mailbox is
/// authoritative; this only remembers which exact session should inspect it.
#[derive(Default)]
pub struct TargetedWakeQueue {
    queued: HashSet<AgentSessionId>,
    order: VecDeque<AgentSessionId>,
}

impl TargetedWakeQueue {
    pub fn schedule(&mut self, wake: MailboxWake) -> bool {
        if matches!(wake.wake_policy, WakePolicy::NeverWake) {
            return false;
        }
        self.schedule_session(wake.target_session_id)
    }

    pub fn schedule_session(&mut self, session_id: AgentSessionId) -> bool {
        if !self.queued.insert(session_id.clone()) {
            return false;
        }
        self.order.push_back(session_id);
        true
    }

    pub fn pop(&mut self) -> Option<AgentSessionId> {
        let session_id = self.order.pop_front()?;
        self.queued.remove(&session_id);
        Some(session_id)
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}
