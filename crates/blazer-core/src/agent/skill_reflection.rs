use crate::protocol::AgentMessage;
use crate::tools::skills::{build_skills_prompt, bump_skill_stats, skill_write};
use crate::PermissionMode;
use blazer_common::llm::{ChatInput, ChatMessage, LlmProvider, StreamEvent};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::helpers::{extract_xml_tag, skill_truncate};

/// Upper bound on the post-turn reflection call. It no longer rides the turn's
/// cancellation token, so this is the only thing that reclaims a stuck one.
const REFLECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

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
pub(super) fn skill_reflection_should_run(
    used_skills: bool,
    oracle_used: bool,
    toolcall_signature_count: usize,
    mode: &PermissionMode,
) -> bool {
    let did_work = used_skills || oracle_used || toolcall_signature_count >= 2;
    did_work && *mode != PermissionMode::Plan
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

/// Runs the post-turn skill reflection off the critical path. Safe to `tokio::spawn`:
/// it owns all its inputs and a clone of `event_tx`, which it drops on return
/// (closing the per-turn channel once the turn's agent is also gone).
pub(crate) async fn run_skill_reflection(input: SkillReflectionInput) {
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
        while let Some(ev) = rx.recv().await {
            match ev {
                StreamEvent::Token { content } => out.push_str(&content),
                _ => break,
            }
        }
        out
    };
    let out = match tokio::time::timeout(REFLECTION_TIMEOUT, collect).await {
        Ok(out) => out.trim().to_string(),
        Err(_) => {
            input.cancel.cancel();
            tracing::warn!(
                target: "blazer::skills",
                "skill reflection timed out after {}s; dropping it",
                REFLECTION_TIMEOUT.as_secs()
            );
            return;
        }
    };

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

    if out.is_empty() || out.starts_with("NONE") {
        return;
    }

    let name = match extract_xml_tag(&out, "NAME") {
        Some(n) => n.trim().to_string(),
        None => return,
    };
    let desc = match extract_xml_tag(&out, "DESC") {
        Some(d) => d.trim().to_string(),
        None => return,
    };
    let is_placeholder = name.is_empty()
        || name.eq_ignore_ascii_case("kebab-case-name")
        || desc.eq_ignore_ascii_case("one line: when to use it");
    if is_placeholder {
        return;
    }
    let category = extract_xml_tag(&out, "CATEGORY").unwrap_or_else(|| "general".into());

    if !input.autonomous {
        let _ = input
            .event_tx
            .send(AgentMessage::SkillNotice {
                text: skill_proposal_notice(&name, &desc),
            })
            .await;
        return;
    }

    // Autonomous (bypass): the BODY was requested, so it must be present to write.
    let body = match extract_xml_tag(&out, "BODY") {
        Some(b) if !b.trim_start().starts_with("## When to use\n...") => b,
        _ => return,
    };
    let args = serde_json::json!({
        "name": name, "category": category, "description": desc, "body": body, "scope": "global"
    });
    if skill_write(&args, input.manifest.as_deref()).await.is_ok() {
        let _ = input
            .event_tx
            .send(AgentMessage::SkillNotice {
                text: skill_saved_notice(&name, &desc),
            })
            .await;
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
            &PermissionMode::default()
        ));
        // plan mode never reflects
        assert!(!skill_reflection_should_run(
            true,
            false,
            5,
            &PermissionMode::Plan
        ));
        // oracle used → reflect
        assert!(skill_reflection_should_run(
            false,
            true,
            0,
            &PermissionMode::default()
        ));
        // >=2 tool signatures → reflect
        assert!(skill_reflection_should_run(
            false,
            false,
            2,
            &PermissionMode::default()
        ));
    }
}
