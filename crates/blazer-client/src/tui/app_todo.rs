//! `/todo`: the project's todo lists, seen and managed by the person
//! (design 2026-09-18, decided 2026-10-26). A list held by a session that
//! hung is the person's to let go: agents cannot take a live session's list.

use super::App;
use crate::tui::i18n;
use blazer_core::TodoStore;
use unic_langid::LanguageIdentifier;

impl App {
    fn todo_store_for_workspace() -> TodoStore {
        let sessions = Self::sessions_dir_for_workspace(&Self::current_workspace_dir());
        TodoStore::new(sessions.parent().unwrap_or(&sessions))
    }

    pub(super) fn todo_command(&mut self, args: &[&str]) -> String {
        let store = Self::todo_store_for_workspace();
        self.todo_command_with_store(&store, args)
    }

    /// [`todo_command`] over an explicit store, so a test can point it at a
    /// tempdir instead of the person's real one.
    pub(super) fn todo_command_with_store(&mut self, store: &TodoStore, args: &[&str]) -> String {
        let active = self.active_disk_session_id().unwrap_or_default();
        let outcome = todo_command_on(&self.lang, &store, &active, args);
        if outcome.cleared_active {
            if let Some(s) = self.active_session_mut() {
                s.todos.clear();
            }
        }
        outcome.message
    }
}

pub(super) struct TodoCommandOutcome {
    pub message: String,
    /// The active session no longer holds a list: its panel empties.
    pub cleared_active: bool,
}

pub(super) fn todo_command_on(
    lang: &LanguageIdentifier,
    store: &TodoStore,
    active_session: &str,
    args: &[&str],
) -> TodoCommandOutcome {
    let say = |message: String, cleared_active: bool| TodoCommandOutcome {
        message,
        cleared_active,
    };
    match args {
        [] | ["list"] => {
            let lists = store.all();
            if lists.is_empty() {
                return say(i18n::t_simple(lang, "todo-cmd-none").into_owned(), false);
            }
            let lines = lists
                .iter()
                .map(|list| {
                    let holder = match list.owner() {
                        Some(o) if o.session_id == active_session => {
                            i18n::t_simple(lang, "todo-cmd-holder-this").into_owned()
                        }
                        Some(o) if o.is_live() => {
                            i18n::t(lang, "todo-cmd-holder-other", &[("session", &o.session_id)])
                                .into_owned()
                        }
                        _ => i18n::t_simple(lang, "todo-cmd-holder-free").into_owned(),
                    };
                    format!("{} [{}]", list.headline(), holder)
                })
                .collect::<Vec<_>>()
                .join("\n");
            say(lines, false)
        }
        ["release"] => {
            let own = store
                .all()
                .into_iter()
                .find(|l| l.owner().is_some_and(|o| o.session_id == active_session));
            match own {
                Some(list) => match store.release(list.list_id()) {
                    Ok(_) => say(
                        i18n::t(lang, "todo-cmd-released", &[("id", &list.list_id())]).into_owned(),
                        true,
                    ),
                    Err(e) => say(e, false),
                },
                None => say(i18n::t_simple(lang, "todo-cmd-no-own").into_owned(), false),
            }
        }
        ["release", id] => {
            let was_active = store.all().iter().any(|l| {
                l.list_id() == *id && l.owner().is_some_and(|o| o.session_id == active_session)
            });
            match store.release(id) {
                Ok(_) => say(
                    i18n::t(lang, "todo-cmd-released", &[("id", id)]).into_owned(),
                    was_active,
                ),
                Err(e) => say(e, false),
            }
        }
        ["delete", id] => {
            let was_active = store.all().iter().any(|l| {
                l.list_id() == *id && l.owner().is_some_and(|o| o.session_id == active_session)
            });
            match store.delete(id) {
                Ok(()) => say(
                    i18n::t(lang, "todo-cmd-deleted", &[("id", id)]).into_owned(),
                    was_active,
                ),
                Err(e) => say(e, false),
            }
        }
        _ => say(i18n::t_simple(lang, "todo-cmd-usage").into_owned(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_core::TodoPriority;

    /// The panel's map key is not the id the session lives under on disk: after
    /// `/new` the key stays on the conversation before. `/todo` must match the
    /// owner of the list by `session.id`, or the person's own list looks
    /// somebody else's (11-11).
    fn app_showing_disk_session(key: &str, disk_id: &str) -> App {
        let mut app = App::default();
        let mut state = crate::tui::session_state::TuiSessionState::new(key.to_string());
        state.session = Some(blazer_core::SessionIndexEntry {
            id: disk_id.to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-11-11T00:00:00Z".into(),
            last_updated: "2026-11-11T00:00:00Z".into(),
        });
        app.sessions.clear();
        app.sessions.insert(key.to_string(), state);
        app.active_session_id = Some(key.to_string());
        app
    }

    #[test]
    fn todo_command_owns_the_list_hooked_by_the_disk_session_id() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = TodoStore::new(dir.path());
        let mut list = store.create("disco-1", "Blazer").unwrap();
        list.create("permisos".into(), TodoPriority::High);
        store.save(&list, "disco-1").unwrap();

        let mut app = app_showing_disk_session("panel-1", "disco-1");
        app.active_session_mut().unwrap().todos = list.read().to_vec();

        let out = app.todo_command_with_store(&store, &["release"]);
        assert!(out.contains("L1"), "{}", out);
        assert!(store.hooked_by("disco-1").is_none(), "the list is free");
        assert!(
            app.active_session().unwrap().todos.is_empty(),
            "the panel empties"
        );
    }

    // Decided 2026-10-26: a list stuck on a hung session is let go with
    // `/todo release`; the person can also clear old lists for good.
    #[test]
    fn todo_release_frees_a_stuck_list_and_delete_removes_one() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = TodoStore::new(dir.path());
        let lang: LanguageIdentifier = "es".parse().unwrap();
        let mut stuck = store.create("colgada", "Deck").unwrap();
        stuck.create("tema".into(), TodoPriority::High);
        store.save(&stuck, "colgada").unwrap();
        let mut mine = store.create("activa", "Blazer").unwrap();
        mine.create("permisos".into(), TodoPriority::High);
        store.save(&mine, "activa").unwrap();

        let listing = todo_command_on(&lang, &store, "activa", &[]).message;
        assert!(
            listing.contains("L1") && listing.contains("L2"),
            "{listing}"
        );

        let out = todo_command_on(&lang, &store, "activa", &["release", "L1"]);
        assert!(!out.cleared_active);
        assert!(store.take("otra", "L1").is_ok(), "free after the release");

        let out = todo_command_on(&lang, &store, "activa", &["release"]);
        assert!(out.cleared_active, "{}", out.message);
        assert!(store.hooked_by("activa").is_none());

        let out = todo_command_on(&lang, &store, "activa", &["delete", "L2"]);
        assert!(out.message.contains("L2"));
        assert_eq!(store.all().len(), 1);
    }
}
