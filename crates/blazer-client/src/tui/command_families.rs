//! The orders, grouped in families.
//!
//! There are too many orders to give each one a line in the coordinator's
//! prompt on every request, so `COMMANDS` keeps the rows (each with its real
//! handler) and this table says which row is reached from which family:
//! `/model effort high` and `/effort high` are the same order, written two
//! ways. The daily spellings stay, because they are in people's fingers.
//!
//! A family with no subcommand never becomes a message for the model: it runs
//! its own row, which lists its subcommands (or opens its panel).

use super::utils::COMMANDS;

/// One spelling inside a family.
#[derive(Debug, PartialEq, Eq)]
pub struct FamilySubcommand {
    /// What is typed after the family name.
    pub sub: &'static str,
    /// The row of `COMMANDS` it reaches.
    pub row: &'static str,
    /// Arguments the spelling already carries: `/skills on` is `/sk on`.
    pub fixed_args: &'static [&'static str],
}

/// A family: a name, and the rows reachable through it.
#[derive(Debug, PartialEq, Eq)]
pub struct CommandFamily {
    pub name: &'static str,
    /// The family's own row takes free-form arguments, so a second word that
    /// is not a subcommand belongs to it (`/model claude-x`), instead of being
    /// an unknown subcommand (`/session inventado`).
    pub free_form_args: bool,
    pub subcommands: &'static [FamilySubcommand],
}

/// One spelling with the same name as its row.
const fn sub(sub: &'static str, row: &'static str) -> FamilySubcommand {
    FamilySubcommand {
        sub,
        row,
        fixed_args: &[],
    }
}

pub const FAMILIES: &[CommandFamily] = &[
    CommandFamily {
        name: "session",
        free_form_args: false,
        subcommands: &[
            sub("new", "new"),
            sub("sessions", "sessions"),
            sub("rename", "rename"),
            sub("compact", "compact"),
            sub("clear", "clear"),
            sub("rewind", "rewind"),
            sub("fork", "fork"),
            sub("take", "take"),
        ],
    },
    CommandFamily {
        name: "model",
        free_form_args: true,
        subcommands: &[
            sub("model", "model"),
            sub("models", "models"),
            sub("effort", "effort"),
            sub("context", "context"),
            sub("maxoutput", "maxoutput"),
            sub("toolmode", "toolmode"),
            sub("generation", "generation"),
        ],
    },
    CommandFamily {
        name: "provider",
        free_form_args: true,
        subcommands: &[
            sub("provider", "provider"),
            sub("apiformat", "apiformat"),
            sub("key", "key"),
            sub("search", "search"),
            sub("exa", "exa"),
            sub("probe", "probe"),
        ],
    },
    CommandFamily {
        name: "server",
        free_form_args: true,
        subcommands: &[
            sub("server", "server"),
            sub("login", "login"),
            sub("link", "link"),
            sub("sync", "sync"),
            sub("workspace", "workspace"),
        ],
    },
    CommandFamily {
        name: "status",
        free_form_args: true,
        subcommands: &[
            sub("status", "status"),
            sub("usage", "usage"),
            sub("cost", "cost"),
            sub("recap", "recap"),
        ],
    },
    // `/skill` and `/sk` never meant the same thing, which is why the two
    // names existed. Inside the family the spelling says which one is wanted.
    CommandFamily {
        name: "skills",
        free_form_args: false,
        subcommands: &[
            FamilySubcommand {
                sub: "pending",
                row: "skill",
                fixed_args: &[],
            },
            FamilySubcommand {
                sub: "on",
                row: "sk",
                fixed_args: &["on"],
            },
            FamilySubcommand {
                sub: "off",
                row: "sk",
                fixed_args: &["off"],
            },
        ],
    },
    CommandFamily {
        name: "tools",
        free_form_args: false,
        subcommands: &[
            sub("computer-use", "computer-use"),
            sub("browser", "browser"),
            sub("extras", "extras"),
            sub("thinking", "thinking"),
            sub("coauthor", "coauthor"),
        ],
    },
];

/// Where a typed line lands.
#[derive(Debug, PartialEq, Eq)]
pub enum CommandLine {
    /// `/row args…`: run the row, which is what the family spelling means.
    Row(String),
    /// A family with a word that is not one of its subcommands.
    UnknownSubcommand {
        family: &'static CommandFamily,
        word: String,
    },
    /// Not a family line: the caller resolves it as before.
    Passthrough(String),
}

pub fn family_of(token: &str) -> Option<&'static CommandFamily> {
    let name = token.trim().strip_prefix('/')?;
    if name.is_empty() {
        return None;
    }
    FAMILIES
        .iter()
        .find(|family| family.name.eq_ignore_ascii_case(name))
}

