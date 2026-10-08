use crate::protocol::AgentMessage;
use crate::tools::skills::{build_skills_prompt, bump_skill_stats, skill_write};
use crate::PermissionMode;
use blazer_common::llm::{ChatInput, ChatMessage, LlmProvider, StreamEvent};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::helpers::{extract_xml_tag, skill_truncate, strip_thinking_blocks};

/// Upper bound on the post-turn reflection call. It no longer rides the turn's
/// cancellation token, so this is the only thing that reclaims a stuck one.
const REFLECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

/// How every reflection ends, named.
///
/// The bug this exists for: `run_skill_reflection` had seven bare `return`s and
/// not one of them said anything. A provider error, a timeout, a model that
/// answered NONE and a model whose XML we failed to parse were all the same
/// observable event — nothing — so the feature could stop working and stay
/// broken indefinitely with no signal anywhere. Every terminal path now names
/// itself; the caller logs it, and tests assert on it instead of on silence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReflectionOutcome {
    /// The model judged the turn not worth saving. The expected common case.
    NothingToSave,
    /// The provider never finished inside `REFLECTION_TIMEOUT`.
    TimedOut,
    /// The provider reported an error mid-stream.
    ProviderError(String),
    /// The stream closed without a single token.
    EmptyResponse,
    /// Not a NONE, but no usable `<SKILL>` block either.
    Unparseable { missing: &'static str },
    /// The model echoed the prompt's own template instead of filling it in.
    TemplatePlaceholder,
    /// Offered to the user as a proposal (any non-bypass mode).
    Proposed,
    /// Written to the skill store and announced (bypass mode only).
    Saved,
    /// Bypass mode found a skill but `skill_write` refused it.
    WriteFailed(String),
}

