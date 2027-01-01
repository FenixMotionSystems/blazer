use blazer_common::lang::pick;
use blazer_common::tx;

/// True when the host-capabilities manifest wires a runner workspace (web chat),
/// i.e. `workspace.runner` is present. Gates the "keep this workspace?" proposal.
pub(super) fn runner_backed(manifest: Option<&str>) -> bool {
    manifest
        .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
        .and_then(|v| {
            v.get("workspace")
                .and_then(|w| w.get("runner"))
                .map(|r| r.is_object())
        })
        .unwrap_or(false)
}

/// Argument keys that only ever reach the UI, never the effect of a call.
/// `bash` takes a `description` "shown in the UI above this tool card" (and
/// `web` takes a `title`) precisely so the model can narrate what it is about
/// to do. Including them here made the doom-loop detector trivially defeated:
/// repeating one identical command five times while rewording the narration
/// produced five different signatures, so nothing ever looked like a loop.
const COSMETIC_ARG_KEYS: &[&str] = &["description", "title", "label", "summary"];

/// The arguments with the narration fields removed, so two calls that differ
/// only in how they were described compare equal. Falls back to the raw value
/// if it is not an object — a non-object has no keys to strip.
pub(super) fn effectful_arguments(arguments: &serde_json::Value) -> String {
    let Some(object) = arguments.as_object() else {
        return arguments.to_string();
    };
    let mut object = object.clone();
    for key in COSMETIC_ARG_KEYS {
        object.remove(*key);
    }
    // Sorted so argument order cannot disguise a repeat either.
    serde_json::to_string(&serde_json::Value::Object(object)).unwrap_or_default()
}

pub(super) fn batch_signature(tool_calls: &[crate::tools::parser::ToolCallRequest]) -> String {
    tool_calls
        .iter()
        .map(|c| format!("{}|{}", c.name, effectful_arguments(&c.arguments)))
        .collect::<Vec<_>>()
        .join(";")
}

pub(super) fn push_signature(sigs: &mut std::collections::VecDeque<String>, sig: String) {
    while sigs.len() >= 3 {
        sigs.pop_front();
    }
    sigs.push_back(sig);
}

/// Why a turn stopped, stated in terms the person can act on. Names what
/// repeated and how many times, because "the agent got stuck" on its own
/// gives the reader nothing to go on.
pub(super) fn repetition_notice(
    repeats: usize,
    tools: &str,
    mode: crate::agent_profile::PermissionMode,
) -> String {
    tx!(
        "Turn stopped: the agent asked for the same thing {repeats} times in a row ({tools}) and there was nobody to approve or reject it. None of those calls ran. {}",
        "Turno detenido: el agente ha pedido {repeats} veces seguidas lo mismo ({tools}) y no había nadie que lo apruebe o lo rechace. Ninguna de esas llamadas se ha ejecutado. {}",
        how_to_make_it_ask_again(mode)
    )
}

/// The last sentence of a repetition notice, for the mode the session is
/// actually in.
///
/// It used to say "quita YOLO para que pueda preguntarte" in every mode — and
/// the notice fired in `auto` (30-11), where YOLO was not on and there was
/// nothing to remove: advice that does not match the screen is worse than no
/// advice, because it sends the person to the wrong command.
fn how_to_make_it_ask_again(mode: crate::agent_profile::PermissionMode) -> &'static str {
    use crate::agent_profile::PermissionMode;
    match mode {
        PermissionMode::Yolo => pick(
            "Tell it what to do, or turn YOLO off so it can ask you.",
            "Dile qué hacer, o quita YOLO para que pueda preguntarte.",
        ),
        PermissionMode::BypassPermissions => pick(
            "Tell it what to do, or leave a mode that does not ask (auto/yolo) so it can ask you.",
            "Dile qué hacer, o sal de un modo que no pregunta (auto/yolo) para que pueda preguntarte.",
        ),
        PermissionMode::Swarm => pick(
            "Tell it what to do, or leave the swarm so it can ask you.",
            "Dile qué hacer, o sal del enjambre para que pueda preguntarte.",
        ),
        _ => pick("Tell it what to do.", "Dile qué hacer."),
    }
}

pub(super) fn is_doom_loop(sigs: &std::collections::VecDeque<String>) -> bool {
    sigs.len() == 3 && sigs.iter().all(|s| s == &sigs[0])
}

