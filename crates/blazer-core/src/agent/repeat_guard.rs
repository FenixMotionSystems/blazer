//! Breaking a model out of a loop it cannot see it is in.
//!
//! A model that calls the same tool with the same arguments three times is not
//! making progress, and it will keep going: nothing in its own output tells it
//! that the last result was identical to the one before. Left alone it burns
//! the budget and stops only when a cap trips, which reads to the user as "the
//! search took ten minutes" rather than "it asked the same question nine
//! times".
//!
//! Borrowed from DeepSeek's harness, including the three details that make it
//! work rather than merely exist:
//!
//! - the count is taken **after** execution, so a call that was *refused*
//!   counts too — a model hammering a denied tool is exactly the loop worth
//!   breaking, and it is the loop our own gates create;
//! - arguments are compared with their keys sorted, so `{a,b}` and `{b,a}` are
//!   one call rather than two;
//! - anything the user says resets the streak, because a person stepping in
//!   changes what the next identical call means.
//!
//! It only ever advises. Refusing the call would be the wrong tool here: the
//! repetition is a symptom, and the model is the only party that can choose a
//! different approach.

/// Consecutive-identical-call counts at which the model is told, each louder
/// than the last.
const THRESHOLDS: [u32; 3] = [3, 5, 8];

/// How much of the arguments the loud reminder quotes back.
const ARGUMENTS_PREVIEW_CHARS: usize = 500;

#[derive(Default)]
pub(super) struct RepeatGuard {
    /// The call being repeated, as `name` plus key-sorted arguments.
    signature: Option<String>,
    /// How many times in a row it has now been made.
    run: u32,
}

impl RepeatGuard {
    /// Record a completed call and return the advice the model should see, if
    /// this repetition has reached a threshold.
    pub(super) fn observe(&mut self, name: &str, arguments: &serde_json::Value) -> Option<String> {
        let signature = format!("{name}\u{0}{}", canonical(arguments));
        if self.signature.as_deref() == Some(signature.as_str()) {
            self.run += 1;
        } else {
            self.signature = Some(signature);
            self.run = 1;
        }
        if !THRESHOLDS.contains(&self.run) {
            return None;
        }
        Some(if self.run == THRESHOLDS[0] {
            "[System note: you have now made the same tool call with identical arguments \
             several times in a row. Read the previous result carefully before calling again — \
             if the task is not finished, try a different approach or different arguments \
             rather than repeating the call.]"
                .to_string()
        } else {
            format!(
                "[System note: repeated tool call detected.\n- tool: {name}\n\
                 - consecutive calls: {}\n- arguments: {}\n\
                 These calls are not making progress. Do not call this tool with these exact \
                 arguments again. Read the latest result and choose a different action, \
                 different arguments, or finish with what you already have.]",
                self.run,
                preview(arguments),
            )
        })
    }

    /// A person said something, so the streak no longer means what it meant.
    pub(super) fn user_spoke(&mut self) {
        self.signature = None;
        self.run = 0;
    }
}

/// Arguments as a string that does not depend on key order.
fn canonical(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let body: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{key}:{}", canonical(&map[key])))
                .collect();
            format!("{{{}}}", body.join(","))
        }
        serde_json::Value::Array(items) => {
            let body: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", body.join(","))
        }
        other => other.to_string(),
    }
}

fn preview(value: &serde_json::Value) -> String {
    let rendered = canonical(value);
    match rendered.char_indices().nth(ARGUMENTS_PREVIEW_CHARS) {
        Some((at, _)) => format!("{}…", &rendered[..at]),
        None => rendered,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_call_made_once_is_not_a_loop() {
        let mut guard = RepeatGuard::default();
        assert!(guard.observe("web_search", &json!({"query": "a"})).is_none());
        assert!(guard.observe("web_search", &json!({"query": "b"})).is_none());
    }

    #[test]
    fn the_third_identical_call_earns_a_word() {
        let mut guard = RepeatGuard::default();
        let args = json!({"query": "molex mega-fit"});
        assert!(guard.observe("web_search", &args).is_none());
        assert!(guard.observe("web_search", &args).is_none());
        let advice = guard.observe("web_search", &args).expect("three is a loop");
        assert!(advice.contains("different approach"), "{advice}");
    }

    #[test]
    fn the_fifth_names_the_tool_and_the_arguments() {
        let mut guard = RepeatGuard::default();
        let args = json!({"query": "molex mega-fit"});
        let mut last = None;
        for _ in 0..5 {
            last = guard.observe("web_search", &args);
        }
        let advice = last.expect("five is a louder loop");
        assert!(advice.contains("web_search"), "{advice}");
        assert!(advice.contains("molex mega-fit"), "{advice}");
        assert!(advice.contains("consecutive calls: 5"), "{advice}");
    }

    #[test]
    fn key_order_does_not_disguise_the_same_call() {
        let mut guard = RepeatGuard::default();
        guard.observe("web_search", &json!({"query": "x", "max_results": 5}));
        guard.observe("web_search", &json!({"max_results": 5, "query": "x"}));
        let advice = guard.observe("web_search", &json!({"query": "x", "max_results": 5}));
        assert!(advice.is_some(), "reordered keys are the same call");
    }

    #[test]
    fn a_person_stepping_in_resets_the_streak() {
        let mut guard = RepeatGuard::default();
        let args = json!({"query": "x"});
        guard.observe("read_file", &args);
        guard.observe("read_file", &args);
        guard.user_spoke();
        assert!(
            guard.observe("read_file", &args).is_none(),
            "after the user speaks, the next call starts a new streak"
        );
    }

    #[test]
    fn a_different_tool_breaks_the_streak() {
        let mut guard = RepeatGuard::default();
        let args = json!({"query": "x"});
        guard.observe("web_search", &args);
        guard.observe("web_search", &args);
        guard.observe("web_fetch", &args);
        assert!(guard.observe("web_search", &args).is_none());
    }
}
