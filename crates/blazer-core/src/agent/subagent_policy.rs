//! P2 — what a sub-agent or swarm member may do, and what it is told about it.
//!
//! A child has nobody to ask: it runs on its own, so an approval prompt would
//! either be auto-granted (what `wait_for_tool_approval` used to do) or hang
//! the turn until the coordinator gives up. The design
//! (`2026-11-13-tabla-de-permisos-y-modos.md`, «Subagentes y miembros del
//! swarm») settles it in three parts, and this module is the first two:
//!
//! 1. **`auto` is the ceiling.** Whatever a profile declares, a child never
//!    runs above `BypassPermissions` (the code's name for `auto`), because
//!    nobody reviews it. Two things narrow it, and only two: a read-only
//!    profile, and a parent in `plan` — that mode's children are how it looks
//!    around, so they are `plan` too (lote 24).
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
use std::path::Path;

/// The most a child may run with. `auto` is `BypassPermissions` in the code.
pub const CEILING: PermissionMode = PermissionMode::BypassPermissions;

/// The mode a child actually runs with, given what its type or profile asked
/// for and the mode its parent is running in.
///
/// Two things narrow a child, and only two:
///
/// - **the parent's mode.** A `plan` turn hands its children `plan`: they are
///   how that turn looks around, so they read, search and report, and the one
///   thing they may write is a plan — in the folder the run keeps its plans,
///   and nowhere else ([`outside_the_plans_folder`]). Nothing else changes on
///   disk, which is exactly what the parent's own mode promises;
/// - **its profile.** A read-only profile (Plan) stays read-only.
///
/// Everything else — `yolo` from a profile, a stray `swarm`, an `ask` that
/// cannot ask anyone — lands on `auto`, the ceiling.
pub fn ceiling_mode(requested: &PermissionMode, parent: Option<&PermissionMode>) -> PermissionMode {
    match (parent, requested) {
        (Some(PermissionMode::Plan), _) | (_, PermissionMode::Plan) => PermissionMode::Plan,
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
    /// The `auto` reviewer did not answer, or it escalated after too many
    /// blocks in a row. A child has nobody to escalate to, so it fails closed
    /// on the child instead of on the person.
    ReviewerUnavailable,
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
            Refusal::ReviewerUnavailable => {
                "Rechazado: el revisor del modo auto no aprobó esta acción o no respondió a \
                 tiempo, y un subagente no puede preguntarle a la persona. Cuéntale al \
                 coordinador qué querías hacer y por qué; él decide."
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
            Refusal::ReviewerUnavailable => "el revisor no lo aprobó",
        }
    }

    pub fn label_en(&self) -> &'static str {
        match self {
            Refusal::Critical => "critical",
            Refusal::NeedsThePerson => "needs the person's yes",
            Refusal::AsksThePerson => "asking the person",
            Refusal::SpawnsChildren => "spawning more children",
            Refusal::ReviewerUnavailable => "the reviewer did not approve it",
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
    // Activating a goal asks the person in every mode (11-12-2026), and a child
    // has nobody to ask: it is refused here instead of being granted unseen.
    if matches!(tool_type, ToolType::ActivateGoal) {
        return Some(Refusal::NeedsThePerson);
    }
    // The address book left `always_requires_approval` with the decision of
    // 13-12-2026 (YOLO passes it), but a child is not a mode: nobody there can
    // say yes, so it keeps the same door it had.
    if matches!(tool_type, ToolType::ContactsWrite) {
        return Some(Refusal::NeedsThePerson);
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

/// One row of the list: a group of tools a child may run without asking
/// anybody, and the sentence the person, the model and `docs/` read.
///
/// This table is the ONE place the list lives. [`allowed_without_asking`] walks
/// it, [`child_instructions`] prints it, and `docs/guides/local-swarm.md`
/// mirrors it — a test fails if the two drift apart. Two rows are conditional
/// and say so in their text: a write is only allowed inside the child's own
/// work folder, and a command only when it is not destructive.
pub struct Allowance {
    /// The heading, as the person reads it in the doc and the model in its
    /// instructions.
    pub what: &'static str,
    /// What exactly it covers.
    pub detail: &'static str,
    /// The tools the row grants with no condition. Empty for the two rows
    /// whose condition lives in the code ([`allowed_without_asking`]).
    pub tools: &'static [ToolType],
}

/// Everything a child may do with nobody's permission. Nothing outside this
/// list runs without a reviewer.
pub const ALLOWANCES: &[Allowance] = &[
    Allowance {
        what: "read",
        detail: "read files and folders, look at a PDF's pages or an image, and read the \
                 memory, skills, plans and artefacts this project already has",
        tools: &[
            ToolType::ReadFile,
            ToolType::ListDir,
            ToolType::ReadAttachmentPages,
            ToolType::RenderPdfPages,
            ToolType::ImageAnalysis,
            ToolType::Lsp,
            ToolType::HostCapabilities,
            ToolType::ListModels,
            ToolType::MemoryIndex,
            ToolType::MemoryRead,
            ToolType::SkillIndex,
            ToolType::SkillRead,
            ToolType::ArtifactList,
            ToolType::ArtifactRead,
            ToolType::PlanList,
            ToolType::PlanRead,
            ToolType::ReadTaskOutput,
            ToolType::WaitTask,
            ToolType::SuperShellRead,
            ToolType::SuperShellListExecutions,
        ],
    },
    Allowance {
        what: "search",
        detail: "grep and glob the project, search and fetch the web, search the \
                 project's knowledge, and look up generation models in the fal and \
                 OpenRouter catalogs (read-only: it spends nothing)",
        tools: &[
            ToolType::Grep,
            ToolType::Glob,
            ToolType::Search,
            ToolType::ToolSearch,
            ToolType::WebSearch,
            ToolType::WebFetch,
            ToolType::YoutubeSearch,
            ToolType::YoutubeInspect,
            ToolType::KnowledgeSearch,
            ToolType::KnowledgeRead,
            // Lote 246: a headless agent may look models up, though it can
            // never generate (those always ask a person it does not have).
            ToolType::FindGenerationModels,
        ],
    },
    Allowance {
        what: "write inside your work folder",
        detail: "write, edit, move and copy files — inside the folder you were given, \
                 never outside it",
        tools: &[],
    },
    Allowance {
        what: "non-destructive commands",
        detail: "run shell commands that do not destroy anything: builds, tests, \
                 git status and diff, listings, and the sandboxed workspace_exec",
        tools: &[ToolType::WorkspaceExec],
    },
    Allowance {
        what: "keep your own notes",
        detail: "create and tick your todo list, and write a plan in the session's plans \
                 folder",
        tools: &[
            ToolType::TodoRead,
            ToolType::TodoLists,
            ToolType::TodoCreate,
            ToolType::TodoEdit,
            ToolType::TodoDelete,
            ToolType::TodoComplete,
            ToolType::TodoReorder,
            ToolType::TodoTake,
            ToolType::TodoRelease,
            ToolType::PlanWrite,
            ToolType::PlanEdit,
            ToolType::ProposePlan,
        ],
    },
    Allowance {
        what: "talk to your coordinator and your team",
        detail: "send a message, ask the coordinator a question, answer one, and list \
                 who is in the team",
        tools: &[
            ToolType::SwarmMessage,
            ToolType::SwarmAskCoordinator,
            ToolType::SwarmReply,
            ToolType::SwarmList,
        ],
    },
];

/// Whether a child may run this call with nobody's permission.
///
/// The two conditional rows are here, where the condition is: a write is
/// allowed when it lands inside the child's own work folder, and a command when
/// the classifier says it does not destroy anything (`High` and above are what
/// damages or reaches out of it).
pub fn allowed_without_asking(
    tool_type: &ToolType,
    level: Option<&RiskLevel>,
    writes_outside_workspace: bool,
) -> bool {
    match tool_type {
        ToolType::Bash => level
            .map(|level| *level <= RiskLevel::Medium)
            .unwrap_or(true),
        // Lote 226 — a git order is graded like the shell command it is (read
        // = Safe, a write in its own folder = Low, anything leaving the
        // project = High), so a child can look at its own worktree without a
        // reviewer reading «git status» as an action outside its brief.
        ToolType::Git => level.is_some_and(|level| *level <= RiskLevel::Medium),
        ToolType::WriteFile
        | ToolType::EditFile
        | ToolType::NotebookEdit
        | ToolType::MoveFile
        | ToolType::CopyFile => !writes_outside_workspace,
        other => ALLOWANCES.iter().any(|row| row.tools.contains(other)),
    }
}

/// What a child's call may do, once the fixed list and the parent's mode have
/// spoken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Run it: it is on the list.
    Pass,
    /// Left to the reviewer the child inherited, with the brief as the
    /// measure (lote 87). What it approves runs; what it refuses comes back as
    /// the tool's result. A reviewer that does not answer is refused on the
    /// child, never turned into a question for the person.
    Review,
    /// Not run, with this reason as the tool's result.
    Refuse(Refusal),
}

/// The child's call, decided in one place.
///
/// `parent_mode` is the mode the coordinator's turn runs in. Since lote 87 it
/// only separates `plan` (a read-only turn, whose children are how it looks
/// around) from the rest: in every other mode what is off the list goes to the
/// reviewer the child inherited, with the brief as the measure.
///
/// `allowed_by_person` is the person's own permission rules vouching for this
/// call — an `allow` their own turn would honour. A child leans on it the same
/// way: no approval was going to be asked of them, so there is nothing it is
/// skipping. It is the only door that lets a child use a connector, because a
/// connector call is not on the list (lote 87, tarea 3).
pub fn verdict(
    tool_type: &ToolType,
    level: Option<&RiskLevel>,
    writes_outside_workspace: bool,
    parent_mode: Option<&PermissionMode>,
    allowed_by_person: bool,
) -> Verdict {
    if let Some(refusal) = refusal(tool_type, level) {
        return Verdict::Refuse(refusal);
    }
    if allowed_without_asking(tool_type, level, writes_outside_workspace) {
        return Verdict::Pass;
    }
    // The person's own `allow` rule vouches for a child exactly as it does for
    // their own turn: they wrote it, they mean it, and no approval was going to
    // be asked of them anyway — the rule is where they said yes in advance. It
    // is what makes a connector usable by a child at all (lote 87, tarea 3): a
    // connector call is not on the list, and one the person has allowed is the
    // only kind a child may call.
    if allowed_by_person {
        return Verdict::Pass;
    }
    // `plan` children are read-only by the mode itself, and that mode's own
    // answer names the one folder they may write the plan in.
    if matches!(parent_mode, Some(PermissionMode::Plan)) {
        return Verdict::Pass;
    }
    // Lote 87, tarea 4 — what is off the list is judged by the reviewer the
    // child inherited, in every mode. A child's work is a bounded brief, so
    // «is this needed and coherent with what I was asked to do?» is a question
    // a cheap model can answer; the modes only used to refuse because there
    // was nobody to ask. The reviewer still speaks for `auto` and `swarm` (and
    // for a surface that does not say), and now for `default`, `ask`,
    // `acceptedits` and `yolo` too.
    Verdict::Review
}

/// The list a child reads in its own instructions: what it cannot do, and
/// what to do instead. `has_coordinator` is false for a blocking `sub_agent`
/// whose report goes to the person through the parent's turn.
///
/// `plans_dir` is `Some` when the child runs in `plan` because its parent
/// does: then the list also says the one thing it may write and where.
///
/// It is deliberately short and concrete: a child that meets a wall mid-work
/// needs to recognise it, not to study a manual.
pub fn child_instructions(has_coordinator: bool, plans_dir: Option<&Path>) -> String {
    let instead = if has_coordinator {
        "do not look for a way around it: tell the coordinator the exact command (or tool \
         and arguments) and why the work needs it, then carry on with the rest. The \
         coordinator is the one who can ask the person."
    } else {
        "do not look for a way around it: name it in your final message — the exact \
         command or tool, and why the work needs it — and carry on with the rest."
    };
    // The allowance first: a child that knows the shape of its freedom meets
    // the wall later, and with the right question.
    let allowances = ALLOWANCES
        .iter()
        .map(|row| format!("- {} — {}", row.what, row.detail))
        .collect::<Vec<_>>()
        .join("\n");
    let list = format!(
        "## What you may do without asking\n\
         \n\
         Nobody approves a sub-agent's calls, so these are the calls that run on their own.\n\
         Anything else is measured against the brief you were given by the reviewer your\n\
         coordinator has: what does not fit is refused with a reason — nobody is asked on\n\
         your behalf.\n\
         \n\
         {allowances}\n\
         \n\
         ## What you cannot do\n\
         \n\
         These are refused the moment you try them, whatever the list says:\n\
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
    );
    match plans_dir {
        Some(dir) => format!("{list}\n\n{}", plan_child_section(dir, has_coordinator)),
        None => list,
    }
}

/// The paragraph a `plan` child reads: read-only, with the two exceptions the
/// mode grants it — writing the plan (in the run's folder, nowhere else) and
/// talking to the coordinator.
fn plan_child_section(plans_dir: &Path, has_coordinator: bool) -> String {
    let talk = if has_coordinator {
        "talk to the coordinator: send it what you found and ask it for what you need. \
         Your final message is your report."
    } else {
        "report: your final message is the deliverable, and it is where you say what you \
         would have needed."
    };
    format!(
        "## Plan mode: read-only, plans only\n\
         \n\
         You look, you search, you report — you do not change the project. Two things you \
         can do, and nothing else:\n\
         \n\
         - write the plan, and only inside this folder: {} — with `plan_write` and \
         `plan_edit`. Every other path (the repository, /tmp, another session) is refused, \
         and so is a path that climbs out with `..`, a symlink that leads out, and any \
         shell command that writes;\n\
         - {talk}",
        plans_dir.display()
    )
}

/// The same list as it reaches the coordinator, in the result of the tool that
/// spawned the child. It is a tool result and not part of the system prompt on
/// purpose: the coordinator's prompt is the provider's cache prefix.
///
/// `plan_children` is `Some` when this turn is in `plan` and its children
/// therefore run read-only, with the folder where they may write the plan.
pub fn parent_instructions(plan_children: Option<&Path>) -> String {
    let list =
        "A child never asks the person: it runs on a short list (read, search, write inside \
     its work folder, non-destructive commands, its own notes, talking to you). Anything off \
     that list goes to the reviewer your turn inherited, which measures it against the brief \
     you gave the child — it approves what fits, and refuses the rest with its reason. A \
     child of a `plan` turn is read-only and answers by that mode's rules instead.\n\
     \n\
     Children cannot do these — nobody approves their calls, and the critical ones are \
     refused outright:\n\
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
            .to_string();
    match plan_children {
        Some(dir) => format!(
            "{list}\n\n\
             ## Children of a plan-mode turn\n\
             \n\
             You are running in plan mode, so the children you launch are read-only too: they \
             read, search and report, and the only thing they may write is a plan — inside \
             this folder: {}\n\
             \n\
             They write it with `plan_write` and `plan_edit`; anything else, in any other \
             path, is refused. Give the one that writes every finding the others send you, \
             and let it write the plan.",
            dir.display()
        ),
        None => list,
    }
}

/// The reason a `plan` child reads when it tries to write anywhere but the
/// folder where the run keeps its plans. Spanish, like the other refusals this
/// agent loop hands a model, and it names the way out.
pub fn outside_the_plans_folder(plans_dir: &Path) -> String {
    format!(
        "Rechazado: en modo plan solo se escribe el plan, y solo en su carpeta: {}. \
         Cualquier otra ruta —el repositorio, /tmp, otra sesión—, una ruta que salga de la \
         carpeta con `..` o un enlace simbólico que apunte fuera, y cualquier comando de \
         shell que escriba, se rechazan. Escribe el plan con `plan_write` o `plan_edit`; \
         para lo demás, dile al coordinador qué necesitas y por qué.",
        plans_dir.display()
    )
}

/// Whether a call puts bytes on disk. The plan tools are not here: they are
/// the one write a `plan` child may make, and their own containment check lives
/// where they write (`execute_plan_tool`).
pub fn writes(tool_type: &ToolType, bash_level: Option<&RiskLevel>) -> bool {
    match tool_type {
        ToolType::WriteFile
        | ToolType::EditFile
        | ToolType::NotebookEdit
        | ToolType::MoveFile
        | ToolType::CopyFile => true,
        // Only the `Safe` row of the classifier looks without writing.
        ToolType::Bash => !matches!(bash_level, Some(RiskLevel::Safe)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::tools::{decision_for, Decision};

    /// Lote 75, tarea 4 — the list lives in ONE place and `docs/` reads the
    /// same words. A row added here without the doc (or the other way round)
    /// fails this test instead of shipping two truths.
    #[test]
    fn every_allowance_is_written_in_the_doc_the_person_reads() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/guides/local-swarm.md");
        let doc = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let flat = doc.split_whitespace().collect::<Vec<_>>().join(" ");
        for row in ALLOWANCES {
            let detail = row.detail.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                flat.contains(row.what),
                "the doc does not name the row «{}»",
                row.what
            );
            assert!(
                flat.contains(&detail),
                "the doc does not say what «{}» covers: {detail}",
                row.what
            );
        }
    }

    /// Lote 75, tarea 4 — the list is what runs in every mode but `auto`, and
    /// nothing on it is ever refused.
    #[test]
    fn the_list_runs_in_every_parent_mode() {
        for mode in [
            PermissionMode::Default,
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::BypassPermissions,
            PermissionMode::Yolo,
            PermissionMode::Swarm,
        ] {
            let read = verdict(&ToolType::ReadFile, None, false, Some(&mode), false);
            assert_eq!(read, Verdict::Pass, "reading is always on the list");
            let ordinary = verdict(
                &ToolType::Bash,
                Some(&RiskLevel::Medium),
                false,
                Some(&mode),
                false,
            );
            assert_eq!(
                ordinary,
                Verdict::Pass,
                "an ordinary command is on the list in {mode:?}"
            );
            let inside = verdict(
                &ToolType::WriteFile,
                Some(&RiskLevel::Low),
                false,
                Some(&mode),
                false,
            );
            assert_eq!(inside, Verdict::Pass, "a write inside the folder too");
            let asking = verdict(&ToolType::AskUser, None, false, Some(&mode), false);
            assert_eq!(
                asking,
                Verdict::Refuse(Refusal::AsksThePerson),
                "asking the person is refused in {mode:?}"
            );
            let child = verdict(&ToolType::SubAgent, None, false, Some(&mode), false);
            assert_eq!(
                child,
                Verdict::Refuse(Refusal::SpawnsChildren),
                "spawning more children is refused in {mode:?}"
            );
        }
    }

    /// Lote 87, tarea 4 — a `High` action that is not on the list goes to the
    /// reviewer the child inherited, whatever mode the coordinator's turn runs
    /// in. `plan` is the one exception: that mode answers with its own rules.
    #[test]
    fn an_off_the_list_action_is_reviewed_in_every_parent_mode() {
        let outside = verdict(
            &ToolType::WriteFile,
            Some(&RiskLevel::High),
            true,
            Some(&PermissionMode::BypassPermissions),
            false,
        );
        assert_eq!(outside, Verdict::Review, "auto's reviewer judges it");
        let swarm = verdict(
            &ToolType::WriteFile,
            Some(&RiskLevel::High),
            true,
            Some(&PermissionMode::Swarm),
            false,
        );
        assert_eq!(
            swarm,
            Verdict::Review,
            "a coordinator's swarm turn asks nobody either: the reviewer judges"
        );
        for mode in [
            PermissionMode::Default,
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::Yolo,
        ] {
            let reviewed = verdict(
                &ToolType::WriteFile,
                Some(&RiskLevel::High),
                true,
                Some(&mode),
                false,
            );
            assert_eq!(
                reviewed,
                Verdict::Review,
                "off the list, but a brief can vouch for it ({mode:?})"
            );
        }
        // A tool with no risk level at all — git, a connector — is off
        // the list the same way, and the reviewer is what decides it.
        let no_level = verdict(
            &ToolType::Git,
            None,
            false,
            Some(&PermissionMode::Ask),
            false,
        );
        assert_eq!(no_level, Verdict::Review);
        // The fixed refusals are still refusals: nobody reviews those.
        let asks = verdict(
            &ToolType::AskUser,
            None,
            false,
            Some(&PermissionMode::Ask),
            false,
        );
        assert_eq!(asks, Verdict::Refuse(Refusal::AsksThePerson));
        let always = verdict(
            &ToolType::GenerateImage,
            None,
            false,
            Some(&PermissionMode::Ask),
            false,
        );
        assert_eq!(always, Verdict::Refuse(Refusal::NeedsThePerson));
        // Critical is never reviewed, in any mode.
        let critical = verdict(
            &ToolType::Bash,
            Some(&RiskLevel::Critical),
            false,
            Some(&PermissionMode::BypassPermissions),
            false,
        );
        assert_eq!(critical, Verdict::Refuse(Refusal::Critical));
    }

    /// Lote 226 — what a child's `git` tool is judged by. The tool carries no
    /// risk level of its own, so every call — `git status --short` included —
    /// went to the reviewer as an off-the-list action, and on 13-12 the
    /// reviewer blocked a plain `git status` inside a worktree: the child had
    /// no way to look at its own branch, and its report said so. A git order
    /// that only reads is `Safe` and a commit in its own work folder is the
    /// same `Low` write as any other, which is what the grade now says.
    #[test]
    fn a_git_order_that_only_reads_is_on_the_childs_list() {
        let reading = verdict(
            &ToolType::Git,
            Some(&RiskLevel::Safe),
            false,
            Some(&PermissionMode::BypassPermissions),
            false,
        );
        assert_eq!(
            reading,
            Verdict::Pass,
            "reading git never goes to the reviewer"
        );
        let committing = verdict(
            &ToolType::Git,
            Some(&RiskLevel::Low),
            false,
            Some(&PermissionMode::BypassPermissions),
            false,
        );
        assert_eq!(
            committing,
            Verdict::Pass,
            "a commit inside the child's own worktree is a write inside the project"
        );
        // A git order that leaves the project is still the reviewer's, and one
        // nobody graded keeps the answer it had.
        let outside = verdict(
            &ToolType::Git,
            Some(&RiskLevel::High),
            false,
            Some(&PermissionMode::BypassPermissions),
            false,
        );
        assert_eq!(outside, Verdict::Review);
        let ungraded = verdict(
            &ToolType::Git,
            None,
            false,
            Some(&PermissionMode::Ask),
            false,
        );
        assert_eq!(ungraded, Verdict::Review);
    }

    /// Lote 75, tarea 4 — a `plan` parent keeps its own answer: the plan
    /// folder, with the message that names it.
    #[test]
    fn a_plan_child_is_left_to_the_plan_rules() {
        let high = verdict(
            &ToolType::WriteFile,
            Some(&RiskLevel::High),
            true,
            Some(&PermissionMode::Plan),
            false,
        );
        assert_eq!(high, Verdict::Pass, "plan mode answers with its own reason");
    }

    /// The design's matrix, one row per level, for every parent mode and every
    /// profile a child can be given. The parent's mode appears in exactly one
    /// place — `plan` narrows its children to `plan` (lote 24) — and everything
    /// else lands on the ceiling.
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
        // list speaks first, then the mode × level matrix decides the rest —
        // and anything the matrix answers with `Review` needs a person, so the
        // loop refuses it too (`needs_human` in `run_loop.rs`). A child has
        // nobody to review its calls, which is exactly why the table says so.
        let answer = |level: &RiskLevel, mode: &PermissionMode| -> Decision {
            if refusal(&ToolType::Bash, Some(level)).is_some() {
                // Critical is on the list; Forbidden is the guardrails' and is
                // also refused before anything else could pass it.
                return Decision::Reject;
            }
            match decision_for(level.clone(), mode) {
                Decision::Pass => Decision::Pass,
                // Ask, Review and Reject all need somebody the child does not
                // have; only an explicit allow rule could have let one through,
                // and this table models the matrix with no rules at all.
                _ => Decision::Reject,
            }
        };

        for parent in &parent_modes {
            for profile in &profiles {
                // What the resolver hands the child: its type's mode (`execute`
                // is BypassPermissions), then a profile may override it.
                let requested = profile.clone().unwrap_or(PermissionMode::BypassPermissions);
                let child = ceiling_mode(&requested, Some(parent));
                for level in &levels {
                    let expected = match (&child, level) {
                        // Read-only stays read-only: only looking passes.
                        (PermissionMode::Plan, RiskLevel::Safe) => Decision::Pass,
                        (PermissionMode::Plan, _) => Decision::Reject,
                        // The design's table, for every child at `auto`.
                        (_, RiskLevel::Safe) | (_, RiskLevel::Low) | (_, RiskLevel::Medium) => {
                            Decision::Pass
                        }
                        // `High` is `Review` in the matrix, and a child has
                        // no one to review it: production refuses the call.
                        (_, RiskLevel::High) => Decision::Reject,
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

    /// Lote 24 — the parent's mode counts: a `plan` turn hands every child
    /// `plan`, whatever its type or profile asked for. That is the whole point
    /// of the mode: the children are how it looks around.
    #[test]
    fn a_plan_parent_gives_every_child_plan() {
        for profile in [
            None,
            Some(PermissionMode::Ask),
            Some(PermissionMode::AcceptEdits),
            Some(PermissionMode::BypassPermissions),
            Some(PermissionMode::Yolo),
            Some(PermissionMode::Swarm),
            Some(PermissionMode::Plan),
        ] {
            let requested = profile.clone().unwrap_or(PermissionMode::BypassPermissions);
            assert_eq!(
                ceiling_mode(&requested, Some(&PermissionMode::Plan)),
                PermissionMode::Plan,
                "profile {profile:?} must not lift a plan parent's child"
            );
        }
    }

    /// … and nothing else moved: a parent that is not in `plan` still gives
    /// `auto` children, and the child's own read-only profile still wins.
    #[test]
    fn a_parent_that_is_not_in_plan_still_gives_auto_children() {
        for parent in [
            PermissionMode::Default,
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::BypassPermissions,
            PermissionMode::Yolo,
            PermissionMode::Swarm,
        ] {
            assert_eq!(
                ceiling_mode(&PermissionMode::BypassPermissions, Some(&parent)),
                CEILING,
                "parent {parent:?} must keep giving `auto` children"
            );
            assert_eq!(
                ceiling_mode(&PermissionMode::Plan, Some(&parent)),
                PermissionMode::Plan,
                "a read-only profile stays read-only under parent {parent:?}"
            );
        }
        // A child built with no parent mode in hand keeps the lot-20 answer.
        assert_eq!(ceiling_mode(&PermissionMode::Yolo, None), CEILING);
        assert_eq!(
            ceiling_mode(&PermissionMode::Plan, None),
            PermissionMode::Plan
        );
    }

    /// `yolo` never reaches a child: not from the parent, not from a profile.
    #[test]
    fn yolo_and_swarm_land_on_auto() {
        assert_eq!(ceiling_mode(&PermissionMode::Yolo, None), CEILING);
        assert_eq!(ceiling_mode(&PermissionMode::Swarm, None), CEILING);
        assert_eq!(
            ceiling_mode(&PermissionMode::BypassPermissions, None),
            CEILING
        );
        assert_eq!(ceiling_mode(&PermissionMode::Ask, None), CEILING);
        assert_eq!(ceiling_mode(&PermissionMode::AcceptEdits, None), CEILING);
        assert_eq!(ceiling_mode(&PermissionMode::Default, None), CEILING);
        assert_eq!(
            ceiling_mode(&PermissionMode::Plan, None),
            PermissionMode::Plan
        );
        assert_eq!(
            ceiling_mode(&PermissionMode::Yolo, Some(&PermissionMode::Yolo)),
            CEILING
        );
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
        assert_eq!(
            refusal(&ToolType::AskUser, None),
            Some(Refusal::AsksThePerson)
        );
        // 11-12-2026 (11.3): a child cannot commit the person to an unattended
        // loop. Activating a goal needs their yes, and a child has nobody to
        // ask, so it is refused and sent back to the parent.
        assert_eq!(
            refusal(&ToolType::ActivateGoal, None),
            Some(Refusal::NeedsThePerson)
        );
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

    /// Lote 87, tarea 3 — a connector call is not one of the allowances any
    /// more. A child may use one only when the person's own permission rules
    /// already allow that call, exactly as their own turn would: an allow rule
    /// is where they said yes in advance, so no approval is being skipped.
    #[test]
    fn a_connector_call_needs_the_persons_own_rule() {
        assert!(
            ALLOWANCES
                .iter()
                .all(|row| !row.tools.contains(&ToolType::McpCall)),
            "`mcp_call` is not on the fixed list (lote 87, tarea 3)"
        );
        for mode in [
            PermissionMode::Default,
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::BypassPermissions,
            PermissionMode::Yolo,
            PermissionMode::Swarm,
        ] {
            assert_eq!(
                verdict(&ToolType::McpCall, None, false, Some(&mode), true),
                Verdict::Pass,
                "the person's rule vouches for it in {mode:?}"
            );
            assert_ne!(
                verdict(&ToolType::McpCall, None, false, Some(&mode), false),
                Verdict::Pass,
                "and with no rule of theirs, a connector is not free in {mode:?}"
            );
        }
        // A tool that always needs the person is not opened by a rule: the
        // fixed refusal speaks before the person's allow does.
        assert_eq!(
            verdict(
                &ToolType::MailWrite,
                None,
                false,
                Some(&PermissionMode::Ask),
                true
            ),
            Verdict::Refuse(Refusal::NeedsThePerson),
            "an allow rule never unlocks what always asks a person"
        );
        // A critical command stays refused too.
        assert_eq!(
            verdict(
                &ToolType::Bash,
                Some(&RiskLevel::Critical),
                false,
                Some(&PermissionMode::BypassPermissions),
                true
            ),
            Verdict::Refuse(Refusal::Critical)
        );
    }

    /// Both lists exist, say the same things, and each one names the right
    /// audience.
    #[test]
    fn both_lists_carry_the_same_prohibitions() {
        let child = child_instructions(true, None);
        let parent = parent_instructions(None);
        for needle in ["sudo", "git push --force", "skills", "mail"] {
            assert!(child.contains(needle), "child list lacks {needle}");
            assert!(parent.contains(needle), "parent list lacks {needle}");
        }
        assert!(child.contains("tell the coordinator"));
        assert!(parent.contains("Do it yourself"));
        // A child with no coordinator is told to report in its final message.
        assert!(child_instructions(false, None).contains("final message"));
        assert!(!child_instructions(false, None).contains("tell the coordinator"));
    }

    /// Lote 24 — a child of a `plan` parent reads, in its own instructions,
    /// that it is read-only and the two things it may still do: write the plan
    /// in the run's folder, and talk to the coordinator.
    #[test]
    fn a_plan_child_is_told_it_is_read_only_and_where_it_can_write() {
        let dir = Path::new("/state/plans");
        let child = child_instructions(true, Some(dir));
        assert!(child.contains("read-only"), "{child}");
        assert!(
            child.contains("/state/plans"),
            "the list names the folder it CAN write: {child}"
        );
        assert!(child.contains("plan_write") && child.contains("plan_edit"));
        assert!(
            child.contains("talk to the coordinator"),
            "talking back is the other exception: {child}"
        );
        // The prohibitions of the base list survive: it is the same list plus
        // one paragraph, not a different one.
        for needle in ["sudo", "git push --force", "mail"] {
            assert!(child.contains(needle), "the plan child lost {needle}");
        }
        // Without a coordinator it reports in its final message instead.
        let alone = child_instructions(false, Some(dir));
        assert!(alone.contains("final message"));
        assert!(!alone.contains("talk to the coordinator"));
    }

    /// … and the parent reads the same case in the spawn result, which is a
    /// tool result and never part of its already-cached prompt.
    #[test]
    fn a_plan_parent_is_told_its_children_are_read_only() {
        let dir = Path::new("/state/plans");
        let parent = parent_instructions(Some(dir));
        assert!(parent.contains("plan mode"), "{parent}");
        assert!(parent.contains("/state/plans"), "{parent}");
        assert!(parent.contains("read-only"));
        // The lot-20 list is still there: the plan paragraph is added to it.
        for needle in ["sudo", "git push --force", "mail"] {
            assert!(parent.contains(needle), "the plan parent lost {needle}");
        }
    }

    /// The Spanish reason a plan child gets when it writes anywhere else names
    /// the one folder it may write, and says how.
    #[test]
    fn the_plan_childs_write_refusal_names_the_folder_and_the_way_out() {
        let reason = outside_the_plans_folder(Path::new("/state/plans"));
        assert!(reason.contains("/state/plans"), "{reason}");
        assert!(reason.contains("plan_write") && reason.contains("plan_edit"));
        assert!(reason.contains("/tmp"), "it names what is refused too");
    }

    /// Only the file tools and a shell command that is not `Safe` count as
    /// writes; reading, searching and messaging never do.
    #[test]
    fn writes_sees_the_file_tools_and_the_shell() {
        for tool in [
            ToolType::WriteFile,
            ToolType::EditFile,
            ToolType::MoveFile,
            ToolType::CopyFile,
        ] {
            assert!(writes(&tool, None), "{tool:?} writes");
        }
        assert!(writes(&ToolType::Bash, None));
        assert!(writes(&ToolType::Bash, Some(&RiskLevel::Low)));
        assert!(!writes(&ToolType::Bash, Some(&RiskLevel::Safe)));
        for tool in [
            ToolType::ReadFile,
            ToolType::Grep,
            ToolType::WebSearch,
            ToolType::SendMessage,
            ToolType::SwarmMessage,
            ToolType::PlanWrite,
            ToolType::PlanEdit,
        ] {
            assert!(!writes(&tool, None), "{tool:?} is not a write");
        }
    }
}