/// How many consecutive turns have repeated the same batch, counted back from
/// the newest — which is the one just recorded. The signature queue is capped
/// at three, so this saturates there.
/// The notice when the stop came from the same RESULT coming back, not the
/// same request.
pub(super) fn output_repetition_notice(
    tools: &str,
    mode: crate::agent_profile::PermissionMode,
) -> String {
    tx!(
        "Turn stopped: the agent got the same result again and again ({tools}) and there was nobody to approve or reject it. The last call did not run. {}",
        "Turno detenido: el agente ha recibido el mismo resultado una y otra vez ({tools}) y no había nadie que lo apruebe o lo rechace. La última llamada no se ha ejecutado. {}",
        how_to_make_it_ask_again(mode)
    )
}

pub(super) fn repeat_count(sigs: &std::collections::VecDeque<String>) -> usize {
    let Some(newest) = sigs.back() else {
        return 0;
    };
    sigs.iter().rev().take_while(|s| *s == newest).count()
}

/// Whether a detected loop needs the turn ended rather than a permission
/// asked for.
///
/// The existing response to a loop is to force an approval prompt, which only
/// works when a person is there to deny it. Under YOLO and under the auto
/// modes every call is approved by definition, so the prompt is answered
/// before it is read and the loop runs to the iteration cap — measured on a
/// session that repeated one identical `grep` five times while the run burned
/// the provider's request quota. Detecting a loop and then asking a question
/// nobody is there to answer is worse than not detecting it, because it looks
/// like a safeguard.
///
/// So: with a human gate, keep asking. With nobody home, end the turn and say
/// what repeated, which is the information the person needs to unstick it.
pub(super) fn loop_needs_human_gate(permission_mode_allows_anything: bool) -> bool {
    !permission_mode_allows_anything
}

/// After hitting the iteration cap, decide whether to auto-continue the turn:
/// keep going only while there is meaningful context budget left (< 90% used).
/// `max_context` of 0 means unknown → don't auto-continue. Pure — unit-tested.
pub(super) fn should_auto_continue_after_cap(used_tokens: usize, max_context: usize) -> bool {
    if max_context == 0 {
        return false;
    }
    (used_tokens as f64) < (max_context as f64) * 0.90
}

/// Final notice when the turn truly stops (context near full), phrased as a
/// continuable pause rather than a failure. Pure — unit-tested.
pub(super) fn turn_paused_notice(used_tokens: usize, max_context: usize) -> String {
    let window = if max_context > 0 {
        max_context.to_string()
    } else {
        // Zero means nobody declared a window. Printing "of 0" would read as a
        // measurement; it is the absence of one, and it is the case most
        // likely to stop a member early for no good reason.
        "unknown".to_string()
    };
    format!(
        "{TURN_PAUSED_PREFIX}: {used_tokens} tokens of a {window} window. \
         Send a message to continue."
    )
}

/// The stable half of the notice. Everything after it is the measurement,
/// which changes every time — so the recogniser matches on this and only this.
const TURN_PAUSED_PREFIX: &str = "Reached this turn's limit (context nearly full)";

/// Is this error text the pause above rather than a real failure?
///
/// The notice travels as `AgentMessage::Error` because that is the only
/// variant every surface already renders, so the member monitor cannot tell
/// the two apart by variant alone. Comparing against the single function that
/// produces the text is what stops the two from drifting. Pure — unit-tested.
pub(super) fn is_turn_paused_notice(message: &str) -> bool {
    message.trim_start().starts_with(TURN_PAUSED_PREFIX)
}

// =============================================================================
// Output-limit truncation (finish_reason=length)
// =============================================================================

/// Note appended ONCE per turn to the tool-results block when the stream that
/// produced the tool calls ended with finish_reason=length: long content the
/// model was writing (plans, file bodies) may have been silently truncated by
/// the output token limit, so it must verify what landed and resume.
pub(super) const TRUNCATED_OUTPUT_TOOL_RESULTS_NOTE: &str = "\n[System note: your previous response hit the output token limit (finish_reason=length). Content you were writing may be TRUNCATED — verify (plan_read/read_file) and continue exactly where it stopped.]\n";

