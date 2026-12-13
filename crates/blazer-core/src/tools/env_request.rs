//! The agent asking for one environment variable of the jail's own.
//!
//! Inside the `auto` jail only the basics exist, so a command that needs, say,
//! `GH_TOKEN` finds nothing and the person reads a failure that is really a
//! missing permission. The decision of 13-12 (tanda A5, lote 105) gives the
//! agent a way to ask: name the variable and say why, the person answers a
//! card, and with a yes the variable passes inside for this session. The
//! person's own list (`[sandbox] pass_env` in the client config) is the other
//! half of the same decision, and it goes through the same door: the executor
//! holds the names, and the jail reads the values where it is built.
//!
//! The value never travels with any of this. It is looked up when bwrap is
//! assembled — the same place `HOME` and `PATH` have always been spelled out —
//! so no card, no tool result and no session record ever carries it.

use blazer_common::sandbox::{valid_env_name, JAIL_ENV_DOORS};

use super::ToolExecutor;

/// What asking for a variable amounts to, read before any card is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvRequestState {
    /// No jail is going to run this session's commands (another mode, no
    /// `bwrap`, this platform): every variable is already in the environment,
    /// and there is nothing to ask.
    NoJail,
    /// The name is one of the doors (`SSH_AUTH_SOCK`, `DISPLAY`, …): it never
    /// passes, not even asked.
    Never,
    /// The jail already passes it — the person's list, or a grant this
    /// session already made.
    Already,
    /// There is no such variable outside, so there is nothing to pass in.
    NotSet,
    /// There is a variable, and the person has not said yes to it yet.
    Ask,
}

/// The state of one request, pure on the pieces so a test pins the rule
/// without touching the process environment. `own` is the jail's own short
/// list — a variable the jail always sets is already inside, and asking for
/// it is answered instead of carded.
pub fn env_request_state_with(
    name: &str,
    granted: &[String],
    jail_active: bool,
    own: &[&str],
    lookup: impl Fn(&str) -> Option<String>,
) -> EnvRequestState {
    let name = name.trim();
    if !jail_active {
        return EnvRequestState::NoJail;
    }
    if JAIL_ENV_DOORS.contains(&name) {
        return EnvRequestState::Never;
    }
    if granted.iter().any(|kept| kept == name) || own.contains(&name) {
        return EnvRequestState::Already;
    }
    match lookup(name) {
        Some(value) if !value.trim().is_empty() => EnvRequestState::Ask,
        _ => EnvRequestState::NotSet,
    }
}

/// What the model reads when a request is not carded or is answered: the
/// state, in words, with the way out. English, like the other notes the model
/// reads; never the value.
fn state_note(state: EnvRequestState, name: &str) -> String {
    match state {
        EnvRequestState::NoJail => "There is no jail in this session, so every variable is \
             already in the environment: nothing to ask for."
            .to_string(),
        EnvRequestState::Never => format!(
            "`{name}` never goes into the jail, not even asked: the key agent and the \
             screen are doors, not variables. Work without it, or ask the person to run \
             what needs it themselves."
        ),
        EnvRequestState::Already => format!(
            "`{name}` already passes into the jail in this session. Your commands find it."
        ),
        EnvRequestState::NotSet => format!(
            "There is no `{name}` in the environment here, so there is nothing to pass in. \
             Ask the person to set it, or work without it."
        ),
        EnvRequestState::Ask => unreachable!("a state that is carded never reaches the note"),
    }
}

impl ToolExecutor {
    /// Whether a jail would run this session's shell commands right now, read
    /// the same way `bash` reads it: the mode of the moment, the probe and the
    /// folder, through `call_plan`.
    fn jail_active_for_a_command(&self) -> bool {
        let workspace = self
            .workspace_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.call_plan(None, workspace.as_deref(), Some("true"))
            .jail
            .is_some()
    }

