//! The note a child agent gets when it concludes without having looked at all.
//!
//! On 03-12 a design sub-agent handed in a draft without opening a single file.
//! The result card said «terminó sin usar herramientas», and it was right: the
//! coordinator had paid a model call for an opinion about code nobody had read.
//!
//! Nothing here reads the model's prose or weighs the words of its task. The
//! evidence is one count — tool calls made in the run — plus the fact that a
//! child is not the agent talking to the person: nobody is watching a child
//! work, so a fluent draft and a read one look the same from the outside. That
//! is what the note is for, and it costs exactly one call, once.
//!
//! What the reference harnesses do, read on 03-12: opencode has this shape of
//! nudge for a required `structured_output` tool and counts with
//! `usedTools()`/`recordedOutput()` over the durable history
//! (`packages/core/src/plugin/goal.ts:92`, `tool/plugin/codemode-agents.ts:172`);
//! codex has a work gate that is a no-op (`codex-rs/core/src/rollout_budget/work_gate.rs:44`);
//! neither nudges a child for concluding with nothing read. This is the only
//! one of the three that knows what a child was told to look at — and it still
//! does not parse the task to find out.

/// The whole note. It says what happened, that it is not acceptable as it
/// stands, and what to do — including what to do when the task needs no file,
/// so a child asked for an opinion is not pushed into reading for show.
pub(super) const NOTE: &str = "[System note: you are finishing this task without having used a \
    single tool — nothing read, nothing searched, nothing run. You have not read a single file. \
    If the answer depends on files, code or state you have not seen, read it now and rewrite the \
    answer from what is really there. If the task needs no file at all (an opinion, a plan, a \
    design), say in one line that you read nothing and answer from what you were given.]";

/// Whether the note applies: a child whose one answer is the deliverable, and a
/// run that made no tool call at all.
///
/// Two kinds of child are not this, and both were found by the suite rather
/// than by thinking: a **swarm member** is addressed again and again, so its
/// next message can say what was missing, and nagging it would cost a call on
/// every exchange (fourteen swarm tests — and the same tool, `sub_agent`, is
/// what gives birth to a member inside a swarm turn); a **resumed** child is
/// continuing a session, and what it read before this run is in the history it
/// was rebuilt from (two resume tests).
pub(super) fn applies(concludes_once: bool, tool_calls_in_run: usize) -> bool {
    concludes_once && tool_calls_in_run == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rule is the count and who is running, never the task's words: a
    /// child that read something is left alone, a swarm member is left alone
    /// (its next message is the nudge), and so is the agent the person is
    /// talking to (it can be told, and an answer from what the model knows is
    /// a real answer).
    #[test]
    fn a_child_that_used_no_tool_is_the_case_and_nothing_else_is() {
        assert!(applies(true, 0));
        assert!(!applies(true, 1), "one read is having looked");
        assert!(!applies(false, 0), "a member, or the agent talking to the person");
        assert!(!applies(false, 3));
    }

    /// The note is model-facing text: it has to name what did not happen and
    /// leave a way out for a task that needs no file.
    #[test]
    fn the_note_says_what_did_not_happen_and_what_to_do() {
        assert!(NOTE.contains("not read a single file"));
        assert!(NOTE.contains("If the task needs no file at all"));
    }
}
