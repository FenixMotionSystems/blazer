//! `/skill`: the skills Blazer proposed in this session. A proposal is saved
//! only when the person accepts it (design 2026-10-31, «skills solo si
//! acepto»): `/skill si` keeps it as written, `/skill no` drops it, and it can
//! also be accepted by telling the agent.

use super::App;
use crate::tui::i18n;
use blazer_core::skill_proposals::{ProposalStatus, SkillProposals};
use std::path::Path;
use unic_langid::LanguageIdentifier;

impl App {
    pub(super) fn skill_command(&mut self, args: &[&str]) -> String {
        let Some(session) = self.active_session_id.clone() else {
            return i18n::t_simple(&self.lang, "skill-cmd-none").into_owned();
        };
        let sessions = Self::sessions_dir_for_workspace(&Self::current_workspace_dir());
        let store =
            SkillProposals::in_state_dir(&blazer_core::session_state_dir(&sessions, &session));
        let out = skill_command_on(&self.lang, &store, &blazer_core::blazer_dir(), args);
        self.settle_skill_proposal_messages(&store);
        out
    }

    /// Put a proposal in the transcript with «guardar» and «rechazar» under
    /// it. The message is tagged with the proposal id; offering the same one
    /// twice (the session reopened while it was on screen) adds nothing.
    pub(super) fn offer_skill_proposal(&mut self, id: &str, text: String) {
        if let Some(key) = self.active_session_id.clone() {
            self.offer_skill_proposal_in(&key, id, text);
        }
    }

    /// Offer a proposal in the session that proposed it (an agent event's
    /// session), not in whichever session happens to be focused.
    pub(super) fn offer_skill_proposal_in(&mut self, session_id: &str, id: &str, text: String) {
        let kind = format!("{SKILL_PROPOSAL_KIND}{id}");
        let already = self
            .sessions
            .get(session_id)
            .is_some_and(|s| s.messages.iter().any(|m| m.kind.as_deref() == Some(&kind)));
        if already {
            return;
        }
        self.push_system_message_to(session_id, text);
        if let Some(message) = self
            .sessions
            .get_mut(session_id)
            .and_then(|s| s.messages.last_mut())
        {
            message.kind = Some(kind);
        }
    }

    /// The reopened session's unanswered proposal, offered again: the notice
    /// of the first time lived on the screen only.
    pub(super) fn reoffer_skill_proposal(&mut self, sessions_dir: &Path, session_id: &str) {
        let store =
            SkillProposals::in_state_dir(&blazer_core::session_state_dir(sessions_dir, session_id));
        if let Some(p) = store.unanswered() {
            let text = i18n::t(
                &self.lang,
                "skill-proposal-notice",
                &[
                    ("id", &p.id),
                    ("name", &p.name),
                    ("description", &p.description),
                ],
            )
            .into_owned();
            self.offer_skill_proposal(&p.id, text);
        }
    }

    /// A click on «guardar» / «rechazar»: exactly `/skill si Pn` / `/skill no Pn`.
    pub(super) fn answer_skill_proposal_click(&mut self, id: &str, accept: bool) {
        let word = if accept { "si" } else { "no" };
        let message = self.skill_command(&[word, id]);
        self.push_system_message(message);
    }

    /// A proposal answered (by command or by click) loses its buttons.
    fn settle_skill_proposal_messages(&mut self, store: &SkillProposals) {
        let lang = self.lang.clone();
        let Some(session) = self.active_session_mut() else {
            return;
        };
        for message in session.messages.iter_mut() {
            let Some(id) = message
                .kind
                .as_deref()
                .and_then(|k| k.strip_prefix(SKILL_PROPOSAL_KIND))
            else {
                continue;
            };
            let Some(p) = store.find(id) else { continue };
            if matches!(p.status, ProposalStatus::Saved | ProposalStatus::Rejected) {
                message.content = i18n::t(
                    &lang,
                    "skill-proposal-settled",
                    &[("id", &p.id), ("name", &p.name)],
                )
                .into_owned();
                message.kind = None;
            }
        }
    }
}

/// `ChatMessage.kind` of a skill proposal still waiting for an answer, followed
/// by the proposal id.
pub(super) const SKILL_PROPOSAL_KIND: &str = "skill-proposal:";

/// The proposal a bare `/skill si` or `/skill no` means: the newest one not
/// yet saved or dropped.
fn open_proposal(store: &SkillProposals, id: Option<&&str>) -> Option<String> {
    match id {
        Some(id) => store.find(id).map(|p| p.id),
        None => store
            .all()
            .into_iter()
            .rev()
            .find(|p| matches!(p.status, ProposalStatus::Pending | ProposalStatus::Offered))
            .map(|p| p.id),
    }
}