    /// The state of one `env_request`, as the gate reads it before it decides
    /// whether there is a card to show. `Ok(Ask)` is the only state that
    /// earns one; every other answers for itself.
    pub(crate) fn env_request_state_of(&self, name: &str) -> EnvRequestState {
        env_request_state_with(
            name,
            &self.jail_pass_env(),
            self.jail_active_for_a_command(),
            blazer_common::sandbox::JAIL_OWN_ENV_NAMES,
            |name| std::env::var(name).ok(),
        )
    }

    /// The answer of one `env_request` call. Reached only through the card's
    /// yes — a name with nothing to ask never cards, and a denied card never
    /// runs the tool at all.
    pub(crate) fn env_request(&self, args: &serde_json::Value) -> String {
        let name = args
            .get("name")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            return "The request needs the variable's exact `name`.".to_string();
        }
        if !valid_env_name(&name) {
            return format!(
                "`{name}` is not a variable name a shell would accept. Ask again with the \
                 exact name (`GH_TOKEN`, `MY_API_KEY`)."
            );
        }
        let state = self.env_request_state_of(&name);
        match state {
            EnvRequestState::Ask => {
                // The yes landed: the variable passes inside for the rest of
                // this session, and the value stays where it was.
                self.add_jail_pass_env(&name);
                format!(
                    "`{name}` passes into the jail for this session; your commands inside \
                     find it from now on. You never see its value: it travels from the \
                     person's environment to the jail and nowhere else."
                )
            }
            other => state_note(other, &name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup_of<'a>(
        table: &'a [(&'a str, &'a str)],
    ) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            table
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| value.to_string())
        }
    }

    /// The decision of 13-12, read as a table: what each request amounts to
    /// before any card, and only the last column earns one.
    #[test]
    fn only_a_real_variable_the_jail_lacks_earns_a_card() {
        let granted = vec!["GH_TOKEN".to_string()];
        let own = ["PATH", "HOME", "GIT_TERMINAL_PROMPT"];
        let table = lookup_of(&[("MY_API_KEY", "sk_1"), ("BLANK", "   ")]);
        let state = |name: &str| {
            env_request_state_with(name, &granted, true, &own, &table)
        };

        assert_eq!(state("MY_API_KEY"), EnvRequestState::Ask);
        assert_eq!(state("GH_TOKEN"), EnvRequestState::Already, "granted");
        assert_eq!(state("HOME"), EnvRequestState::Already, "the jail's own");
        assert_eq!(state("NOT_THERE"), EnvRequestState::NotSet);
        assert_eq!(state("BLANK"), EnvRequestState::NotSet);
        assert_eq!(state("SSH_AUTH_SOCK"), EnvRequestState::Never);
        assert_eq!(state("DISPLAY"), EnvRequestState::Never);
        assert_eq!(state("WAYLAND_DISPLAY"), EnvRequestState::Never);
        assert_eq!(state("DBUS_SESSION_BUS_ADDRESS"), EnvRequestState::Never);
        // Without a jail there is no card whatever the name: everything is
        // already in the environment.
        assert_eq!(
            env_request_state_with("MY_API_KEY", &granted, false, &own, &table),
            EnvRequestState::NoJail
        );
    }

    /// The notes the model reads name the variable and never a value, and each
    /// one says the way out.
    #[test]
    fn the_notes_answer_without_ever_showing_a_value() {
        let own: [&str; 0] = [];
        let table = lookup_of(&[("MY_API_KEY", "sk_1")]);
        let no_jail =
            state_note(env_request_state_with("X", &[], false, &own, &table), "X");
        assert!(no_jail.contains("no jail"), "{no_jail}");

        let never = state_note(EnvRequestState::Never, "SSH_AUTH_SOCK");
        assert!(never.contains("SSH_AUTH_SOCK"), "{never}");
        assert!(never.contains("never"), "{never}");

        let already = state_note(EnvRequestState::Already, "GH_TOKEN");
        assert!(already.contains("GH_TOKEN"), "{already}");

        let not_set = state_note(EnvRequestState::NotSet, "NOT_THERE");
        assert!(not_set.contains("NOT_THERE"), "{not_set}");

        // No note ever carries the value the lookups know.
        for note in [no_jail, never, already, not_set] {
            assert!(!note.contains("sk_1"), "a value leaked into: {note}");
        }
    }
}