/// For each skill loaded this turn, decide success: explicitly UNHELPFUL → false,
/// otherwise true (HELPFUL or unmentioned). Robust to a missing/garbled block.
pub(super) fn skill_used_verdict(
    reflection_out: &str,
    used: &[String],
) -> std::collections::HashMap<String, bool> {
    let csv = |tag: &str| -> Vec<String> {
        extract_xml_tag(reflection_out, tag)
            .map(|s| {
                s.split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let unhelpful = csv("UNHELPFUL");
    used.iter()
        .map(|name| (name.clone(), !unhelpful.iter().any(|u| u == name)))
        .collect()
}

/// Builds the system prompt for the post-turn skill reflection. Pure (no `self`)
/// so the BODY/non-BODY branch is unit-testable. `autonomous` = BypassPermissions:
/// only that mode writes the skill and therefore needs the full `<BODY>`.
pub(super) fn build_reflection_system(
    existing_skills: &str,
    used_now: &[String],
    propose_keep: bool,
    oracle_used: bool,
    autonomous: bool,
) -> String {
    let _ = oracle_used; // oracle only changes the user-prompt hint, not the system text
    let skill_shape = if autonomous {
        "<SKILL><NAME>kebab-case-name</NAME><CATEGORY>one-word</CATEGORY><DESC>one line: when to use it</DESC><BODY>## When to use\n...\n## Steps\n1. ...</BODY></SKILL>"
    } else {
        "<SKILL><NAME>kebab-case-name</NAME><CATEGORY>one-word</CATEGORY><DESC>one line: when to use it</DESC></SKILL>"
    };
    let mut system = format!(
        "/no_think You decide if the just-finished task produced a REUSABLE, generalizable procedure worth saving as a skill (not a one-off answer).\n\
If NOT worth saving, reply exactly: NONE\n\
If worth saving, reply ONLY with this XML and nothing else:\n\
{}\n\
Do not duplicate an existing skill from this list:\n{}",
        skill_shape, existing_skills
    );
    if !used_now.is_empty() {
        system.push_str(&format!(
            "\nYou loaded these skills this turn: {}. ALSO append exactly one block telling which actually helped:\n<USED><HELPFUL>comma,separated</HELPFUL><UNHELPFUL>comma,separated</UNHELPFUL></USED>\nOmit any you are unsure about.",
            used_now.join(", ")
        ));
    }
    if propose_keep {
        system.push_str(
            "\nThis turn ran commands inside an EPHEMERAL runner workspace. If it built up state that's worth keeping beyond this session (a cloned repo, an installed toolchain, a configured environment), ALSO append exactly one block:\n<KEEPWS><REASON>one short line: what's worth keeping</REASON></KEEPWS>\nOmit it entirely if the work was one-off or trivial.",
        );
    }
    system
}

/// Whether the post-turn reflection should run at all. Mirrors the old inline
/// gate: needs some signal of real work, and never runs in Plan mode.
///
/// Sub-agents are excluded (reported live 2026-09-12: a swarm member wrote
/// `auditable-readout-pilot` into the user's global library on its own). Three
/// reasons, in order of weight:
///
/// * **Cost.** Each reflection is a full model call of its own. It ran at the
///   end of EVERY member turn, so a five-member swarm paid five invisible
///   calls per round on top of the work itself.
/// * **Partial view.** A member only ever sees its delegated fragment, never
///   the user's actual request — so it distils from the wrong context.
/// * **Nobody reads it.** The notice lands in the member's own transcript, a
///   pane the user may never open, and in auto mode the skill is already
///   written by then.
///
/// The coordinator still reflects, and it sees every member's result, so
/// genuinely reusable work is not lost — it is distilled once, by the agent
/// that knows what was asked.
pub(super) fn skill_reflection_should_run(
    used_skills: bool,
    oracle_used: bool,
    toolcall_signature_count: usize,
    mode: &PermissionMode,
    is_subagent: bool,
) -> bool {
    let did_work = used_skills || oracle_used || toolcall_signature_count >= 2;
    did_work && *mode != PermissionMode::Plan && !is_subagent
}

pub(super) fn skill_proposal_notice(name: &str, desc: &str) -> String {
    format!("💡 Aprendí algo reutilizable que podría guardar como skill: **{name}** — {desc}. ¿La guardo? Dímelo y la añado.")
}

pub(super) fn skill_saved_notice(name: &str, desc: &str) -> String {
    format!("📎 Skill guardada (modo auto): **{name}** — {desc}. Si no te sirve, dime «quita la skill {name}» y la borro.")
}

pub(super) fn workspace_keep_notice(reason: &str) -> String {
    format!("💾 Este workspace es efímero y se limpiará cuando esté inactivo, pero ahora contiene algo que vale la pena conservar: {reason}. ¿Quieres que lo mantenga? Dilo y lo persisto — y lo guardo como receta de workspace reutilizable.")
}

pub(crate) struct SkillReflectionInput {
    pub user_input: String,
    pub final_answer: String,
    pub used_now: Vec<String>,
    pub oracle_used: bool,
    pub propose_keep: bool,
    /// permission_mode == BypassPermissions: the only mode that writes the skill.
    pub autonomous: bool,
    pub manifest: Option<String>,
    pub provider: Arc<dyn LlmProvider>,
    pub event_tx: mpsc::Sender<AgentMessage>,
    pub cancel: CancellationToken,
}

/// The reflection answer as the parser should see it.
///
/// Two things ride on the same token stream as the XML and neither is a reason
/// to throw the answer away: a reasoning model's `<think>` block (the OpenAI
/// client re-emits `reasoning_content` as `<think>…</think>` tokens, so every
/// reasoning model's reflection arrives prefixed with one), and the markdown
/// fence small models like to wrap XML in. Stripping both here is what makes
/// the parse tolerant of realistic output instead of only the idealised form.
fn clean_reflection_output(raw: &str) -> String {
    let without_thinking = strip_thinking_blocks(raw);
    without_thinking
        .lines()
        .filter(|line| !line.trim_start().starts_with("```"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Whitespace-collapsed form, for comparing model text against a literal we
/// put in the prompt without depending on how the model reflowed it.
fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when `<BODY>` is the prompt's own stub echoed back rather than a real
/// procedure.
///
/// This used to be `body.trim_start().starts_with("## When to use\n...")` — an
/// exact match on one literal spelling, including the newline. Any drift (an
/// extra blank line, `## When to use ...` on one line) sailed past it, and a
/// *genuine* body that opened with the same heading was at the mercy of the
/// same coin flip. Compare on collapsed whitespace and only against the stub:
/// the heading followed immediately by the literal ellipsis. A real body says
/// something after the heading, so it survives. `skill_write` re-validates
/// anyway, so a miss here is caught one layer down.
fn is_template_body(body: &str) -> bool {
    let collapsed = collapse_ws(body).to_ascii_lowercase();
    collapsed.is_empty() || collapsed.starts_with("## when to use ...")
}

/// Runs the post-turn skill reflection off the critical path. Safe to `tokio::spawn`:
/// it owns all its inputs and a clone of `event_tx`, which it drops on return
/// (closing the per-turn channel once the turn's agent is also gone).
///
/// Delegates to [`reflect`] so that every way this can end has a name, and logs
/// it. Nothing here is allowed to fail quietly: this runs in a detached task
/// where a silent `return` is invisible forever.
pub(crate) async fn run_skill_reflection(input: SkillReflectionInput) {
    let started = std::time::Instant::now();
    let outcome = reflect(input).await;
    let elapsed_ms = started.elapsed().as_millis();
    match &outcome {
        // Working-as-intended endings: debug, so a `blazer_core=debug` run can
        // still tell "the model said no" apart from "it never ran".
        ReflectionOutcome::NothingToSave
        | ReflectionOutcome::Proposed
        | ReflectionOutcome::Saved => {
            tracing::debug!(
                target: "blazer::skills",
                outcome = ?outcome,
                elapsed_ms,
                "skill reflection finished"
            );
        }
        // Everything else means the feature did not work this turn. Say so.
        _ => {
            tracing::warn!(
                target: "blazer::skills",
                outcome = ?outcome,
                elapsed_ms,
                "skill reflection produced nothing usable"
            );
        }
    }
}

async fn reflect(input: SkillReflectionInput) -> ReflectionOutcome {
    let existing = build_skills_prompt(input.manifest.as_deref()).unwrap_or_default();
    let system = build_reflection_system(
        &existing,
        &input.used_now,
        input.propose_keep,
        input.oracle_used,
        input.autonomous,
    );
    let oracle_hint = if input.oracle_used {
        " If the oracle was consulted, capture its fix as the skill body."
    } else {
        ""
    };
    let prompt = format!(
        "User asked:\n{}\n\nFinal answer/outcome:\n{}\n\nWas a reusable skill demonstrated?{}",
        skill_truncate(&input.user_input, 1500),
        skill_truncate(&input.final_answer, 2500),
        oracle_hint,
    );

    let mut rx = input.provider.stream_completion(
        ChatInput {
            system,
            messages: vec![ChatMessage::text("user", &prompt)],
            temperature: Some(0.2),
            ..Default::default()
        },
        input.cancel.clone(),
    );
    // The reflection owns its cancellation token so an ordinary turn cancel can't
    // kill it (see the spawn site), which leaves nothing to stop a wedged provider
    // call. This bound is that stop: a reflection is one short, low-temperature
    // completion, so anything past it is stuck rather than slow.
    let collect = async {
        let mut out = String::new();
        let mut error = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                StreamEvent::Token { content } => out.push_str(&content),
                // A failed reflection call used to look exactly like a model
                // with nothing to save: `_ => break` swallowed the error and
                // left `out` empty. Carry it out so the caller can say so.
                StreamEvent::Error { message } => {
                    error = Some(message);
                    break;
                }
                StreamEvent::Done { .. } => break,
                // Not answers, and NOT a reason to stop reading. The old
                // catch-all `break` meant any provider that put one of these
                // ahead of the text truncated the reflection to nothing.
                // Mirrors how the Goal-mode judge drains its stream.
                StreamEvent::Reasoning(_)
                | StreamEvent::ToolCalls(_)
                | StreamEvent::Usage(_)
                | StreamEvent::CacheUsage { .. } => {}
            }
        }
        (out, error)
    };
    let (out, stream_error) = match tokio::time::timeout(REFLECTION_TIMEOUT, collect).await {
        Ok((out, error)) => (out.trim().to_string(), error),
        Err(_) => {
            input.cancel.cancel();
            return ReflectionOutcome::TimedOut;
        }
    };
    if let Some(message) = stream_error {
        return ReflectionOutcome::ProviderError(message);
    }

    if !input.used_now.is_empty() {
        for (name, ok) in skill_used_verdict(&out, &input.used_now) {
            let _ = bump_skill_stats(input.manifest.as_deref(), &name, ok);
        }
    }

    if input.propose_keep {
        if let Some(reason) = extract_xml_tag(&out, "REASON")
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .filter(|_| out.contains("<KEEPWS>"))
        {
            let _ = input
                .event_tx
                .send(AgentMessage::SkillNotice {
                    text: workspace_keep_notice(&reason),
                })
                .await;
        }
    }

    if out.is_empty() {
        return ReflectionOutcome::EmptyResponse;
    }
    // Parse the cleaned text, not the raw stream: a reasoning model prefixes
    // every answer with a `<think>` block, so `out.starts_with("NONE")` was
    // false even for a plain NONE and the turn fell through to be reported as
    // a parse failure instead.
    let cleaned = clean_reflection_output(&out);
    if cleaned.is_empty() || cleaned.starts_with("NONE") {
        return ReflectionOutcome::NothingToSave;
    }

    let name = match extract_xml_tag(&cleaned, "NAME") {
        Some(n) => n.trim().to_string(),
        None => return ReflectionOutcome::Unparseable { missing: "NAME" },
    };
    let desc = match extract_xml_tag(&cleaned, "DESC") {
        Some(d) => d.trim().to_string(),
        None => return ReflectionOutcome::Unparseable { missing: "DESC" },
    };
    let is_placeholder = name.is_empty()
        || name.eq_ignore_ascii_case("kebab-case-name")
        || desc.eq_ignore_ascii_case("one line: when to use it");
    if is_placeholder {
        return ReflectionOutcome::TemplatePlaceholder;
    }
    let category = extract_xml_tag(&cleaned, "CATEGORY").unwrap_or_else(|| "general".into());

    // Autonomous (bypass) is the only mode that writes, and the only mode that
    // asked for a `<BODY>`. Without a usable one there is nothing to save — but
    // the finding itself is still real, so fall back to proposing it rather
    // than dropping it. Losing the body used to lose the whole notice too.
    let body = if input.autonomous {
        extract_xml_tag(&cleaned, "BODY").filter(|b| !is_template_body(b))
    } else {
        None
    };

    let Some(body) = body else {
        let _ = input
            .event_tx
            .send(AgentMessage::SkillNotice {
                text: skill_proposal_notice(&name, &desc),
            })
            .await;
        return ReflectionOutcome::Proposed;
    };

    let args = serde_json::json!({
        "name": name, "category": category, "description": desc, "body": body, "scope": "global"
    });
    match skill_write(&args, input.manifest.as_deref()).await {
        Ok(_) => {
            let _ = input
                .event_tx
                .send(AgentMessage::SkillNotice {
                    text: skill_saved_notice(&name, &desc),
                })
                .await;
            ReflectionOutcome::Saved
        }
        Err(e) => ReflectionOutcome::WriteFailed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_used_skills_by_verdict() {
        let out =
            "<SKILL>...</SKILL>\n<USED><HELPFUL>a, b</HELPFUL><UNHELPFUL>c</UNHELPFUL></USED>";
        let used = vec![
            "a".to_string(),
            "b".to_string(),
            "c".to_string(),
            "d".to_string(),
        ];
        let v = skill_used_verdict(out, &used);
        assert_eq!(v.get("a"), Some(&true));
        assert_eq!(v.get("b"), Some(&true));
        assert_eq!(v.get("c"), Some(&false)); // explicitly unhelpful
        assert_eq!(v.get("d"), Some(&true)); // used but unmentioned → presumed ok
    }

    #[test]
    fn malformed_verdict_defaults_all_true() {
        let used = vec!["a".to_string()];
        let v = skill_used_verdict("garbage no tags", &used);
        assert_eq!(v.get("a"), Some(&true));
    }

    #[test]
    fn reflection_system_includes_body_only_when_autonomous() {
        let with_body = build_reflection_system("", &[], false, false, /*autonomous=*/ true);
        assert!(
            with_body.contains("<BODY>"),
            "bypass mode must request the full skill body"
        );

        let no_body = build_reflection_system("", &[], false, false, /*autonomous=*/ false);
        assert!(
            !no_body.contains("<BODY>"),
            "non-bypass must NOT request a body (wasted tokens)"
        );
        assert!(
            no_body.contains("<NAME>") && no_body.contains("<DESC>"),
            "still needs name + desc"
        );
    }

    #[test]
    fn reflection_system_adds_used_and_keepws_blocks_when_flagged() {
        let used = vec!["alpha".to_string(), "beta".to_string()];
        let s = build_reflection_system(
            "", &used, /*propose_keep=*/ true, /*oracle=*/ false, false,
        );
        assert!(s.contains("<USED>"), "must ask which loaded skills helped");
        assert!(
            s.contains("<KEEPWS>"),
            "must offer the workspace-keep block"
        );
    }

    #[test]
    fn proposal_notice_text_names_the_skill_and_asks_permission() {
        let text = skill_proposal_notice("deploy-server", "push the server image to aura");
        assert!(text.contains("deploy-server"));
        assert!(text.contains("push the server image to aura"));
        assert!(
            text.contains("¿La guardo?"),
            "must ask the user to authorize"
        );
    }

    #[test]
    fn saved_notice_text_announces_and_offers_removal() {
        let text = skill_saved_notice("deploy-server", "push the server image to aura");
        assert!(text.contains("deploy-server"));
        assert!(
            text.to_lowercase().contains("quita la skill"),
            "must tell the user how to remove it"
        );
    }

    #[test]
    fn skill_gate_skips_trivial_and_plan_mode() {
        // not enough work (default, non-plan mode)
        assert!(!skill_reflection_should_run(
            false,
            false,
            1,
            &PermissionMode::default(),
            false
        ));
        // plan mode never reflects
        assert!(!skill_reflection_should_run(
            true,
            false,
            5,
            &PermissionMode::Plan,
            false
        ));
        // oracle used → reflect
        assert!(skill_reflection_should_run(
            false,
            true,
            0,
            &PermissionMode::default(),
            false
        ));
        // >=2 tool signatures → reflect
        assert!(skill_reflection_should_run(
            false,
            false,
            2,
            &PermissionMode::default(),
            false
        ));
    }

    // Reported live 2026-09-12: a swarm member authored and (in auto mode)
    // SAVED `auditable-readout-pilot` into the global skill library by itself.
    // Every member reflecting at the end of every turn also meant one extra
    // model call per member per round, paid invisibly.
    #[test]
    fn a_sub_agent_never_reflects_however_much_work_it_did() {
        // Same inputs that make a coordinator reflect...
        assert!(skill_reflection_should_run(
            true,
            true,
            9,
            &PermissionMode::BypassPermissions,
            false
        ));
        // ...produce nothing at all for a member.
        assert!(!skill_reflection_should_run(
            true,
            true,
            9,
            &PermissionMode::BypassPermissions,
            true
        ));
    }
}

/// Tests for the reflection RUN, not just its pure helpers.
///
/// Everything below the pure helpers used to be untested: `run_skill_reflection`
/// had seven silent `return`s and no test drove a single one of them, which is
/// exactly how the "Aprendí algo reutilizable…" notice could stop appearing
/// without a red test anywhere. These drive the real async path with a scripted
/// provider and assert on the named outcome, so a future silent regression
/// fails a test instead of a user.
#[cfg(test)]
mod reflection_run_tests {
    use super::*;
    use blazer_common::llm::{LlmHealth, ReasoningTrace};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    /// Answers one reflection call with a scripted event sequence.
    struct ScriptedReflectionProvider {
        events: Mutex<Option<Vec<StreamEvent>>>,
    }

    impl ScriptedReflectionProvider {
        fn new(events: Vec<StreamEvent>) -> Self {
            Self {
                events: Mutex::new(Some(events)),
            }
        }
    }

    impl LlmProvider for ScriptedReflectionProvider {
        fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            _input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            let events = self
                .events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .unwrap_or_default();
            let (tx, rx) = mpsc::channel(32);
            tokio::spawn(async move {
                for event in events {
                    let _ = tx.send(event).await;
                }
            });
            rx
        }
    }

    fn token(text: &str) -> StreamEvent {
        StreamEvent::Token {
            content: text.to_string(),
        }
    }

    fn done() -> StreamEvent {
        StreamEvent::Done {
            tokens_predicted: 1,
            tokens_evaluated: 1,
            duration_ms: 1,
            finish_reason: None,
        }
    }

    /// Run one reflection over a scripted stream; returns the outcome and every
    /// notice it emitted.
    async fn run(events: Vec<StreamEvent>, autonomous: bool) -> (ReflectionOutcome, Vec<String>) {
        let (event_tx, mut event_rx) = mpsc::channel(8);
        let outcome = reflect(SkillReflectionInput {
            user_input: "arregla el jack de auriculares".into(),
            final_answer: "hecho: alsactl store".into(),
            used_now: vec![],
            oracle_used: false,
            propose_keep: false,
            autonomous,
            manifest: None,
            provider: Arc::new(ScriptedReflectionProvider::new(events)),
            event_tx,
            cancel: CancellationToken::new(),
        })
        .await;
        let mut notices = Vec::new();
        while let Ok(AgentMessage::SkillNotice { text }) = event_rx.try_recv() {
            notices.push(text);
        }
        (outcome, notices)
    }

    /// The realistic shape, not the idealised one: a reasoning model streams its
    /// `<think>` block onto the same token channel, then fences the XML and
    /// pretty-prints it across lines. Every one of those was a silent death.
    #[tokio::test]
    async fn a_messy_reasoning_model_answer_still_proposes_the_skill() {
        let (outcome, notices) = run(
            vec![
                token("<think>\nEl usuario arregló el auto-mute del jack. "),
                token("¿Es reutilizable? Sí, sirve para cualquier portátil Linux.\n</think>\n\n"),
                token("```xml\n<SKILL>\n  <NAME>fix-alsa-auto-mute</NAME>\n"),
                token("  <CATEGORY>troubleshooting</CATEGORY>\n"),
                token("  <DESC>persist the ALSA mixer state with alsactl store</DESC>\n"),
                token("</SKILL>\n```\n"),
                StreamEvent::Reasoning(ReasoningTrace::Plain {
                    text: "thought".into(),
                }),
                done(),
            ],
            false,
        )
        .await;
        assert_eq!(outcome, ReflectionOutcome::Proposed);
        assert_eq!(notices.len(), 1, "exactly one proposal notice");
        assert!(
            notices[0].contains("fix-alsa-auto-mute") && notices[0].contains("¿La guardo?"),
            "the notice must name the skill and ask permission: {}",
            notices[0]
        );
    }

    /// A reasoning model's plain "no" arrives as `<think>…</think>NONE`, which
    /// `out.starts_with("NONE")` never matched — so the normal, correct case was
    /// reported (and would now be logged) as a parse failure.
    #[tokio::test]
    async fn a_none_behind_a_thinking_block_is_read_as_nothing_to_save() {
        let (outcome, notices) = run(
            vec![
                token("<think>Trivial, un comando suelto.</think>\nNONE"),
                done(),
            ],
            false,
        )
        .await;
        assert_eq!(outcome, ReflectionOutcome::NothingToSave);
        assert!(notices.is_empty());
    }

    /// The silent failure this whole investigation is about: a provider error
    /// was indistinguishable from "the model had nothing to save".
    #[tokio::test]
    async fn a_provider_error_is_reported_not_swallowed() {
        let (outcome, notices) = run(
            vec![StreamEvent::Error {
                message: "502 from the backend".into(),
            }],
            false,
        )
        .await;
        assert_eq!(
            outcome,
            ReflectionOutcome::ProviderError("502 from the backend".into())
        );
        assert!(notices.is_empty());
    }

    /// `_ => break` also stopped the read on any non-token event, so a provider
    /// that emitted one before the text lost the whole answer.
    #[tokio::test]
    async fn a_non_token_event_before_the_text_does_not_truncate_the_answer() {
        let (outcome, _) = run(
            vec![
                StreamEvent::Reasoning(ReasoningTrace::Plain {
                    text: "leading trace".into(),
                }),
                token("<SKILL><NAME>deploy-server</NAME><CATEGORY>ops</CATEGORY><DESC>push the image</DESC></SKILL>"),
                done(),
            ],
            false,
        )
        .await;
        assert_eq!(outcome, ReflectionOutcome::Proposed);
    }

    /// An empty stream is a real failure (the call produced nothing), and must
    /// not be filed under "the model said no".
    #[tokio::test]
    async fn an_empty_stream_is_not_reported_as_nothing_to_save() {
        let (outcome, _) = run(vec![done()], false).await;
        assert_eq!(outcome, ReflectionOutcome::EmptyResponse);
    }

    /// Bypass mode with a real body: written and announced.
    #[tokio::test]
    async fn bypass_mode_saves_a_body_that_only_reflowed_the_template_headings() {
        let _home = crate::test_support::blazer_home_guard();
        let (outcome, notices) = run(
            vec![
                token("<think>vale la pena</think>\n<SKILL><NAME>fix-alsa-auto-mute</NAME>"),
                token("<CATEGORY>troubleshooting</CATEGORY><DESC>persist ALSA state</DESC>"),
                // Opens with the same heading the prompt's stub used. The old
                // exact-prefix check made this a coin flip on formatting.
                token("<BODY>## When to use\n\nWhen the headphone jack auto-mute resets on boot.\n\n## Steps\n1. `alsactl store`</BODY></SKILL>"),
                done(),
            ],
            true,
        )
        .await;
        assert_eq!(outcome, ReflectionOutcome::Saved);
        assert_eq!(notices.len(), 1);
        assert!(
            notices[0].contains("quita la skill"),
            "the saved notice must say how to remove it: {}",
            notices[0]
        );
    }

    /// Bypass mode with the prompt's stub echoed back: still rejected as a
    /// template, but the finding is no longer thrown away — it falls back to a
    /// proposal instead of vanishing.
    #[tokio::test]
    async fn bypass_mode_falls_back_to_a_proposal_when_the_body_is_the_template() {
        let _home = crate::test_support::blazer_home_guard();
        let (outcome, notices) = run(
            vec![
                token("<SKILL><NAME>fix-alsa-auto-mute</NAME><CATEGORY>ops</CATEGORY>"),
                token("<DESC>persist ALSA state</DESC>"),
                token("<BODY>## When to use ...\n## Steps\n1. ...</BODY></SKILL>"),
                done(),
            ],
            true,
        )
        .await;
        assert_eq!(outcome, ReflectionOutcome::Proposed);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("¿La guardo?"));
    }

    /// The placeholder guard still holds: a model echoing the whole template
    /// must not produce a skill called "kebab-case-name".
    #[tokio::test]
    async fn an_echoed_template_is_named_as_such() {
        let (outcome, notices) = run(
            vec![
                token("<SKILL><NAME>kebab-case-name</NAME><CATEGORY>one-word</CATEGORY><DESC>one line: when to use it</DESC></SKILL>"),
                done(),
            ],
            false,
        )
        .await;
        assert_eq!(outcome, ReflectionOutcome::TemplatePlaceholder);
        assert!(notices.is_empty());
    }

    /// Prose that never emitted the XML: a real failure, named by which tag was
    /// missing rather than returning nothing.
    #[tokio::test]
    async fn an_answer_without_the_xml_names_the_missing_tag() {
        let (outcome, _) = run(
            vec![
                token("Sí, creo que se aprendió algo reutilizable sobre ALSA."),
                done(),
            ],
            false,
        )
        .await;
        assert_eq!(outcome, ReflectionOutcome::Unparseable { missing: "NAME" });
    }

    /// A provider that never answers must be reclaimed by the timeout and say
    /// so — the reflection owns its own token, so nothing else can free it.
    #[tokio::test(start_paused = true)]
    async fn a_wedged_provider_times_out_and_reports_it() {
        struct StallingProvider;
        impl LlmProvider for StallingProvider {
            fn health(
                &self,
            ) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
                Box::pin(async {
                    Ok(LlmHealth {
                        status: "ok".into(),
                        slots_idle: None,
                        slots_processing: None,
                    })
                })
            }
            fn stream_completion(
                &self,
                _input: ChatInput,
                cancel: CancellationToken,
            ) -> mpsc::Receiver<StreamEvent> {
                let (tx, rx) = mpsc::channel(4);
                tokio::spawn(async move {
                    cancel.cancelled().await;
                    drop(tx);
                });
                rx
            }
        }
        let (event_tx, _event_rx) = mpsc::channel(4);
        let outcome = reflect(SkillReflectionInput {
            user_input: "algo".into(),
            final_answer: "algo".into(),
            used_now: vec![],
            oracle_used: false,
            propose_keep: false,
            autonomous: false,
            manifest: None,
            provider: Arc::new(StallingProvider),
            event_tx,
            cancel: CancellationToken::new(),
        })
        .await;
        assert_eq!(outcome, ReflectionOutcome::TimedOut);
    }

    #[test]
    fn cleaning_keeps_the_xml_and_drops_the_reasoning_and_fences() {
        let cleaned = clean_reflection_output(
            "<think>dudas</think>\n```xml\n<SKILL><NAME>a</NAME></SKILL>\n```",
        );
        assert_eq!(cleaned, "<SKILL><NAME>a</NAME></SKILL>");
    }

    #[test]
    fn only_the_stub_counts_as_a_template_body() {
        assert!(is_template_body("## When to use\n...\n## Steps\n1. ..."));
        assert!(is_template_body("## When to use ...")); // reflowed onto one line
        assert!(is_template_body("   "));
        assert!(
            !is_template_body("## When to use\nWhen the jack resets on boot.\n## Steps\n1. store"),
            "a real body opening with the same heading must survive"
        );
    }
}
