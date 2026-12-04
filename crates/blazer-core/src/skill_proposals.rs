//! Skills the agent proposed in one session, kept with that session.
//!
//! After a turn with real work, the skill reflection writes a complete skill
//! and leaves it here as a proposal: nothing reaches the skill library until
//! the person accepts it (decided 2026-10-31; before, yolo mode saved them on
//! its own). The next turn the agent is told about it once; if the person
//! accepts — with a button or in words — it is saved as written. If not, it
//! stays listed in this session only, to be revisited ("¿recuerdas aquella
//! skill? reformúlala") but never offered again. Another session never sees it.
//! Design: design-notes `diseno/2026-10-31-skills-solo-si-acepto.md`.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    /// Just proposed; the agent has not been told yet.
    Pending,
    /// The agent was told on the next turn and nothing came of it.
    Offered,
    Saved,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillProposal {
    /// `P<n>`, in proposal order.
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub body: String,
    pub status: ProposalStatus,
    pub created_at: String,
    /// The agent knows this proposal was saved. False when the person
    /// accepted it from the screen (`/skill si`, the button): only the client
    /// heard, so the agent is told on its next turn. Files from before this
    /// field read as told.
    #[serde(default = "told")]
    pub agent_told_saved: bool,
}

fn told() -> bool {
    true
}

/// The proposals of one session, in `<state>/skill_proposals.json`.
pub struct SkillProposals {
    path: PathBuf,
}

impl SkillProposals {
    pub fn in_state_dir(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join("skill_proposals.json"),
        }
    }

    pub fn all(&self) -> Vec<SkillProposal> {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn write(&self, proposals: &[SkillProposal]) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&self.path, serde_json::to_string_pretty(proposals)?)
            .with_context(|| format!("write {}", self.path.display()))
    }

    pub fn add(
        &self,
        name: &str,
        category: &str,
        description: &str,
        body: &str,
    ) -> Result<SkillProposal> {
        let mut proposals = self.all();
        let proposal = SkillProposal {
            id: format!("P{}", proposals.len() + 1),
            name: name.to_string(),
            category: category.to_string(),
            description: description.to_string(),
            body: body.to_string(),
            status: ProposalStatus::Pending,
            created_at: chrono::Utc::now().to_rfc3339(),
            agent_told_saved: true,
        };
        proposals.push(proposal.clone());
        self.write(&proposals)?;
        Ok(proposal)
    }

    /// By id (`P2`) or by skill name.
    pub fn find(&self, id_or_name: &str) -> Option<SkillProposal> {
        let wanted = id_or_name.trim();
        self.all()
            .into_iter()
            .rev()
            .find(|p| p.id.eq_ignore_ascii_case(wanted) || p.name == wanted)
    }

    pub fn set_status(&self, id: &str, status: ProposalStatus) -> Result<SkillProposal> {
        let mut proposals = self.all();
        let proposal = proposals
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| anyhow::anyhow!("no skill proposal {id} in this session"))?;
        proposal.status = status;
        let updated = proposal.clone();
        self.write(&proposals)?;
        Ok(updated)
    }

    /// The proposals the agent has not been told about, marked as told: each
    /// is offered on exactly one turn.
    pub fn take_pending(&self) -> Vec<SkillProposal> {
        let mut proposals = self.all();
        let pending: Vec<SkillProposal> = proposals
            .iter()
            .filter(|p| p.status == ProposalStatus::Pending)
            .cloned()
            .collect();
        if !pending.is_empty() {
            for p in proposals
                .iter_mut()
                .filter(|p| p.status == ProposalStatus::Pending)
            {
                p.status = ProposalStatus::Offered;
            }
            let _ = self.write(&proposals);
        }
        pending
    }

    /// The newest proposal the person has not seen answered on a turn: still
    /// `Pending`, so no message has been sent since it appeared. A client that
    /// (re)opens the session offers it again, because the notice that carried
    /// it lived on the screen only and closing without answering lost it.
    /// Once a turn has gone by without an answer it is `Offered` and lapses.
    pub fn unanswered(&self) -> Option<SkillProposal> {
        self.all()
            .into_iter()
            .rev()
            .find(|p| p.status == ProposalStatus::Pending)
    }

    /// True while a proposal still waits for the person's answer: offered or
    /// not yet offered, and neither saved nor rejected. The skill reflection
    /// holds back new proposals while this is true, so the person is never
    /// asked two questions about skills at once.
    pub fn has_unresolved(&self) -> bool {
        self.all()
            .iter()
            .any(|p| matches!(p.status, ProposalStatus::Pending | ProposalStatus::Offered))
    }

    /// Skills the person saved from the screen that the agent has not heard
    /// about, marked as told: each reaches it on exactly one turn.
    pub fn take_saved_untold(&self) -> Vec<SkillProposal> {
        let mut proposals = self.all();
        let untold: Vec<SkillProposal> = proposals
            .iter()
            .filter(|p| p.status == ProposalStatus::Saved && !p.agent_told_saved)
            .cloned()
            .collect();
        if !untold.is_empty() {
            for p in proposals.iter_mut().filter(|p| !p.agent_told_saved) {
                p.agent_told_saved = true;
            }
            let _ = self.write(&proposals);
        }
        untold
    }

    /// Put a proposal back in front of the person, without writing anything.
    ///
    /// The agent used to have a save of its own here. It could be talked into
    /// using it by its own reading of "sí, guárdala" — text, not a click — and
    /// an emergency compaction can leave it believing the person answered a
    /// question they never saw. A skill is saved only by their click (decided
    /// 2026-11-29), so the agent's strongest move is this one: the card comes
    /// back and `save` answers that it did.
    ///
    /// Back to `Pending`, not `Offered`: `unanswered` offers `Pending` again on
    /// a client that reopens the session, and that is the same notice that
    /// offered it the first time. A "no" stays a no — re-offering is offering
    /// it *again*, which is exactly what a rejection forbids — and a saved
    /// proposal stays saved.
    pub fn reoffer_by_agent(&self, id_or_name: &str) -> Result<SkillProposal> {
        let proposal = self.find(id_or_name).ok_or_else(|| {
            anyhow::anyhow!("no skill proposal '{id_or_name}' in this session")
        })?;
        match proposal.status {
            ProposalStatus::Rejected => anyhow::bail!(
                "{} ({}) was rejected by the person; it cannot be offered again",
                proposal.id,
                proposal.name
            ),
            ProposalStatus::Saved => anyhow::bail!(
                "{} ({}) is already saved",
                proposal.id,
                proposal.name
            ),
            ProposalStatus::Pending | ProposalStatus::Offered => {
                self.set_status(&proposal.id, ProposalStatus::Pending)
            }
        }
    }

    /// Write the proposal into the skill library under `base`, as proposed.
    /// This is the person's acceptance: the agent hears of it next turn.
    pub fn save(&self, id_or_name: &str, base: &Path) -> Result<(SkillProposal, PathBuf)> {
        let proposal = self
            .find(id_or_name)
            .ok_or_else(|| anyhow::anyhow!("no skill proposal '{id_or_name}' in this session"))?;
        if proposal.status == ProposalStatus::Saved {
            anyhow::bail!("{} ({}) is already saved", proposal.id, proposal.name);
        }
        let dir = crate::tools::skills::write_skill_at(
            base,
            &proposal.category,
            &proposal.name,
            &proposal.description,
            &proposal.body,
        )?;
        let mut proposals = self.all();
        if let Some(p) = proposals.iter_mut().find(|p| p.id == proposal.id) {
            p.status = ProposalStatus::Saved;
            p.agent_told_saved = false;
        }
        self.write(&proposals)?;
        let saved = self
            .find(&proposal.id)
            .ok_or_else(|| anyhow::anyhow!("proposal {} vanished", proposal.id))?;
        Ok((saved, dir))
    }
}

