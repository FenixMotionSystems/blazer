//! P2 — what a sub-agent or swarm member may do, and what it is told about it.
//!
//! A child has nobody to ask: it runs on its own, so an approval prompt would
//! either be auto-granted (what `wait_for_tool_approval` used to do) or hang
//! the turn until the coordinator gives up. The design
//! (`2026-11-13-tabla-de-permisos-y-modos.md`, «Subagentes y miembros del
//! swarm») settles it in three parts, and this module is the first two:
//!
//! 1. **`auto` is the ceiling.** Whatever the parent's mode says and whatever
//!    a profile declares, a child never runs above `BypassPermissions` (the
//!    code's name for `auto`), because nobody reviews it. Read-only profiles
//!    (Plan) stay read-only: down is allowed, up is not.
//! 2. **A fixed refusal list.** Critical actions, the tools that always ask a
//!    person, asking the person, and launching more children are refused the
//!    moment they are tried, with the reason — and the coordinator is told.
//! 3. **Say it before, not after.** [`child_instructions`] is the list the
//!    child reads in its own instructions, and [`parent_instructions`] is the
//!    same list in the result of the tool that spawned it. Both are prompt
//!    text on purpose: the coordinator's own system prompt does not change, so
//!    its cache prefix stays valid.
//!
//! The refusal happens before the mode × level matrix, so no profile, rule or
//! parent mode can route around it.

use crate::tools::{RiskLevel, ToolType};
use crate::PermissionMode;

/// The most a child may run with. `auto` is `BypassPermissions` in the code.
pub const CEILING: PermissionMode = PermissionMode::BypassPermissions;

/// The mode a child actually runs with, given what its type or profile asked
/// for.
///
/// `Plan` stays `Plan`: a read-only profile is the one thing narrower than
/// `auto`, and it must stay narrow. Everything else — `yolo` from a profile,
/// a stray `swarm`, an `ask` that cannot ask anyone — lands on `auto`, the
/// ceiling.
pub fn ceiling_mode(requested: &PermissionMode) -> PermissionMode {
    match requested {
        PermissionMode::Plan => PermissionMode::Plan,
        _ => CEILING,
    }
}

/// Why a child's call was refused before it ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Critical bash: damage without an easy way back, or handing over the
    /// machine.
    Critical,
    /// A tool that always asks a person, in every mode: money, skills, and
    /// writing to mail, GitHub or storage.
    NeedsThePerson,
    /// Asking the person a question.
    AsksThePerson,
    /// Launching another sub-agent or swarm.
    SpawnsChildren,
}

impl Refusal {
    /// What the child's model reads as the tool's result. Spanish, like the
    /// other refusal this agent loop writes, and it names the way out.
    pub fn reason(&self) -> &'static str {
        match self {
            Refusal::Critical => {
                "Rechazado por crítico: un subagente no ejecuta acciones críticas y no hay \
                 nadie que pueda aprobarlas. No busques otra ruta: dile al coordinador el \
                 comando exacto y el motivo, y sigue con lo demás."
            }
            Refusal::NeedsThePerson => {
                "Rechazado: esta herramienta siempre necesita el sí de una persona y un \
                 subagente no puede pedírselo. Dile al coordinador qué necesitas y por qué, y \
                 sigue con lo demás."
            }
            Refusal::AsksThePerson => {
                "Rechazado: un subagente no puede preguntar a la persona. Devuelve la pregunta \
                 —con lo que sepas y lo que falte— al coordinador, que sí puede hacerla."
            }
            Refusal::SpawnsChildren => {
                "Rechazado: un subagente no puede lanzar otros subagentes. Plantea al \
                 coordinador el reparto que propones y sigue con tu parte."
            }
        }
    }

    /// The short label the coordinator's notice carries, in the two languages
    /// the product speaks.
    pub fn label_es(&self) -> &'static str {
        match self {
            Refusal::Critical => "crítico",
            Refusal::NeedsThePerson => "necesita el sí de una persona",
            Refusal::AsksThePerson => "preguntar a la persona",
            Refusal::SpawnsChildren => "lanzar otros subagentes",
        }
    }

    pub fn label_en(&self) -> &'static str {
        match self {
            Refusal::Critical => "critical",
            Refusal::NeedsThePerson => "needs the person's yes",
            Refusal::AsksThePerson => "asking the person",
            Refusal::SpawnsChildren => "spawning more children",
        }
    }

    /// What the child tried, short enough for one transcript line: the command
    /// for a shell call, the tool and its first argument otherwise.
    pub fn attempt(tool_name: &str, args: &serde_json::Value) -> String {
        let detail = args
            .get("command")
            .and_then(|value| value.as_str())
            .or_else(|| args.get("path").and_then(|value| value.as_str()))
            .or_else(|| args.get("query").and_then(|value| value.as_str()));
        match detail {
            Some(detail) => {
                let flat = detail.split_whitespace().collect::<Vec<_>>().join(" ");
                let short: String = flat.chars().take(80).collect();
                let cut = if short.len() < flat.len() {
                    format!("{short}…")
                } else {
                    short
                };
                format!("`{tool_name}` `{cut}`")
            }
            None => format!("`{tool_name}`"),
        }
    }
}