/// User-message note injected (up to MAX_TRUNCATION_RETRIES per turn) when a
/// response WITHOUT tool calls was cut off by the output token limit — the
/// turn must not end on half an answer.
pub(super) const TRUNCATED_OUTPUT_CONTINUE_NOTE: &str = "[System note: your previous response hit the output token limit (finish_reason=length) and was cut off. Continue exactly where you stopped — do not restart or repeat what you already wrote.]";

/// Cap on consecutive truncation continuations per turn: without it a model
/// stuck against the output limit would loop forever.
pub(super) const MAX_TRUNCATION_RETRIES: usize = 2;

/// `SessionEntry::Assistant::kind` for the final report of a Deep Research
/// run. The client renders a message carrying it as a card that opens the
/// canvas instead of dumping 8 KB of markdown into the chat, and it lives on
/// disk so that survives a refresh.
pub(super) const RESEARCH_REPORT_KIND: &str = "research_report";

/// Whether to append the truncation note to this iteration's tool-results
/// block: only when the stream was cut by the output limit
/// (finish_reason=length — NOT null/"stop"/"tool_calls") and the note has not
/// been sent yet this turn. Pure — unit-tested.
pub(super) fn truncation_note_for_tool_results(
    finish_reason: Option<&str>,
    note_already_added: bool,
) -> Option<&'static str> {
    if !note_already_added && finish_reason == Some("length") {
        Some(TRUNCATED_OUTPUT_TOOL_RESULTS_NOTE)
    } else {
        None
    }
}

/// Whether to inject the "continue exactly where you stopped" note and keep
/// the loop alive: a non-empty reply with NO tool calls that ended because of
/// the output token limit, up to MAX_TRUNCATION_RETRIES per turn. Distinct
/// from the thinking-only nudge: that one covers an empty visible turn; this
/// covers a response cut by the limit. Pure —
/// unit-tested.
pub(super) fn should_continue_after_truncation(
    finish_reason: Option<&str>,
    has_tool_calls: bool,
    response_is_empty: bool,
    retries_so_far: usize,
) -> bool {
    !has_tool_calls
        && finish_reason == Some("length")
        && !response_is_empty
        && retries_so_far < MAX_TRUNCATION_RETRIES
}