/// What the agent reads on the turn after a proposal, once.
pub fn proposal_note(proposals: &[SkillProposal]) -> Option<String> {
    if proposals.is_empty() {
        return None;
    }
    let lines: Vec<String> = proposals
        .iter()
        .map(|p| format!("- {} `{}` — {}", p.id, p.name, p.description))
        .collect();
    Some(format!(
        "At the end of your last turn Blazer proposed saving a skill from your work:\n{}\n\
It is saved ONLY when the person presses Yes on its card: your tool call cannot \
save it. If their message accepts it, call skill_proposals with action \"save\" \
and its id — that puts the card back in front of them — and tell them it is one \
click away. If their message does not mention it, ignore it and do not bring it \
up: it stays listed for this session (skill_proposals action \"list\") in case \
they ask for it later.",
        lines.join("\n")
    ))
}

/// What the agent reads on the turn after the person saved a skill from the
/// screen: which one, and what it says, so it can build on it.
pub fn saved_note(saved: &[SkillProposal]) -> Option<String> {
    if saved.is_empty() {
        return None;
    }
    let skills: Vec<String> = saved
        .iter()
        .map(|p| {
            format!(
                "- `{}` ({}) — {}\n{}",
                p.name, p.category, p.description, p.body
            )
        })
        .collect();
    Some(format!(
        "The person accepted the skill you proposed and Blazer saved it to the library \
(no need to call skill_proposals). It is now available:\n{}",
        skills.join("\n\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proposal_is_offered_once_and_saved_only_when_accepted() {
        let state = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        let store = SkillProposals::in_state_dir(state.path());
        let p = store
            .add(
                "deploy-server",
                "ops",
                "Push the server to the deploy box.",
                "## Steps\n1. git push",
            )
            .unwrap();
        assert_eq!(p.id, "P1");
        assert!(!library.path().join("skills/ops/deploy-server").exists());

        let offered = store.take_pending();
        assert_eq!(offered.len(), 1);
        assert!(proposal_note(&offered).unwrap().contains("deploy-server"));
        assert!(store.take_pending().is_empty(), "offered on one turn only");
        assert_eq!(store.all()[0].status, ProposalStatus::Offered);

        let (saved, dir) = store.save("deploy-server", library.path()).unwrap();
        assert_eq!(saved.status, ProposalStatus::Saved);
        assert!(dir.join("SKILL.md").is_file());
        assert!(store.save("P1", library.path()).is_err(), "not twice");
    }

    #[test]
    fn a_proposal_awaits_an_answer_until_it_is_saved_or_rejected() {
        let state = tempfile::tempdir().unwrap();
        let store = SkillProposals::in_state_dir(state.path());
        assert!(!store.has_unresolved(), "nothing proposed yet");
        store.add("a", "general", "A.", "## Steps\n1. a").unwrap();
        assert!(store.has_unresolved(), "just proposed");
        store.take_pending();
        assert!(store.has_unresolved(), "offered, but still not answered");
        store.set_status("P1", ProposalStatus::Rejected).unwrap();
        assert!(!store.has_unresolved(), "answered with no");
    }

    #[test]
    fn an_unanswered_proposal_can_be_offered_again_until_a_turn_passes() {
        let state = tempfile::tempdir().unwrap();
        let store = SkillProposals::in_state_dir(state.path());
        assert!(store.unanswered().is_none());
        store.add("a", "general", "A.", "## Steps\n1. a").unwrap();
        assert_eq!(store.unanswered().unwrap().id, "P1");
        assert_eq!(
            store.unanswered().unwrap().id,
            "P1",
            "reading does not consume"
        );
        store.take_pending();
        assert!(store.unanswered().is_none(), "lapsed after a turn");
    }

    /// ...but the person may change their mind: the guard sits on the agent's
    /// path, not on their own command. `/skill save` after a "no" works.
    #[test]
    fn the_person_can_still_save_what_they_rejected() {
        let state = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        let store = SkillProposals::in_state_dir(state.path());
        store
            .add("deploy-server", "ops", "Push the server to the deploy box.", "## Steps")
            .unwrap();
        store.set_status("P1", ProposalStatus::Rejected).unwrap();

        let (saved, dir) = store
            .save("P1", library.path())
            .expect("the person's yes outranks their earlier no");
        assert_eq!(saved.status, ProposalStatus::Saved);
        assert!(dir.exists(), "the skill reached the library");
    }

    /// A no is consent withheld, and the agent cannot undo it: re-offering is
    /// offering it again, which is the one thing a rejection forbids.
    #[test]
    fn a_rejected_proposal_cannot_be_offered_again_by_the_agent() {
        let state = tempfile::tempdir().unwrap();
        let store = SkillProposals::in_state_dir(state.path());
        store
            .add("deploy-server", "ops", "Push the server to the deploy box.", "## Steps")
            .unwrap();
        store.set_status("P1", ProposalStatus::Rejected).unwrap();

        let error = store
            .reoffer_by_agent("P1")
            .expect_err("a rejected proposal is not the agent's to offer again");
        assert!(
            error.to_string().contains("rejected"),
            "the agent must hear why: {error}"
        );
        assert_eq!(store.all()[0].status, ProposalStatus::Rejected);
    }

    /// Saving is the person's click, so the agent's call writes nothing and
    /// puts the card back — pending, which is what a client that reopens the
    /// session offers again.
    #[test]
    fn the_agents_save_brings_the_card_back_and_writes_nothing() {
        let state = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        let store = SkillProposals::in_state_dir(state.path());
        store
            .add("deploy-server", "ops", "Push the server to the deploy box.", "## Steps")
            .unwrap();
        store.take_pending();
        assert_eq!(store.all()[0].status, ProposalStatus::Offered);

        let back = store.reoffer_by_agent("deploy-server").expect("offered again");
        assert_eq!(back.status, ProposalStatus::Pending);
        assert_eq!(store.unanswered().unwrap().id, "P1", "the card is up again");
        assert!(
            !library.path().join("skills/ops/deploy-server").exists(),
            "and nothing reached the library"
        );

        // The click is what saves it.
        let (saved, dir) = store.save("P1", library.path()).unwrap();
        assert_eq!(saved.status, ProposalStatus::Saved);
        assert!(dir.join("SKILL.md").is_file());
        assert!(
            store.reoffer_by_agent("P1").is_err(),
            "a saved proposal is not offered again"
        );
    }

    #[test]
    fn a_rejected_proposal_stays_listed_in_the_session() {
        let state = tempfile::tempdir().unwrap();
        let store = SkillProposals::in_state_dir(state.path());
        store.add("a", "general", "A.", "## Steps\n1. a").unwrap();
        store.set_status("P1", ProposalStatus::Rejected).unwrap();
        assert_eq!(store.all().len(), 1);
        assert!(store.take_pending().is_empty());
        assert!(proposal_note(&[]).is_none());
    }
}
