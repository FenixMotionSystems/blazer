//! `/goal` with no argument shows the active goal of this session, and
//! `/goal clear` (also `stop`, `off`, `cancel`) removes it. Setting a goal
//! stays in `utils::parse_goal_command`.

use super::App;
use crate::tui::i18n;
use blazer_core::agent::goal::GoalStore;
use chrono::{DateTime, Utc};
use unic_langid::LanguageIdentifier;

impl App {
    pub(super) fn goal_status_command(&mut self, clear: bool) -> String {
        let Some(session) = self.active_session_id.clone() else {
            return i18n::t_simple(&self.lang, "goal-none").into_owned();
        };
        let sessions = Self::sessions_dir_for_workspace(&Self::current_workspace_dir());
        let store = GoalStore::in_state_dir(&blazer_core::session_state_dir(&sessions, &session));
        if clear {
            self.active_goal_objective = None;
        }
        goal_status_on(&self.lang, &store, clear, Utc::now())
    }
}

/// The status of the session's goal, or its removal when `clear` is set.
pub(super) fn goal_status_on(
    lang: &LanguageIdentifier,
    store: &GoalStore,
    clear: bool,
    now: DateTime<Utc>,
) -> String {
    let Some(goal) = store.load() else {
        return i18n::t_simple(lang, "goal-none").into_owned();
    };
    if clear {
        store.clear();
        return i18n::t(lang, "goal-cleared", &[("objective", &goal.objective)]).into_owned();
    }

    let mut lines = vec![i18n::t(
        lang,
        "goal-status-objective",
        &[("objective", &goal.objective)],
    )
    .into_owned()];
    if let Some(elapsed) = elapsed_text(lang, &goal.started_at, now) {
        lines.push(i18n::t(lang, "goal-status-running", &[("elapsed", &elapsed)]).into_owned());
    }
    lines.push(i18n::t(lang, "goal-status-checks", &[("checks", &goal.checks)]).into_owned());
    if !goal.hard_conditions.is_empty() {
        lines.push(i18n::t_simple(lang, "goal-status-conditions").into_owned());
        for condition in &goal.hard_conditions {
            lines.push(
                i18n::t(
                    lang,
                    "goal-status-condition-item",
                    &[("command", &condition.command)],
                )
                .into_owned(),
            );
        }
    }
    if let Some(reason) = &goal.last_reason {
        lines.push(i18n::t(lang, "goal-status-reason", &[("reason", reason)]).into_owned());
    }
    lines.join("\n")
}

/// "12 min" or "2 h 5 min". `None` when `started_at` is empty or not RFC 3339.
fn elapsed_text(lang: &LanguageIdentifier, started_at: &str, now: DateTime<Utc>) -> Option<String> {
    let started = DateTime::parse_from_rfc3339(started_at)
        .ok()?
        .with_timezone(&Utc);
    let minutes = (now - started).num_minutes().max(0);
    Some(if minutes < 60 {
        i18n::t(lang, "goal-elapsed-min", &[("n", &minutes)]).into_owned()
    } else {
        let (hours, rest) = (minutes / 60, minutes % 60);
        i18n::t(lang, "goal-elapsed-hm", &[("h", &hours), ("m", &rest)]).into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_core::agent::goal::{Goal, HardCondition};
    use chrono::Duration;

    #[test]
    fn goal_status_shows_the_goal_then_clear_removes_it() {
        let state = tempfile::TempDir::new().unwrap();
        let store = GoalStore::in_state_dir(state.path());
        let lang: LanguageIdentifier = "es".parse().unwrap();
        let now = Utc::now();
        store.save(&Goal {
            objective: "ship it".into(),
            hard_conditions: vec![HardCondition {
                command: "cargo test".into(),
            }],
            soft_criteria: vec![],
            started_at: (now - Duration::minutes(5)).to_rfc3339(),
            checks: 2,
            last_reason: Some("tests failing".into()),
        });

        let status = goal_status_on(&lang, &store, false, now);
        assert!(status.contains("ship it"), "{status}");
        assert!(status.contains('2'), "{status}");
        assert!(status.contains("tests failing"), "{status}");
        assert!(status.contains("5 min"), "{status}");
        assert!(status.contains("cargo test"), "{status}");

        let cleared = goal_status_on(&lang, &store, true, now);
        assert!(cleared.contains("ship it"), "{cleared}");
        assert!(store.load().is_none());

        let after = goal_status_on(&lang, &store, false, now);
        assert!(after.contains("No hay ningún objetivo activo."), "{after}");
    }
}
