use blazer_client::swarm_wake::TargetedWakeQueue;
use blazer_core::{AgentEventId, AgentSessionId, MailboxWake, WakePolicy};
use std::collections::HashSet;
use std::sync::{Arc, Barrier, Mutex};

fn wake(target_session_id: AgentSessionId, wake_policy: WakePolicy) -> MailboxWake {
    MailboxWake {
        target_session_id,
        event_id: AgentEventId::new(),
        wake_policy,
    }
}

#[test]
fn concurrent_hints_are_targeted_coalesced_and_never_wake_is_ignored() {
    for _ in 0..50 {
        let first = AgentSessionId::new();
        let second = AgentSessionId::new();
        let queue = Arc::new(Mutex::new(TargetedWakeQueue::default()));
        let barrier = Arc::new(Barrier::new(3));
        let mut producers = Vec::new();

        for target in [first.clone(), second.clone()] {
            let queue = Arc::clone(&queue);
            let barrier = Arc::clone(&barrier);
            producers.push(std::thread::spawn(move || {
                barrier.wait();
                let mut queue = queue.lock().unwrap();
                assert!(queue.schedule(wake(target.clone(), WakePolicy::IfIdleStartTurn)));
                assert!(!queue.schedule(wake(target, WakePolicy::IfIdleStartTurn)));
            }));
        }

        barrier.wait();
        for producer in producers {
            producer.join().unwrap();
        }

        let mut queue = queue.lock().unwrap();
        assert!(!queue.schedule(wake(first.clone(), WakePolicy::NeverWake)));
        assert_eq!(queue.len(), 2);
        let delivered = HashSet::from([queue.pop().unwrap(), queue.pop().unwrap()]);
        assert_eq!(delivered, HashSet::from([first, second]));
        assert!(queue.is_empty());
    }
}