/// The refusal for a call a child is about to make, if there is one.
///
/// `level` is the bash classification of the call when the tool runs a
/// command; the other tools have no level and are judged by type alone.
pub fn refusal(tool_type: &ToolType, level: Option<&RiskLevel>) -> Option<Refusal> {
    if level == Some(&RiskLevel::Critical) {
        return Some(Refusal::Critical);
    }
    if super::always_requires_approval(tool_type) {
        return Some(Refusal::NeedsThePerson);
    }
    if matches!(tool_type, ToolType::AskUser) {
        return Some(Refusal::AsksThePerson);
    }
    if matches!(
        tool_type,
        ToolType::SubAgent | ToolType::SubAgentResume | ToolType::SubAgentInject
    ) || matches!(tool_type, ToolType::SwarmSpawn | ToolType::SwarmAdd)
    {
        return Some(Refusal::SpawnsChildren);
    }
    None
}

/// The list a child reads in its own instructions: what it cannot do, and
/// what to do instead. `has_coordinator` is false for a blocking `sub_agent`
/// whose report goes to the person through the parent's turn.
///
/// It is deliberately short and concrete: a child that meets a wall mid-work
/// needs to recognise it, not to study a manual.
pub fn child_instructions(has_coordinator: bool) -> String {
    let instead = if has_coordinator {
        "do not look for a way around it: tell the coordinator the exact command (or tool \
         and arguments) and why the work needs it, then carry on with the rest. The \
         coordinator is the one who can ask the person."
    } else {
        "do not look for a way around it: name it in your final message — the exact \
         command or tool, and why the work needs it — and carry on with the rest."
    };
    format!(
        "## What you cannot do\n\
         \n\
         Nobody approves your calls, so these are refused the moment you try them:\n\
         \n\
         - administrator rights: `sudo`, `su`, `doas`, elevation prompts;\n\
         - installers downloaded and run in one line (`curl … | sh`, `iwr … | iex`), and \
         turning off the machine's script policy;\n\
         - deleting or moving whole folders outside the working folder, and forcing a push \
         (`git push --force`);\n\
         - shutting down or rebooting the machine;\n\
         - touching keys (`ssh-keygen` over an existing one, `gpg --import`) and scheduled \
         tasks or services that start on their own;\n\
         - spending money: generating images or video, and the oracle;\n\
         - creating, refining or deleting skills;\n\
         - sending anything outside: writing mail, GitHub or storage;\n\
         - asking the person a question, and launching other sub-agents.\n\
         \n\
         Hard guardrails are unchanged: protected paths and forbidden commands are refused \
         in every mode.\n\
         \n\
         When one of these is what the work needs, {instead}"
    )
}