/// Rewrite a family spelling to the row it means.
pub fn normalize_command_line(line: &str) -> CommandLine {
    let mut words = line.split_whitespace();
    let Some(first) = words.next() else {
        return CommandLine::Passthrough(String::new());
    };
    let Some(family) = family_of(first) else {
        return CommandLine::Passthrough(line.trim().to_string());
    };
    let rest: Vec<&str> = words.collect();
    let Some(word) = rest.first() else {
        // The family alone: its own row lists the subcommands or opens its
        // panel, so nothing reaches the model.
        return CommandLine::Row(format!("/{}", family.name));
    };
    if let Some(found) = family
        .subcommands
        .iter()
        .find(|candidate| candidate.sub.eq_ignore_ascii_case(word))
    {
        let mut out = format!("/{}", found.row);
        for arg in found.fixed_args.iter().chain(rest[1..].iter()) {
            out.push(' ');
            out.push_str(arg);
        }
        return CommandLine::Row(out);
    }
    if family.free_form_args {
        // `/model claude-x` asks the model row for a model, not for a
        // subcommand called `claude-x`.
        return CommandLine::Row(line.trim().to_string());
    }
    CommandLine::UnknownSubcommand {
        family,
        word: (*word).to_string(),
    }
}

/// True when the line names a row or a family — what the composer needs to
/// know before deciding to send the text to the model.
pub fn is_known_command(line: &str) -> bool {
    match normalize_command_line(line) {
        CommandLine::Row(row) => super::utils::resolve_command_spec(
            row.split_whitespace().next().unwrap_or_default(),
        )
        .is_some(),
        // An order the TUI answers itself, even when the word is wrong.
        CommandLine::UnknownSubcommand { .. } => true,
        CommandLine::Passthrough(line) => {
            let token = line.split_whitespace().next().unwrap_or_default();
            super::utils::resolve_command_spec(token).is_some()
        }
    }
}

/// The answer to a bare family (and to a subcommand that does not exist): every
/// spelling it takes, with the description of the row behind it.
pub fn family_help_text(
    lang: &unic_langid::LanguageIdentifier,
    family: &'static CommandFamily,
    unknown: Option<&str>,
) -> String {
    use crate::tui::i18n::{t, t_simple};

    let mut lines = Vec::new();
    if let Some(word) = unknown {
        lines.push(
            t(
                lang,
                "cmd-family-unknown",
                &[("word", &word), ("family", &family.name)],
            )
            .to_string(),
        );
    }
    lines.push(t(lang, "cmd-family-list", &[("family", &family.name)]).to_string());
    for candidate in family.subcommands {
        let desc = super::utils::resolve_command_spec(&format!("/{}", candidate.row))
            .map(|spec| t_simple(lang, spec.desc).to_string())
            .unwrap_or_default();
        lines.push(
            t(
                lang,
                "cmd-family-line",
                &[
                    ("family", &family.name),
                    ("sub", &candidate.sub),
                    ("desc", &desc),
                ],
            )
            .to_string(),
        );
    }
    lines.join("\n")
}

/// The family being typed and the word after it, when the composer stands at
/// `/family <prefix>` — the point where the menu offers that family's
/// subcommands instead of rows.
pub fn family_being_typed(input: &str) -> Option<(&'static CommandFamily, &str)> {
    let rest = input.trim_start().strip_prefix('/')?;
    let (name, tail) = rest.split_once(char::is_whitespace)?;
    // Once the line carries more than the subcommand it is being written, not
    // chosen.
    if tail.contains(char::is_whitespace) {
        return None;
    }
    let family = family_of(&format!("/{name}"))?;
    Some((family, tail))
}

/// The subcommands that start with `prefix`, for the menu.
pub fn matching_subcommands(
    family: &'static CommandFamily,
    prefix: &str,
) -> Vec<&'static FamilySubcommand> {
    family
        .subcommands
        .iter()
        .filter(|candidate| candidate.sub.starts_with(prefix))
        .collect()
}