/// The `kind` to persist on an assistant message. `None` for ordinary prose.
///
/// A Deep Research run persists one assistant message per batch of tool calls
/// — a verified run wrote 20+ of them — and only the LAST one is the report.
/// Marking them all would put a report card on every search the run made,
/// which is worse than marking none. So the mark is keyed on the shape of the
/// turn at the moment it is written:
///
/// - `has_tool_calls` is the real separator. Every mid-run message carries the
///   batch it is about to execute; the report is the one that asks for nothing
///   more, which is exactly the condition that ends the loop below.
/// - `will_continue_after_truncation` takes back the one case where a toolless
///   message is still not the last word: a reply cut by the output limit, which
///   the turn resumes into a second message. Marking the stump would render
///   half a report as a finished one.
///
/// Not keyed on the server's `should_refresh_session_metadata`: that fires on
/// `ServerMessage::Done`, in the websocket loop, long after this entry has
/// already been appended to the JSONL — and it does not exist at all for the
/// TUI, which runs this same loop. Pure — unit-tested.
pub(super) fn assistant_message_kind(
    is_research_turn: bool,
    has_tool_calls: bool,
    will_continue_after_truncation: bool,
) -> Option<String> {
    if is_research_turn && !has_tool_calls && !will_continue_after_truncation {
        return Some(RESEARCH_REPORT_KIND.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_profile::PermissionMode;
    use crate::tools::parser::ToolCallRequest;
    use std::collections::VecDeque;

    fn call(name: &str, args: serde_json::Value) -> ToolCallRequest {
        ToolCallRequest {
            name: name.into(),
            arguments: args,
        }
    }

    /// Reported live 2026-09-16: a whole audit swarm "crashed". It had not.
    /// Every member had stopped with the notice below — a PAUSE that invites
    /// the coordinator to send another message — and the monitor turned it
    /// into `Failed` plus a closed handle, so the message it asked for could
    /// never arrive. The notice and its recogniser live together here so they
    /// cannot drift apart.
    #[test]
    fn the_pause_notice_is_recognised_and_a_real_error_is_not() {
        assert!(is_turn_paused_notice(&turn_paused_notice(7_372, 8_192)));
        assert!(!is_turn_paused_notice(
            "chat × responses http 400: invalid_request_error"
        ));
        assert!(!is_turn_paused_notice(""));
    }

    /// Asked for 2026-09-18, to be able to test a swarm and have the
    /// coordinator report what actually happened: the notice said the context
    /// was nearly full and never said how full, or of what. Three members
    /// stopped on it with a 272k window and the numbers existed nowhere a
    /// person could read them.
    #[test]
    fn the_pause_notice_carries_the_numbers_that_caused_it() {
        let notice = turn_paused_notice(244_800, 272_000);
        assert!(notice.contains("244800"), "{notice}");
        assert!(notice.contains("272000"), "{notice}");
        assert!(notice.contains("Send a message to continue"), "{notice}");
    }

    /// An unknown window is the case that produces the worst surprises, so it
    /// has to say so rather than print a zero.
    #[test]
    fn an_unknown_window_is_named_not_printed_as_zero() {
        let notice = turn_paused_notice(1_000, 0);
        assert!(is_turn_paused_notice(&notice), "{notice}");
        assert!(notice.contains("unknown"), "{notice}");
        assert!(!notice.contains(" 0 "), "{notice}");
    }

    #[test]
    fn no_loop_with_fewer_than_three() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        assert!(!is_doom_loop(&sigs));
    }

    #[test]
    fn detects_three_identical() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        assert!(is_doom_loop(&sigs));
    }

    #[test]
    fn no_loop_on_three_distinct() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "b".into());
        push_signature(&mut sigs, "c".into());
        assert!(!is_doom_loop(&sigs));
    }

    #[test]
    fn no_loop_when_streak_broken() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "b".into());
        assert!(!is_doom_loop(&sigs));
    }

    #[test]
    fn cap_at_three_evicts_oldest() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "a".into());
        push_signature(&mut sigs, "b".into());
        assert_eq!(sigs.len(), 3);
        assert!(!is_doom_loop(&sigs));
    }

    #[test]
    fn signature_distinguishes_args() {
        let s1 = batch_signature(&[call("read_file", serde_json::json!({"path": "a.rs"}))]);
        let s2 = batch_signature(&[call("read_file", serde_json::json!({"path": "b.rs"}))]);
        assert_ne!(s1, s2);
    }

    #[test]
    fn signature_distinguishes_names() {
        let s1 = batch_signature(&[call("read_file", serde_json::json!({"path": "a.rs"}))]);
        let s2 = batch_signature(&[call("edit_file", serde_json::json!({"path": "a.rs"}))]);
        assert_ne!(s1, s2);
    }

    #[test]
    fn signature_stable_for_same_batch() {
        let batch = [
            call("read_file", serde_json::json!({"path": "a.rs"})),
            call("read_file", serde_json::json!({"path": "b.rs"})),
        ];
        assert_eq!(batch_signature(&batch), batch_signature(&batch));
    }

    /// The exact shape seen in the TUI: one `grep` command run five times while
    /// the model rewrote its own narration each turn. Byte-identical effect,
    /// different `description` — and the loop went unnoticed.
    #[test]
    fn signature_ignores_cosmetic_description() {
        let cmd = "grep -rn \"Status\" crates/blazer-core/src/protocol.rs";
        let narrated = |desc: &str| {
            call(
                "bash",
                serde_json::json!({
                    "command": cmd,
                    "description": desc,
                    "read_after": "head -20",
                }),
            )
        };
        let s1 = batch_signature(&[narrated("Find Status lines in protocol.rs")]);
        let s2 = batch_signature(&[narrated("Find Status variant in protocol.rs")]);
        assert_eq!(s1, s2, "narration must not change the signature");

        let mut sigs = VecDeque::new();
        for desc in ["one", "two", "three"] {
            push_signature(&mut sigs, batch_signature(&[narrated(desc)]));
        }
        assert!(
            is_doom_loop(&sigs),
            "three identical commands reworded must read as a doom loop"
        );
    }

    #[test]
    fn signature_ignores_web_title() {
        let page = |title: &str| {
            call(
                "web_fetch",
                serde_json::json!({"url": "https://example.com", "title": title}),
            )
        };
        assert_eq!(
            batch_signature(&[page("Home")]),
            batch_signature(&[page("Página principal")])
        );
    }

    /// Stripping narration must not make genuinely different calls look equal.
    #[test]
    fn signature_still_separates_effectful_differences() {
        let with = |cmd: &str, desc: &str| {
            call(
                "bash",
                serde_json::json!({"command": cmd, "description": desc}),
            )
        };
        assert_ne!(
            batch_signature(&[with("grep -rn A f.rs", "find A")]),
            batch_signature(&[with("grep -rn B f.rs", "find A")]),
        );
    }

    #[test]
    fn signature_ignores_argument_order() {
        let s1 = batch_signature(&[call(
            "bash",
            serde_json::json!({"command": "ls", "background": false, "cwd": "/tmp"}),
        )]);
        let s2 = batch_signature(&[call(
            "bash",
            serde_json::json!({"cwd": "/tmp", "background": false, "command": "ls"}),
        )]);
        assert_eq!(s1, s2);
    }

    #[test]
    fn effectful_arguments_keeps_non_objects() {
        assert_eq!(effectful_arguments(&serde_json::json!("bare")), "\"bare\"");
        assert_eq!(effectful_arguments(&serde_json::json!(7)), "7");
    }

    #[test]
    fn repeat_count_counts_consecutive_turns() {
        let mut sigs = VecDeque::new();
        push_signature(&mut sigs, "a".into());
        assert_eq!(repeat_count(&sigs), 1, "the newest turn always counts");
        push_signature(&mut sigs, "a".into());
        assert_eq!(repeat_count(&sigs), 2);
        assert!(
            !is_doom_loop(&sigs),
            "two in a row is ordinary work, not a loop"
        );
        push_signature(&mut sigs, "a".into());
        assert_eq!(repeat_count(&sigs), 3);
        assert!(is_doom_loop(&sigs));
        // A different batch resets the run: the person does not have to wait
        // out a repeat to get their agent back.
        push_signature(&mut sigs, "b".into());
        assert_eq!(repeat_count(&sigs), 1);
        assert!(!is_doom_loop(&sigs));
    }

    /// The whole point of the change: under a mode that approves everything,
    /// asking again is not a safeguard, it is a gesture. The turn ends instead.
    #[test]
    fn a_loop_with_nobody_at_the_prompt_ends_the_turn() {
        // YOLO and the auto modes approve every call in the batch, so no prompt
        // would ever be denied.
        assert!(!loop_needs_human_gate(true));
        // Default and Plan still put a person in front of it.
        assert!(loop_needs_human_gate(false));
    }

    #[test]
    fn the_repetition_notice_says_what_repeated_and_that_nothing_ran() {
        let notice = repetition_notice(3, "bash, bash", PermissionMode::Yolo);
        assert!(notice.contains('3'), "the count is in it: {notice}");
        assert!(
            notice.contains("bash, bash"),
            "the tools are named: {notice}"
        );
        assert!(
            notice.contains("Ninguna de esas llamadas se ha ejecutado"),
            "and the person is told nothing ran: {notice}"
        );
    }

    #[test]
    fn the_repetition_notice_speaks_english_when_the_person_does() {
        let notice = blazer_common::lang::with_spanish(false, || {
            repetition_notice(3, "bash, bash", PermissionMode::Yolo)
        });
        assert!(notice.starts_with("Turn stopped:"), "{notice}");
        assert!(notice.contains("None of those calls ran"), "{notice}");
        assert!(notice.contains("turn YOLO off"), "{notice}");
    }

    /// The notice fired in `auto` on 30-11 and told the person to take YOLO
    /// off, which was not on. Advice has to match the mode the session is in.
    #[test]
    fn the_advice_names_the_mode_the_session_is_really_in() {
        let yolo = repetition_notice(3, "bash", PermissionMode::Yolo);
        assert!(yolo.contains("quita YOLO"), "{yolo}");

        let auto = repetition_notice(3, "bash", PermissionMode::BypassPermissions);
        assert!(
            !auto.contains("YOLO para"),
            "auto must not send the person to the YOLO switch: {auto}"
        );
        assert!(auto.contains("no pregunta"), "{auto}");

        let asking = repetition_notice(3, "bash", PermissionMode::Default);
        assert!(
            !asking.contains("YOLO") && asking.contains("Dile qué hacer"),
            "a mode that already asks gets no switch advice: {asking}"
        );

        let repeated_output = output_repetition_notice("bash", PermissionMode::Default);
        assert!(!repeated_output.contains("YOLO"), "{repeated_output}");
    }

    #[test]
    fn continues_when_context_has_room() {
        assert!(should_auto_continue_after_cap(40_000, 1_000_000));
    }

    #[test]
    fn stops_when_context_nearly_full() {
        assert!(!should_auto_continue_after_cap(950_000, 1_000_000));
    }

    #[test]
    fn stops_when_context_unknown() {
        assert!(!should_auto_continue_after_cap(40_000, 0));
    }

    #[test]
    fn runner_backed_detects_runner_block() {
        assert!(!runner_backed(None));
        assert!(!runner_backed(Some("{\"workspace\":{}}")));
        assert!(!runner_backed(Some("not json")));
        assert!(runner_backed(Some(
            "{\"workspace\":{\"runner\":{\"workspaceId\":\"x\"}}}"
        )));
    }

    #[test]
    fn truncation_note_fires_only_on_length_and_only_once() {
        // The one case that must fire.
        assert_eq!(
            truncation_note_for_tool_results(Some("length"), false),
            Some(TRUNCATED_OUTPUT_TOOL_RESULTS_NOTE)
        );
        // Already sent this turn → never twice.
        assert_eq!(truncation_note_for_tool_results(Some("length"), true), None);
        // Normal finishes must NOT trigger the warning.
        assert_eq!(truncation_note_for_tool_results(None, false), None);
        assert_eq!(truncation_note_for_tool_results(Some("stop"), false), None);
        assert_eq!(
            truncation_note_for_tool_results(Some("tool_calls"), false),
            None
        );
    }

    #[test]
    fn truncation_continue_only_for_empty_toolcall_cut_replies() {
        // Fires: no tool calls, non-empty reply, cut by the limit.
        assert!(should_continue_after_truncation(
            Some("length"),
            false,
            false,
            0
        ));
        // Tool calls in flight → the tool-results note path owns the warning.
        assert!(!should_continue_after_truncation(
            Some("length"),
            true,
            false,
            0
        ));
        // Empty reply → nothing to continue.
        assert!(!should_continue_after_truncation(
            Some("length"),
            false,
            true,
            0
        ));
        // stop / tool_calls / null finish reasons never trigger it.
        assert!(!should_continue_after_truncation(
            Some("stop"),
            false,
            false,
            0
        ));
        assert!(!should_continue_after_truncation(
            Some("tool_calls"),
            false,
            false,
            0
        ));
        assert!(!should_continue_after_truncation(None, false, false, 0));
        // Capped at MAX_TRUNCATION_RETRIES per turn.
        assert!(should_continue_after_truncation(
            Some("length"),
            false,
            false,
            MAX_TRUNCATION_RETRIES - 1
        ));
        assert!(!should_continue_after_truncation(
            Some("length"),
            false,
            false,
            MAX_TRUNCATION_RETRIES
        ));
    }

    // ---- assistant_message_kind -------------------------------------------
    //
    // The report is the LAST thing a research run says. Every earlier
    // assistant message in the run carries a batch of tool calls, so
    // "no tool calls" is what separates the report from the 20+ messages
    // before it.

    #[test]
    fn an_ordinary_turn_is_just_prose() {
        assert!(assistant_message_kind(false, false, false).is_none());
    }

    #[test]
    fn a_research_turn_ends_in_a_report() {
        assert_eq!(
            assistant_message_kind(true, false, false).as_deref(),
            Some(RESEARCH_REPORT_KIND)
        );
    }

    // The one that matters: a research run persists one assistant message per
    // batch of tool calls. Marking those would put a report card on every
    // search the run made.
    #[test]
    fn the_tool_call_batches_of_a_research_run_are_not_reports() {
        assert!(
            assistant_message_kind(true, true, false).is_none(),
            "a message that still has tool calls is mid-run, not the report"
        );
    }

    // A reply cut by the output limit has no tool calls either, but the turn
    // continues and a later message finishes the report. Marking the stump
    // would render half a report as a finished one.
    #[test]
    fn a_truncated_reply_is_not_the_report_yet() {
        assert!(
            assistant_message_kind(true, false, true).is_none(),
            "the turn continues after a truncation, so this is not the last word"
        );
    }

    #[test]
    fn an_ordinary_turn_is_never_a_report_whatever_its_shape() {
        for has_tool_calls in [false, true] {
            for truncated in [false, true] {
                assert!(assistant_message_kind(false, has_tool_calls, truncated).is_none());
            }
        }
    }
}
