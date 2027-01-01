//! The research plan gate.
//!
//! Deliberately NOT `ask_user`. That tool means "ask the human something", so
//! a model handed it to present a plan writes the plan's own sub-questions as
//! questions for the human, and then narrates an approval nobody gave. This
//! tool has no question field: the host writes the prompt and the options, the
//! model only names what it wants approved.

use anyhow::Context;
use serde_json::Value;

/// The two options the host puts on the card. The model never chooses these.
pub const APPROVE_OPTION: &str = "Aceptar";
pub const REJECT_OPTION: &str = "Rechazar";

/// The question the host asks on the model's behalf.
pub fn gate_question() -> &'static str {
    blazer_common::lang::pick(
        "Do you approve this research plan?",
        "¿Apruebas este plan de investigación?",
    )
}

#[derive(Clone, Debug)]
pub struct ProposePlanRequest {
    /// One line naming what the plan will investigate — the card's copy.
    pub summary: String,
    /// The plan file just written, when the model names it.
    pub plan_file: Option<String>,
}

pub fn parse_propose_plan_request(args: &Value) -> anyhow::Result<ProposePlanRequest> {
    let summary = args
        .get("summary")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .context("propose_plan requires a non-empty 'summary'")?
        .to_string();

    let plan_file = args
        .get("plan_file")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    Ok(ProposePlanRequest { summary, plan_file })
}

#[derive(Clone, Debug)]
pub enum PlanVerdict {
    Approved,
    /// Rejection or free-text feedback — both mean "not yet".
    ChangesRequested(String),
}

/// Only the approve option approves.
///
/// Anything else — the reject option, free text, an empty answer — is
/// "changes requested". Free text is feedback, and feedback is not consent:
/// the previous implementation flipped the run's approved flag on ANY answered
/// ask, so pressing Rechazar opened the network just as well as Aceptar.
pub fn verdict_from_answer(answer: &str) -> PlanVerdict {
    let trimmed = answer.trim();
    if trimmed.eq_ignore_ascii_case(APPROVE_OPTION) {
        return PlanVerdict::Approved;
    }
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(REJECT_OPTION) {
        return PlanVerdict::ChangesRequested("El usuario no aprobó el plan.".to_string());
    }
    PlanVerdict::ChangesRequested(trimmed.to_string())
}

/// The tool result the model reads.
///
/// It states the verdict as a fact and names the next move, so the model never
/// has to infer either. A refusal that does not carry its remedy makes the
/// model guess, and it guesses "approved".
pub fn render_plan_verdict(verdict: &PlanVerdict) -> String {
    match verdict {
        PlanVerdict::Approved => "Verdict: approved\n\
             The user approved the plan. Begin executing it, starting with the \
             first sub-question."
            .to_string(),
        PlanVerdict::ChangesRequested(feedback) => format!(
            "Verdict: changes requested\n\
             The user did NOT approve the plan. What they said:\n{feedback}\n\
             Revise the plan with `plan_edit`, then call `propose_plan` again. \
             Do not search until a verdict says approved."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_takes_the_summary() {
        let request = parse_propose_plan_request(&json!({
            "summary": "Alternativas al Molex Mega-Fit",
            "plan_file": "alternativas-mega-fit.md"
        }))
        .unwrap();
        assert_eq!(request.summary, "Alternativas al Molex Mega-Fit");
        assert_eq!(
            request.plan_file.as_deref(),
            Some("alternativas-mega-fit.md")
        );
    }

    #[test]
    fn parse_rejects_an_empty_summary() {
        assert!(parse_propose_plan_request(&json!({ "summary": "   " })).is_err());
    }

    #[test]
    fn plan_file_is_optional() {
        let request = parse_propose_plan_request(&json!({ "summary": "Algo" })).unwrap();
        assert!(request.plan_file.is_none());
    }

    // The whole point of the tool: a rejection must not read as an approval.
    #[test]
    fn rejecting_is_not_approving() {
        assert!(matches!(
            verdict_from_answer("Rechazar"),
            PlanVerdict::ChangesRequested(_)
        ));
        assert!(matches!(
            verdict_from_answer("rechazar"),
            PlanVerdict::ChangesRequested(_)
        ));
        assert!(matches!(
            verdict_from_answer("Aceptar"),
            PlanVerdict::Approved
        ));
        assert!(matches!(
            verdict_from_answer("aceptar"),
            PlanVerdict::Approved
        ));
    }

    // Free text is feedback, not consent. The user typing "mejor busca en
    // inglés" has NOT approved anything.
    #[test]
    fn free_text_is_feedback_not_consent() {
        match verdict_from_answer("mejor busca también en inglés") {
            PlanVerdict::ChangesRequested(text) => {
                assert_eq!(text, "mejor busca también en inglés")
            }
            PlanVerdict::Approved => panic!("free text must never approve"),
        }
    }

    #[test]
    fn an_empty_answer_is_not_consent() {
        assert!(matches!(
            verdict_from_answer("   "),
            PlanVerdict::ChangesRequested(_)
        ));
    }

    #[test]
    fn the_gate_question_is_asked_in_the_persons_language() {
        assert_eq!(gate_question(), "¿Apruebas este plan de investigación?");
        let english = blazer_common::lang::with_spanish(false, gate_question);
        assert_eq!(english, "Do you approve this research plan?");
    }

    #[test]
    fn the_approved_verdict_says_so_and_says_what_to_do() {
        let rendered = render_plan_verdict(&PlanVerdict::Approved);
        assert!(rendered.contains("Verdict: approved"));
        assert!(rendered.contains("Begin"));
    }

    #[test]
    fn the_rejected_verdict_carries_the_feedback_and_the_remedy() {
        let rendered =
            render_plan_verdict(&PlanVerdict::ChangesRequested("añade coste".to_string()));
        assert!(rendered.contains("Verdict: changes requested"));
        assert!(rendered.contains("añade coste"));
        // The remedy names real tools — there is a test elsewhere that checks
        // every backticked tool name exists.
        assert!(rendered.contains("plan_edit"));
        assert!(rendered.contains("propose_plan"));
    }
}