pub(super) fn skill_command_on(
    lang: &LanguageIdentifier,
    store: &SkillProposals,
    library: &Path,
    args: &[&str],
) -> String {
    match args {
        [] | ["list"] => {
            let proposals = store.all();
            if proposals.is_empty() {
                return i18n::t_simple(lang, "skill-cmd-none").into_owned();
            }
            proposals
                .iter()
                .map(|p| {
                    let status = match p.status {
                        ProposalStatus::Saved => i18n::t_simple(lang, "skill-cmd-status-saved"),
                        ProposalStatus::Rejected => {
                            i18n::t_simple(lang, "skill-cmd-status-rejected")
                        }
                        _ => i18n::t_simple(lang, "skill-cmd-status-open"),
                    };
                    format!("{} {} [{status}] — {}", p.id, p.name, p.description)
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        [yes, rest @ ..] if matches!(*yes, "si" | "sí" | "yes" | "ok" | "save") => {
            let Some(id) = open_proposal(store, rest.first()) else {
                return i18n::t_simple(lang, "skill-cmd-nothing-open").into_owned();
            };
            match store.save(&id, library) {
                Ok((saved, _)) => {
                    i18n::t(lang, "skill-cmd-saved", &[("name", &saved.name)]).into_owned()
                }
                Err(e) => e.to_string(),
            }
        }
        [no, rest @ ..] if matches!(*no, "no" | "reject") => {
            let Some(id) = open_proposal(store, rest.first()) else {
                return i18n::t_simple(lang, "skill-cmd-nothing-open").into_owned();
            };
            match store.set_status(&id, ProposalStatus::Rejected) {
                Ok(p) => i18n::t(lang, "skill-cmd-rejected", &[("name", &p.name)]).into_owned(),
                Err(e) => e.to_string(),
            }
        }
        _ => i18n::t_simple(lang, "skill-cmd-usage").into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_si_saves_the_open_proposal_and_no_drops_it() {
        let state = tempfile::TempDir::new().unwrap();
        let library = tempfile::TempDir::new().unwrap();
        let store = SkillProposals::in_state_dir(state.path());
        let lang: LanguageIdentifier = "es".parse().unwrap();
        store
            .add(
                "deploy-server",
                "ops",
                "Push the server.",
                "## Steps\n1. push",
            )
            .unwrap();
        store
            .add(
                "probe-gpu",
                "ops",
                "Probe the GPU view.",
                "## Steps\n1. probe",
            )
            .unwrap();

        let out = skill_command_on(&lang, &store, library.path(), &["si"]);
        assert!(out.contains("probe-gpu"), "the newest open one: {out}");
        assert!(library
            .path()
            .join("skills/ops/probe-gpu/SKILL.md")
            .is_file());

        skill_command_on(&lang, &store, library.path(), &["no"]);
        assert_eq!(store.find("P1").unwrap().status, ProposalStatus::Rejected);
        assert!(!library.path().join("skills/ops/deploy-server").exists());

        let listing = skill_command_on(&lang, &store, library.path(), &[]);
        assert!(
            listing.contains("P1") && listing.contains("P2"),
            "{listing}"
        );
    }

    #[test]
    fn a_proposal_message_loses_its_buttons_once_answered() {
        let state = tempfile::TempDir::new().unwrap();
        let library = tempfile::TempDir::new().unwrap();
        let store = SkillProposals::in_state_dir(state.path());
        store
            .add("deploy-server", "ops", "Push.", "## Steps\n1. push")
            .unwrap();
        let lang: LanguageIdentifier = "es".parse().unwrap();
        let mut app = App::default();
        app.offer_skill_proposal("P1", "propuesta".into());
        app.offer_skill_proposal("P1", "propuesta".into());
        let kinds = |app: &App| -> Vec<Option<String>> {
            app.active_session()
                .unwrap()
                .messages
                .iter()
                .map(|m| m.kind.clone())
                .collect()
        };
        assert_eq!(
            kinds(&app),
            vec![Some("skill-proposal:P1".to_string())],
            "offered once"
        );

        // Still open: nothing changes.
        app.settle_skill_proposal_messages(&store);
        assert_eq!(kinds(&app), vec![Some("skill-proposal:P1".to_string())]);

        // What the «guardar» click runs is `skill_command_on(["si", id])`.
        skill_command_on(&lang, &store, library.path(), &["si", "P1"]);
        app.settle_skill_proposal_messages(&store);
        assert_eq!(kinds(&app), vec![None]);
        assert!(app.active_session().unwrap().messages[0]
            .content
            .contains("ya respondida"));
    }

    #[test]
    fn reopening_a_session_offers_its_unanswered_proposal_again() {
        let sessions = tempfile::TempDir::new().unwrap();
        SkillProposals::in_state_dir(&blazer_core::session_state_dir(sessions.path(), "s1"))
            .add("deploy-server", "ops", "Push.", "## Steps\n1. push")
            .unwrap();
        let mut app = App::default();
        app.reoffer_skill_proposal(sessions.path(), "s1");
        let session = app.active_session().unwrap();
        assert_eq!(session.messages.len(), 1);
        assert!(session.messages[0].content.contains("deploy-server"));
        assert_eq!(
            session.messages[0].kind.as_deref(),
            Some("skill-proposal:P1")
        );

        let mut quiet = App::default();
        quiet.reoffer_skill_proposal(sessions.path(), "other");
        assert!(quiet.active_session().unwrap().messages.is_empty());
    }
}
