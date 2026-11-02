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
        skill_command_on(&self.lang, &store, &blazer_core::blazer_dir(), args)
    }
}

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
}