/// Every row the prompt must not list on its own: the families themselves and
/// the rows they hold.
pub fn rows_spoken_for_by_a_family(families: &[CommandFamily]) -> Vec<&'static str> {
    let mut spoken = Vec::new();
    for family in families {
        spoken.push(family.name);
        spoken.extend(family.subcommands.iter().map(|candidate| candidate.row));
    }
    spoken.dedup();
    spoken
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::utils::resolve_command_spec;

    fn es() -> unic_langid::LanguageIdentifier {
        "es".parse().unwrap()
    }

    /// The table names rows; a row that does not exist is unreachable, which is
    /// the failure this whole file exists to prevent.
    #[test]
    fn every_family_and_every_subcommand_names_a_real_row() {
        for family in FAMILIES {
            assert!(
                resolve_command_spec(&format!("/{}", family.name)).is_some(),
                "/{} is a family with no row of its own",
                family.name
            );
            for sub in family.subcommands {
                assert!(
                    resolve_command_spec(&format!("/{}", sub.row)).is_some(),
                    "/{} {} points at /{}, which is not a row",
                    family.name,
                    sub.sub,
                    sub.row
                );
            }
        }
    }

    #[test]
    fn no_two_families_claim_the_same_name() {
        let mut seen: Vec<&str> = Vec::new();
        for family in FAMILIES {
            assert!(!seen.contains(&family.name), "/{} twice", family.name);
            seen.push(family.name);
        }
    }

    /// `/model effort high` is `/effort high`, and `/effort high` is itself.
    #[test]
    fn a_family_spelling_is_the_row_it_names() {
        assert_eq!(
            normalize_command_line("/model effort high"),
            CommandLine::Row("/effort high".to_string())
        );
        assert_eq!(
            normalize_command_line("/effort high"),
            CommandLine::Passthrough("/effort high".to_string())
        );
        assert_eq!(
            normalize_command_line("/session new"),
            CommandLine::Row("/new".to_string())
        );
        assert_eq!(
            normalize_command_line("/provider key sk-123"),
            CommandLine::Row("/key sk-123".to_string())
        );
    }

    /// Taking a session over is the session's order (Javiju, 02-12): it is
    /// spelled `/session take`, and `/take` is its shortcut like `/fork` is
    /// `/session fork`'s.
    #[test]
    fn taking_a_session_is_a_session_order() {
        assert_eq!(
            normalize_command_line("/session take"),
            CommandLine::Row("/take".to_string())
        );
        assert_eq!(
            normalize_command_line("/session take yes"),
            CommandLine::Row("/take yes".to_string())
        );
        assert_eq!(
            normalize_command_line("/take"),
            CommandLine::Passthrough("/take".to_string())
        );
    }

    /// A spelling may carry its own argument: `/skills on` is `/sk on`.
    #[test]
    fn a_subcommand_can_carry_its_own_argument() {
        assert_eq!(
            normalize_command_line("/skills on"),
            CommandLine::Row("/sk on".to_string())
        );
        assert_eq!(
            normalize_command_line("/skills pending"),
            CommandLine::Row("/skill".to_string())
        );
    }

    /// A family whose row takes free-form arguments keeps them: `/model
    /// claude-x` is the model picker's, not an unknown subcommand.
    #[test]
    fn a_free_form_family_keeps_its_argument() {
        assert_eq!(
            normalize_command_line("/model claude-x"),
            CommandLine::Row("/model claude-x".to_string())
        );
        assert_eq!(
            normalize_command_line("/server on"),
            CommandLine::Row("/server on".to_string())
        );
    }

    /// A bare family runs its own row (the lister or the panel), and a word it
    /// does not know is an error that lists its subcommands — never a message
    /// for the model.
    #[test]
    fn a_bare_family_runs_its_row_and_a_stranger_is_an_error() {
        assert_eq!(
            normalize_command_line("/session"),
            CommandLine::Row("/session".to_string())
        );
        match normalize_command_line("/session inventado") {
            CommandLine::UnknownSubcommand { family, word } => {
                assert_eq!(family.name, "session");
                assert_eq!(word, "inventado");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_known_line_is_a_row_or_a_family_and_a_path_is_neither() {
        assert!(is_known_command("/session"));
        assert!(is_known_command("/session new"));
        assert!(is_known_command("/model"));
        assert!(is_known_command("/effort high"));
        assert!(!is_known_command("/inventado"));
        assert!(!is_known_command("/etc/hosts"));
        assert!(!is_known_command("hola"));
    }

    /// What the person sees when they type the family alone: every spelling,
    /// each with what it does.
    #[test]
    fn the_family_help_lists_every_spelling() {
        let session = family_of("/session").unwrap();
        let text = family_help_text(&es(), session, None);
        for sub in session.subcommands {
            assert!(text.contains(&format!("/session {}", sub.sub)), "{text}");
        }
        assert!(text.contains("/session"), "{text}");

        let typo = family_help_text(&es(), session, Some("inventado"));
        assert!(typo.contains("inventado"), "{text}");
    }

    /// The rows a family already speaks for are not repeated in the prompt.
    #[test]
    fn the_prompt_does_not_repeat_what_a_family_says() {
        let spoken = rows_spoken_for_by_a_family(FAMILIES);
        for family in FAMILIES {
            assert!(spoken.contains(&family.name), "{}", family.name);
            for sub in family.subcommands {
                assert!(spoken.contains(&sub.row), "{}", sub.row);
            }
        }
    }

    /// As soon as the space after the family name is typed, the menu offers
    /// what the family holds — never rows.
    #[test]
    fn a_family_is_being_typed_after_its_name_and_a_space() {
        let (family, prefix) = family_being_typed("/session ").expect("the family is open");
        assert_eq!(family.name, "session");
        assert_eq!(prefix, "");

        let (_, prefix) = family_being_typed("/session co").expect("the family is open");
        assert_eq!(prefix, "co");
        assert_eq!(
            matching_subcommands(family_of("/session").unwrap(), prefix)
                .iter()
                .map(|s| s.sub)
                .collect::<Vec<_>>(),
            vec!["compact"]
        );

        assert!(family_being_typed("/session new now").is_none());
        assert!(family_being_typed("/mode ").is_none());
        assert!(family_being_typed("hola ").is_none());
    }
}
