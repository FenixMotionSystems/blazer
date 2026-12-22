//! The one door every tool call goes through.
//!
//! A call is not run until it has been through here: the hard guardrails, the
//! person's own rules, the tools a session blocks, the risk of the shell line
//! or of where a file write lands, a child's policy and its reviewer, the
//! `auto` reviewer, and finally whether a person has to be asked. It lives in
//! its own file because two callers need it: the agent loop, for the calls the
//! model makes, and code mode (`run_script`), for the calls a script makes. The
//! sequence is the same one, with the same values at the same moment; only the
//! screen differs, and that is the caller's business.
//!
//! What the gate does not do: run anything, ask anything, or write the
//! transcript. It answers *may this run, and does it need a person*, and the
//! caller sends the question and dispatches the call.

use super::Agent;
use crate::tools::jail_exit::{self, ExitState};
use blazer_common::tools::ToolType;

/// What the gate decided about one call.
pub(crate) struct ToolGate {
    /// The arguments to show a person and to hand the tool: `mcp_call` carries
    /// the resolved server and tool it really is, the rest are untouched.
    pub tool_request_args: serde_json::Value,
    /// Somebody has to say yes before it runs.
    pub requires_approval: bool,
    /// How the call was allowed, for the transcript and the ledger:
    /// `autoapproved_by_mode:auto`, `autoapproved_by_rule:<rule>`, the
    /// reviewer's, or `pending_user_approval`.
    pub approval_origin: String,
    /// The level of the command or of the write, when it has one.
    pub risk_warning: Option<String>,
    /// Set when the call does not run at all. The two sentences are what the
    /// screen is told and what the model reads as the tool's result.
    pub refusal: Option<GateRefusal>,
    /// The `auto` reviewer's own sentence for the card, when its block became
    /// a person's question instead of a refusal (lote 168): «el revisor lo
    /// pararía: va más allá de lo pedido (0.73)». `None` for every call the
    /// reviewer did not stop.
    pub review_note: Option<String>,
    /// What the model reads if the person says no to a call the reviewer had
    /// stopped: today's block text, so a «no» answers with the reviewer's
    /// reason and not with a bare rejection.
    pub review_refusal: Option<String>,
    /// Whether the command asked to leave the `auto` jail, and what it takes.
    pub jail_exit: ExitState,
}

/// Why a call never ran, in the two words its two readers need.
pub(crate) struct GateRefusal {
    /// What the person's screen is told.
    pub announce: String,
    /// What the model reads in place of a tool result.
    pub record: String,
    /// A guardrail or a deny rule is answered as a finished row — the call was
    /// tried and refused — while a child's policy and a reviewer answer with
    /// the "not run" row, because nothing was ever going to happen.
    as_not_run: bool,
}

impl ToolGate {
    fn refused(reason: String) -> Self {
        Self {
            tool_request_args: serde_json::Value::Null,
            requires_approval: false,
            approval_origin: String::new(),
            risk_warning: None,
            refusal: Some(GateRefusal {
                announce: reason.clone(),
                record: format!("Error: {reason}"),
                as_not_run: false,
            }),
            review_note: None,
            review_refusal: None,
            jail_exit: ExitState::Nothing,
        }
    }

    /// A refusal whose texts are already what each reader should see.
    fn refused_with_detail(detail: String) -> Self {
        Self {
            tool_request_args: serde_json::Value::Null,
            requires_approval: false,
            approval_origin: String::new(),
            risk_warning: None,
            refusal: Some(GateRefusal {
                announce: detail.clone(),
                record: detail,
                as_not_run: true,
            }),
            review_note: None,
            review_refusal: None,
            jail_exit: ExitState::Nothing,
        }
    }

    /// Tell the screen a call never ran. The two shapes are the design's: a
    /// guardrail's row is a completed failure, a policy's row says "not run".
    ///
    /// `parent_tool_id` names the `run_script` call a script's call came from;
    /// a call the model made itself has none.
    pub(crate) async fn announce_refusal(
        &self,
        event_tx: &tokio::sync::mpsc::Sender<crate::protocol::AgentMessage>,
        tool_id: &str,
        parent_tool_id: Option<&str>,
        tool_name: &str,
        args: &serde_json::Value,
    ) {
        let Some(refusal) = &self.refusal else {
            return;
        };
        if refusal.as_not_run {
            super::run_loop::announce_not_run(
                event_tx,
                tool_id,
                tool_name,
                args,
                &refusal.announce,
            )
            .await;
            return;
        }
        let _ = event_tx
            .send(crate::protocol::AgentMessage::ToolCompleted {
                tool_id: tool_id.to_string(),
                result: crate::protocol::ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(refusal.announce.clone()),
                },
                parent_tool_id: parent_tool_id.map(str::to_string),
            })
            .await;
    }
}