/// The same list as it reaches the coordinator, in the result of the tool that
/// spawned the child. It is a tool result and not part of the system prompt on
/// purpose: the coordinator's prompt is the provider's cache prefix.
pub fn parent_instructions() -> String {
    "Children cannot do these — they run at `auto` at most, nobody approves their calls, \
     and the critical ones are refused outright:\n\
     \n\
     - administrator rights (`sudo`, `su`, `doas`, elevation);\n\
     - installers downloaded and run in one line, and disabling the script policy;\n\
     - deleting or moving whole folders outside the working folder, `git push --force`;\n\
     - shutting down or rebooting the machine;\n\
     - touching keys, and scheduled tasks or services that start on their own;\n\
     - spending money (images, video, the oracle) and changing skills;\n\
     - writing mail, GitHub or storage;\n\
     - asking the person a question, and launching more sub-agents.\n\
     \n\
     A child that needs one of these tells you instead of doing it. Do it yourself when the \
     work needs it: you are the one who can ask the person."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{decision_for, Decision};

    /// The design's matrix, one row per level, for every parent mode and every
    /// profile a child can be given. The parent's mode does not appear in the
    /// outcome: that is the point of `auto` being a ceiling.
    #[test]
    fn the_child_matrix_is_the_same_whatever_the_parent_and_profile_say() {
        let parent_modes = [
            PermissionMode::Default,
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::BypassPermissions,
            PermissionMode::Yolo,
            PermissionMode::Plan,
            PermissionMode::Swarm,
        ];
        let profiles = [
            None,
            Some(PermissionMode::Ask),
            Some(PermissionMode::AcceptEdits),
            Some(PermissionMode::BypassPermissions),
            Some(PermissionMode::Yolo),
            Some(PermissionMode::Swarm),
            Some(PermissionMode::Plan),
        ];
        let levels = [
            RiskLevel::Safe,
            RiskLevel::Low,
            RiskLevel::Medium,
            RiskLevel::High,
            RiskLevel::Critical,
            RiskLevel::Forbidden,
        ];

        // What the run loop actually answers for a child: the fixed refusal
        // list speaks first, then the mode × level matrix decides the rest.
        let answer = |level: &RiskLevel, mode: &PermissionMode| -> Decision {
            if refusal(&ToolType::Bash, Some(level)).is_some() {
                // Critical is on the list; Forbidden is the guardrails' and is
                // also refused before anything else could pass it.
                return Decision::Reject;
            }
            decision_for(level.clone(), mode)
        };

        for parent in &parent_modes {
            for profile in &profiles {
                // What the resolver hands the child: its type's mode (`execute`
                // is BypassPermissions), then a profile may override it.
                let requested = profile.clone().unwrap_or(PermissionMode::BypassPermissions);
                let child = ceiling_mode(&requested);
                for level in &levels {
                    let expected = match (&child, level) {
                        // Read-only stays read-only: only looking passes.
                        (PermissionMode::Plan, RiskLevel::Safe) => Decision::Pass,
                        (PermissionMode::Plan, _) => Decision::Reject,
                        // The design's table, for every child at `auto`.
                        (_, RiskLevel::Safe)
                        | (_, RiskLevel::Low)
                        | (_, RiskLevel::Medium) => Decision::Pass,
                        (_, RiskLevel::High) => Decision::Review,
                        (_, RiskLevel::Critical) => Decision::Reject,
                        (_, RiskLevel::Forbidden) => Decision::Reject,
                    };
                    assert_eq!(
                        answer(level, &child),
                        expected,
                        "parent {parent:?}, profile {profile:?}, level {level:?}"
                    );
                }
            }
        }
    }

    /// `yolo` never reaches a child: not from the parent, not from a profile.
    #[test]
    fn yolo_and_swarm_land_on_auto() {
        assert_eq!(ceiling_mode(&PermissionMode::Yolo), CEILING);
        assert_eq!(ceiling_mode(&PermissionMode::Swarm), CEILING);
        assert_eq!(ceiling_mode(&PermissionMode::BypassPermissions), CEILING);
        assert_eq!(ceiling_mode(&PermissionMode::Ask), CEILING);
        assert_eq!(ceiling_mode(&PermissionMode::AcceptEdits), CEILING);
        assert_eq!(ceiling_mode(&PermissionMode::Default), CEILING);
        assert_eq!(ceiling_mode(&PermissionMode::Plan), PermissionMode::Plan);
    }

    #[test]
    fn the_fixed_refusal_list_is_the_design_one() {
        assert_eq!(
            refusal(&ToolType::Bash, Some(&RiskLevel::Critical)),
            Some(Refusal::Critical)
        );
        assert_eq!(refusal(&ToolType::Bash, Some(&RiskLevel::High)), None);
        for tool in [
            ToolType::GenerateImage,
            ToolType::GenerateVideo,
            ToolType::OracleCall,
            ToolType::SkillWrite,
            ToolType::SkillRefine,
            ToolType::SkillDelete,
            ToolType::MailWrite,
            ToolType::GithubWrite,
            ToolType::StorageWrite,
        ] {
            assert_eq!(
                refusal(&tool, None),
                Some(Refusal::NeedsThePerson),
                "{tool:?} always asks a person"
            );
        }
        assert_eq!(refusal(&ToolType::AskUser, None), Some(Refusal::AsksThePerson));
        for tool in [
            ToolType::SubAgent,
            ToolType::SubAgentResume,
            ToolType::SwarmSpawn,
        ] {
            assert_eq!(
                refusal(&tool, None),
                Some(Refusal::SpawnsChildren),
                "{tool:?} launches more children"
            );
        }
        assert_eq!(refusal(&ToolType::ReadFile, None), None);
        assert_eq!(refusal(&ToolType::WriteFile, None), None);
        assert_eq!(refusal(&ToolType::Bash, Some(&RiskLevel::Low)), None);
    }

    /// Both lists exist, say the same things, and each one names the right
    /// audience.
    #[test]
    fn both_lists_carry_the_same_prohibitions() {
        let child = child_instructions(true);
        let parent = parent_instructions();
        for needle in ["sudo", "git push --force", "skills", "mail"] {
            assert!(child.contains(needle), "child list lacks {needle}");
            assert!(parent.contains(needle), "parent list lacks {needle}");
        }
        assert!(child.contains("tell the coordinator"));
        assert!(parent.contains("Do it yourself"));
        // A child with no coordinator is told to report in its final message.
        assert!(child_instructions(false).contains("final message"));
        assert!(!child_instructions(false).contains("tell the coordinator"));
    }
}