impl Agent {
    /// A skill tool while the person has skills switched off.
    ///
    /// The conversation may still carry the index and the skills tools — it was
    /// built while they were on, and rewriting that prefix under it would throw
    /// the provider's cache away — so the answer is a refusal that names the
    /// reason, not an offer the model can act on (decided 11-12-2026).
    fn skills_refusal(&self, tool_type: &ToolType) -> Option<String> {
        if self.config.skills_allowed {
            return None;
        }
        matches!(
            tool_type,
            ToolType::SkillIndex
                | ToolType::SkillRead
                | ToolType::SkillWrite
                | ToolType::SkillRefine
                | ToolType::SkillDelete
                | ToolType::SkillProposals
        )
        .then(|| {
            "The person has switched skills off: no skill is used in this conversation now. \
             Do not retry it — carry on with what you have, or say what the skill would have \
             given you and why you needed it."
                .to_string()
        })
    }

    /// The gate. See the module's doc: this is the only place that decides
    /// whether a tool call runs.
    pub(crate) async fn gate_tool_call(
        &mut self,
        tool_type: &ToolType,
        name: &str,
        arguments: &serde_json::Value,
        doom_loop_detected: bool,
    ) -> ToolGate {
        let guard_ctx =
            crate::tools::guardrails::GuardContext::for_workspace(self.workspace_dir.as_deref());
        // Git that would lose work is NOT refused here any more (decided
        // 13-12-2026, tanda A1: «quiero pensar que una ia es suficientemente
        // inteligente para usar esos comandos con responsabilidad»). It is an
        // ordinary line for the mode: graded by what it does — a `reset`, a
        // `clean` or a `branch -D` is `Medium`, so `auto` and `yolo` pass and
        // the modes that ask, ask — and `bash` saves the same recovery point
        // the git tool saves before it runs (`git_backup::backup_before_shell`).
        let guarded = crate::tools::guardrails::hard_block_reason(tool_type, arguments, &guard_ctx);
        // The person's own rules (~/.blazer/permissions.json and the project's
        // .blazer/permissions.json). Read on every call so an edit takes effect
        // without restarting anything.
        let rule_verdict =
            blazer_common::permission_rules::PermissionRules::load_effective(
                self.workspace_dir.as_deref(),
            )
            .evaluate(
                tool_type,
                arguments,
                &blazer_common::permission_rules::RuleContext {
                    workspace_root: self.workspace_dir.clone(),
                },
            );
        let rule_denied = match &rule_verdict {
            blazer_common::permission_rules::RuleVerdict::Deny(rule) => Some(format!(
                "Blocked by the person's permission rule `{rule}` (deny list in permissions.json). Do not retry it: take another route, or tell the person what you needed and why."
            )),
            _ => None,
        };
        if let Some(reason) = guarded
            .or(rule_denied)
            .or_else(|| self.skills_refusal(tool_type))
            .or_else(|| self.blocked_tool_reason(tool_type, name, arguments))
        {
            return ToolGate::refused(reason);
        }

        // A command that wants out of the `auto` jail. Only a person opens that
        // door, so where there is none the answer is given now and the model
        // can look for another way.
        //
        // The executor learns the mode first: whether there is a jail at all is
        // its answer, and on the first call of a turn it still had the default.
        self.tool_executor
            .set_permission_mode(self.permission_mode.clone());
        let jail_exit = self.tool_executor.jail_exit_state(tool_type, arguments);
        let asks_to_leave = matches!(jail_exit, ExitState::Ask { .. });
        if asks_to_leave && !self.can_ask_the_person() {
            if self.is_subagent {
                self.report_refusal_to_coordinator(
                    name,
                    arguments,
                    &super::subagent_policy::Refusal::NeedsThePerson,
                );
            }
            return ToolGate::refused_with_detail(format!("Error: {}", jail_exit::NOBODY_TO_ASK));
        }

        // A paid generation that cannot run (no prompt, an unreadable input, a
        // model that cannot do it, no key) is the model's to fix: say so now,
        // before asking anyone to approve it.
        if let Some(kind) = super::run_loop::generation_kind(tool_type) {
            if let Err(reason) =
                crate::tools::generate::preflight(kind, arguments, self.workspace_dir.as_deref())
                    .await
            {
                return ToolGate::refused(reason);
            }
        }

        // What the server says about the tool this `mcp_call` names, resolved
        // once: the mode and the person's rules are applied to what the call
        // really is.
        let mcp_kind = self.mcp_call_kind(tool_type, arguments);
        let mut approval_origin = if !self.allows_tool_without_host_approval_with(tool_type, mcp_kind)
            || doom_loop_detected
        {
            "pending_user_approval".to_string()
        } else {
            format!("autoapproved_by_mode:{}", self.permission_mode.as_str())
        };
        let mut tool_request_args = if *tool_type == ToolType::McpCall {
            self.resolve_mcp_call(arguments)
                .map(|resolved| resolved.as_tool_request_args())
                .unwrap_or_else(|_| arguments.clone())
        } else {
            arguments.clone()
        };
        // What «always» would remember, for the card. Whatever the model wrote
        // in that field is not it.
        if *tool_type == ToolType::Bash {
            if let Some(args) = tool_request_args.as_object_mut() {
                args.remove(jail_exit::EXIT_RULE_ARG);
                if let ExitState::Ask { rule, .. } = &jail_exit {
                    args.insert(jail_exit::EXIT_RULE_ARG.into(), rule.label().into());
                }
            }
        }

        // TEMP DIAGNOSTIC: the agent builder's "Instrucciones" field sometimes
        // stays empty though the model claims it set it. Log which keys actually
        // arrived server-side + the parsed instructions length so we can tell if
        // the parser dropped it (→ server) or the client fails to apply it (→
        // web). Logged at warn so it shows regardless of RUST_LOG level. Remove
        // once the root cause is pinned.
        if name == "update_agent_draft" {
            let keys: Vec<String> = tool_request_args
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default();
            let instructions_len = tool_request_args
                .get("instructions")
                .and_then(|v| v.as_str())
                .map(|s| s.len());
            // target = "blazer_server" so it shows under the log filter that's
            // actually enabled on the deployment (blazer_core is filtered out by
            // RUST_LOG).
            tracing::warn!(
                target: "blazer_server",
                keys = ?keys,
                instructions_len = ?instructions_len,
                "update_agent_draft args received (diagnostic)"
            );
        }

        // Risk-graded approval for command-running tools, and for file writes
        // that leave the working folder (P3). The classifier decides by what
        // each piece does and where; `decision_for` is the mode × level matrix.
        //
        // Lote 114, §5.3 — the tools whose text is a shell line are all graded,
        // not just `bash`: `workspace_exec`, which runs on the person's machine
        // in the TUI, and the supershell's keystrokes, which run when the Enter
        // lands. The web chat's `workspace_exec` is the runner's bubblewrap and
        // approves everything on purpose, so it keeps no level.
        let shell_level = match tool_type {
            ToolType::Bash | ToolType::WorkspaceExec => shell_risk_level(
                tool_type,
                &tool_request_args,
                self.workspace_dir.as_deref(),
                self.tool_executor.runs_in_the_server_jail(),
            ),
            // Lote 226 — the `git` tool is a shell line too, and grading it is
            // what keeps a read out of the reviewer's hands: a `git status
            // --short` inside a child's worktree used to reach it as an action
            // with no level, and was refused as outside the brief.
            ToolType::Git => {
                let subcommand = tool_request_args
                    .get("subcommand")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let args: Vec<String> = tool_request_args
                    .get("args")
                    .and_then(|value| value.as_array())
                    .map(|args| {
                        args.iter()
                            .filter_map(|arg| arg.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let cwd = tool_request_args
                    .get("cwd")
                    .and_then(|value| value.as_str())
                    .map(std::path::PathBuf::from);
                Some(crate::tools::classify_git_call(
                    subcommand,
                    &args,
                    self.workspace_dir.as_deref(),
                    cwd.as_deref(),
                ))
            }
            // Keystrokes into a live terminal, not a command: the line is
            // whatever was typed before this write plus this write, and it only
            // runs if the Enter is in it. `None` when nothing runs (a partial
            // line, the answer to a question the shell is asking).
            ToolType::SuperShellWrite => {
                crate::tools::supershell::write_risk(
                    tool_request_args
                        .get("shell_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    tool_request_args
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    tool_request_args
                        .get("submit")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true),
                    self.workspace_dir.as_deref(),
                )
                .await
            }
            _ => None,
        };
        // The risk level of this call, before anything decides what to do with
        // it: the shell's classification, and where a file write lands (P3).
        let writes_outside_the_project = crate::tools::guardrails::writes_outside_workspace(
            tool_type,
            &tool_request_args,
            &guard_ctx,
        );
        let level = match &shell_level {
            Some(level) => Some(level.clone()),
            // One question, asked in one place: `file_write_risk` is also what
            // the permission matrix asks, so the two can never disagree about
            // which tools get a level.
            None => crate::tools::guardrails::file_write_risk(
                tool_type,
                &tool_request_args,
                &guard_ctx,
            ),
        };
        // Lote 75, tarea 4, and lote 87 — a child never asks the person, and
        // what it may do with nobody's permission is decided in one place
        // (`subagent_policy`): the list it may run, the reviewer its coordinator
        // inherited for anything off that list, and a refusal with a reason for
        // the fixed ones. No profile, rule or parent mode routes around it, and
        // the coordinator is told.
        //
        // The review happens HERE and not in the mode matrix below: a child runs
        // at the ceiling (`auto`), so the matrix would answer `Review` and ask
        // the person's three questions. A child's action is measured against its
        // brief, one question, and a reviewer that cannot answer fails closed on
        // the child.
        let mut judged_by_the_reviewer = false;
        // Lote 168 — filled only when the `auto` reviewer blocked and a person
        // is there to answer: the card's sentence and the reason a «no» gives
        // the model.
        let mut review_note: Option<String> = None;
        let mut review_refusal: Option<String> = None;
        // Encargo 270 (3) — set when the question exists because the decision
        // model did not answer: the card says that and drops the level's
        // danger warning, which would blame the action for the reviewer's
        // silence.
        let mut reviewer_silent = false;
        if self.is_subagent {
            // The person's own `allow` rules vouch for a child too (lote 87,
            // tarea 3): a connector is not on the child's list, so a rule that
            // lets their own turn call it is the only thing that lets a child
            // call it as well.
            let allowed_by_person = matches!(
                rule_verdict,
                blazer_common::permission_rules::RuleVerdict::Allow(_)
            );
            // Two doors are older than the reviewer and neither is its
            // business: an `ask` rule of the person's (they said they want to be
            // asked, so the child is refused and the coordinator told, never
            // quietly reviewed) and a connector whose card always asks. The
            // fixed door below refuses both with `NeedsThePerson`.
            let the_person_speaks_first = matches!(
                rule_verdict,
                blazer_common::permission_rules::RuleVerdict::Ask(_)
            ) || mcp_kind == super::McpCallKind::AlwaysAsk;
            match super::subagent_policy::verdict(
                tool_type,
                level.as_ref(),
                writes_outside_the_project,
                self.parent_permission_mode.as_ref(),
                allowed_by_person,
            ) {
                super::subagent_policy::Verdict::Pass => {}
                super::subagent_policy::Verdict::Review if !the_person_speaks_first => {
                    match self.review_within_the_brief(name, &tool_request_args).await {
                        crate::reviewer::ReviewOutcome::Allow { origin } => {
                            approval_origin = origin;
                            judged_by_the_reviewer = true;
                        }
                        crate::reviewer::ReviewOutcome::Block { reason, .. } => {
                            // Not run, and said so: the child gets the
                            // reviewer's words as the tool's result, so it can
                            // find a way that stays inside its brief.
                            self.report_refusal_to_coordinator(
                                name,
                                arguments,
                                &super::subagent_policy::Refusal::ReviewerUnavailable,
                            );
                            return ToolGate::refused_with_detail(format!("Error: {reason}"));
                        }
                        crate::reviewer::ReviewOutcome::AskPerson { .. } => {
                            // Only reached when the reviewer is absent, failed,
                            // or escalated after too many blocks. A child has
                            // nobody to escalate to: refused, on the child.
                            let refusal = super::subagent_policy::Refusal::ReviewerUnavailable;
                            self.report_refusal_to_coordinator(name, arguments, &refusal);
                            return ToolGate::refused(refusal.reason().to_string());
                        }
                    }
                }
                super::subagent_policy::Verdict::Review => {}
                super::subagent_policy::Verdict::Refuse(refusal) => {
                    self.report_refusal_to_coordinator(name, arguments, &refusal);
                    return ToolGate::refused(refusal.reason().to_string());
                }
            }
        }
        let risk_decision = if judged_by_the_reviewer {
            // The reviewer spoke for this call: the matrix does not get a second
            // say, or a child's allowed action would come back as a person's
            // question.
            Some(crate::tools::Decision::Pass)
        } else {
            level.as_ref().map(|level| {
                // §5.6 — `auto` with no reviewer asks what it cannot have
                // reviewed, the row `edit` has for that level.
                if self.action_reviewer.is_some() {
                    crate::tools::decision_for(level.clone(), &self.permission_mode)
                } else {
                    crate::tools::decision_without_a_reviewer(
                        level.clone(),
                        &self.permission_mode,
                    )
                }
            })
        };
        // P4 — the `auto`-mode reviewer. The matrix answered `Decision::Review`
        // for a High action in `auto`; here it becomes `Pass` when the reviewer
        // allowed it, `Ask` (escalated after too many blocks, or the reviewer
        // failed closed), or the call stops here and the model receives the
        // block reason as the tool's result. A host with no reviewer never gets
        // here: `decision_without_a_reviewer` already answered `Ask` for that
        // cell (§5.6). The person's own rules speak first: an allow vouches for
        // the action, an ask goes straight to them — the reviewer only judges
        // what nobody has ruled on.
        let risk_decision = match risk_decision {
            // The person is about to read this very command: the reviewer has
            // nothing to add, and its «no» would hide the question.
            Some(crate::tools::Decision::Review) if asks_to_leave => {
                Some(crate::tools::Decision::Ask)
            }
            // They already said «always» to it, outside the jail and all. A
            // `Critical` still asks below, and a child's reviewer had its say.
            Some(crate::tools::Decision::Review | crate::tools::Decision::Ask)
                if jail_exit == ExitState::Remembered
                    && level != Some(crate::tools::RiskLevel::Critical)
                    && !self.is_subagent
                    && !matches!(
                        rule_verdict,
                        blazer_common::permission_rules::RuleVerdict::Ask(_)
                    ) =>
            {
                approval_origin = "approved_by_user:always_outside_jail".to_string();
                Some(crate::tools::Decision::Pass)
            }
            Some(crate::tools::Decision::Review) => match &rule_verdict {
                blazer_common::permission_rules::RuleVerdict::Allow(rule) => {
                    approval_origin = format!("autoapproved_by_rule:{rule}");
                    Some(crate::tools::Decision::Pass)
                }
                blazer_common::permission_rules::RuleVerdict::Ask(_) => {
                    Some(crate::tools::Decision::Ask)
                }
                _ => match self.auto_review(name, &tool_request_args).await {
                    crate::reviewer::ReviewOutcome::Allow { origin } => {
                        approval_origin = origin;
                        Some(crate::tools::Decision::Pass)
                    }
                    crate::reviewer::ReviewOutcome::Block { reason, note } => {
                        // Lote 168 — with somebody in front, the reviewer's
                        // block is not a wall: the normal card asks, carrying
                        // the reviewer's own sentence, and a «no» answers the
                        // model with the reason the block would have given it.
                        // Everywhere else (a child, a job, a headless run) the
                        // block stays what it was: the call never runs and the
                        // reason is the tool's result.
                        if self.can_ask_the_person() {
                            approval_origin = "pending_user_approval".to_string();
                            review_note = Some(note);
                            review_refusal = Some(format!("Error: {reason}"));
                            Some(crate::tools::Decision::Ask)
                        } else {
                            return ToolGate::refused_with_detail(format!("Error: {reason}"));
                        }
                    }
                    crate::reviewer::ReviewOutcome::AskPerson { cause } => {
                        // A child has nobody to escalate to: a reviewer that does
                        // not answer fails closed on the CHILD, with a reason it
                        // can act on, never on the person.
                        if self.is_subagent {
                            let refusal = super::subagent_policy::Refusal::ReviewerUnavailable;
                            self.report_refusal_to_coordinator(name, arguments, &refusal);
                            return ToolGate::refused(refusal.reason().to_string());
                        }
                        if cause == crate::reviewer::AskPersonCause::ReviewerSilent {
                            // The question exists because the decision model did
                            // not answer, not because the action is dangerous:
                            // the card says that (encargo 270, 3).
                            reviewer_silent = true;
                            review_note = Some(crate::reviewer::reviewer_silent_note());
                        }
                        Some(crate::tools::Decision::Ask)
                    }
                },
            },
            other => other,
        };
        // Lote 232 — the card's sentence is this order's when a rule has words
        // of its own for it (inline code, a program started from elsewhere), and
        // the level's generic text otherwise. When the question exists because
        // the decision model stayed silent, the level's danger warning would
        // blame the action for the reviewer's silence: the note says why
        // instead (encargo 270, 3). `Critical` keeps its warning: that one is
        // about the command itself, whoever ends up deciding.
        let risk_warning = if reviewer_silent
            && level != Some(crate::tools::RiskLevel::Critical)
        {
            None
        } else {
            match &level {
                Some(level) => crate::tools::risk_warning_for(
                    level.clone(),
                    shell_text(tool_type, &tool_request_args),
                ),
                None => None,
            }
        };
        let critical_shell = shell_level == Some(crate::tools::RiskLevel::Critical);
        // Decision of 13-12 (tanda A5): an env_request only asks when there is
        // something to ask. Without a jail every variable is already in the
        // environment; a door (`SSH_AUTH_SOCK`, the screen) never passes, not
        // even asked; a name already granted or one the jail itself sets needs
        // no new yes; an unset variable has nothing to pass in. Each of those
        // answers for itself — the tool's result is the explanation — and only
        // a real variable the person has not said yes to earns the card.
        let env_request_can_ask = !matches!(tool_type, ToolType::EnvRequest)
            || self.tool_executor.env_request_state_of(
                tool_request_args
                    .get("name")
                    .and_then(|value| value.as_str())
                    .unwrap_or(""),
            ) == crate::tools::env_request::EnvRequestState::Ask;
        // Layer 2 of the design's order (permission_matrix_tests::person_outcome
        // reads it BEFORE the mode × level matrix): the fixed always-ask list
        // wins over a level the mode passes. Without this, a call that carries
        // a level — a paid generation always writes a file, so it always carries
        // one — ran in `auto` and YOLO with no card and no wait (lote 247, live
        // 2026-12-18: a web-chat `generate_image` reached fal unapproved).
        let fixed_ask =
            (super::always_requires_approval(tool_type) && env_request_can_ask) || asks_to_leave;
        if let ExitState::Ask { reason, .. } = &jail_exit {
            approval_origin = "pending_user_approval".to_string();
            review_note = Some(jail_exit::card_note(reason));
        }
        let by_mode = if fixed_ask {
            true
        } else {
            risk_decision
                .map(|decision| decision != crate::tools::Decision::Pass)
                .unwrap_or_else(|| {
                    env_request_can_ask
                        && !self.allows_tool_without_host_approval_with(tool_type, mcp_kind)
                })
        };
        let mcp_always_asks = mcp_kind == super::McpCallKind::AlwaysAsk;
        let requires_approval = super::approval_with_rules(
            by_mode,
            &rule_verdict,
            fixed_ask || critical_shell || mcp_always_asks,
        ) || doom_loop_detected;
        let rule_asks = matches!(
            rule_verdict,
            blazer_common::permission_rules::RuleVerdict::Ask(_)
        );
        if !requires_approval && !doom_loop_detected {
            if let blazer_common::permission_rules::RuleVerdict::Allow(rule) = &rule_verdict {
                if by_mode {
                    approval_origin = format!("autoapproved_by_rule:{rule}");
                }
            }
        }

        // A subagent has nobody to ask: its approvals used to be auto-granted,
        // which let critical bash and always-ask tools through unseen. Anything
        // that genuinely needs a human is refused and sent back to the parent
        // instead.
        let needs_human = super::always_requires_approval(tool_type)
            || mcp_always_asks
            || risk_decision.is_some_and(|decision| decision != crate::tools::Decision::Pass)
                && !matches!(
                    rule_verdict,
                    blazer_common::permission_rules::RuleVerdict::Allow(_)
                )
            || rule_asks;
        if self.is_subagent && needs_human {
            // The same door as the fixed list: one sentence and one notice. A
            // `Review` (the matrix's answer for `High`), a rule that asks, or a
            // tool that always asks all mean a person's yes, and a child has
            // nobody to ask.
            let refusal = super::subagent_policy::Refusal::NeedsThePerson;
            self.report_refusal_to_coordinator(name, arguments, &refusal);
            return ToolGate::refused(refusal.reason().to_string());
        }

        ToolGate {
            tool_request_args,
            requires_approval,
            approval_origin,
            risk_warning,
            refusal: None,
            review_note,
            review_refusal,
            jail_exit,
        }
    }

    /// Give the executor the pass for a command that may leave the jail: the
    /// person said yes to this one, or «always» some other day.
    ///
    /// `payload` is what came with the yes; with `remember_outside_jail` the
    /// command is written down too. A yes nobody gave (`explicit_yes` false)
    /// gives no pass, and the command runs inside.
    pub(crate) async fn open_the_jail_door(
        &mut self,
        exit: &ExitState,
        arguments: &serde_json::Value,
        explicit_yes: bool,
        payload: Option<&serde_json::Value>,
    ) {
        let command = arguments
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        match exit {
            ExitState::Nothing => {}
            ExitState::Remembered => self.tool_executor.grant_jail_exit(command),
            ExitState::Ask { rule, .. } if explicit_yes => {
                self.tool_executor.grant_jail_exit(command);
                let always = payload
                    .and_then(|payload| payload.get(jail_exit::REMEMBER_KEY))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !always {
                    return;
                }
                let path = jail_exit::rules_path();
                let text = match jail_exit::remember(&path, rule) {
                    Ok(()) => format!(
                        "En este proyecto, `{}` saldrá de la jaula sin preguntar. Se quita en {}. \
                         / In this project it will leave the jail without asking.",
                        rule.label(),
                        path.display()
                    ),
                    Err(error) => format!(
                        "Sale esta vez, pero no se pudo guardar el «siempre»: {error:#}. / It \
                         leaves this once, but «always» could not be saved."
                    ),
                };
                let _ = self
                    .event_tx
                    .send(crate::protocol::AgentMessage::SkillNotice { text })
                    .await;
            }
            ExitState::Ask { .. } => {}
        }
    }
}

/// The text of the shell line a call runs, for the sentence a card shows:
/// `command` for the two shell tools, `text` for the supershell's keystrokes.
///
/// The same two fields [`shell_risk_level`] reads, named once: a warning built
/// from a second guess at where the line lives would be about another call.
fn shell_text<'a>(tool_type: &ToolType, args: &'a serde_json::Value) -> Option<&'a str> {
    match tool_type {
        ToolType::Bash | ToolType::WorkspaceExec => args.get("command").and_then(|v| v.as_str()),
        ToolType::SuperShellWrite => args.get("text").and_then(|v| v.as_str()),
        _ => None,
    }
}

/// The risk level of a shell line, read from the command and where it runs.
///
/// The tools whose text is a command line are all graded here (lote 114, §5.3),
/// never in a second list that could drift from the first. `runs_in_the_jail`
/// is the executor's own question — whether the server's runner contains this
/// shell — and it is what makes a contained shell keep no level at all: the
/// jail is the containment.
pub(crate) fn shell_risk_level(
    tool_type: &ToolType,
    args: &serde_json::Value,
    workspace_dir: Option<&std::path::Path>,
    runs_in_the_jail: bool,
) -> Option<crate::tools::RiskLevel> {
    let cwd_arg = args
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(std::path::PathBuf::from);
    match tool_type {
        // A shell the runner's jail contains keeps no level: the jail is the
        // containment, which is why the web chat's `workspace_exec` approves on
        // purpose — and a coder job's `bash` runs in that same jail (lote 166),
        // so it is the same answer. The guardrails above are asked first and
        // still refuse the line that would lose work.
        ToolType::Bash | ToolType::WorkspaceExec if runs_in_the_jail => None,
        ToolType::Bash => Some(crate::tools::classify_bash_command_in(
            args.get("command").and_then(|v| v.as_str()).unwrap_or(""),
            workspace_dir,
            cwd_arg.as_deref(),
        )),
        ToolType::WorkspaceExec => {
            // `cwd` here is relative to the workspace root.
            let cwd = cwd_arg.as_deref().map(|cwd| match workspace_dir {
                Some(root) if cwd.is_relative() => root.join(cwd),
                _ => cwd.to_path_buf(),
            });
            Some(crate::tools::classify_bash_command_in(
                args.get("command").and_then(|v| v.as_str()).unwrap_or(""),
                workspace_dir,
                cwd.as_deref(),
            ))
        }
        _ => None,
    }
}
