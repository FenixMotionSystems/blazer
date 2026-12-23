//! `run_script`: the code-mode tool, wired to the agent.
//!
//! The engine is `crate::tools::script`. What lives here is the other half of
//! the contract the design fixes (`intern/diseno/2026-12-08-code-mode.md`):
//! every call a script makes goes through the same gate as a call the model
//! makes (`super::gate`), so the jail, the person's rules, the `auto`
//! classifier and the permission question are the ones in force at that
//! instant, with the values of that instant. A refused or failed call comes
//! back to the script as a rejected promise the snippet sees as an `Error`.
//!
//! On screen the calls are what they are: each one is announced as a normal
//! tool request (its own row, its own question, its own completed line), and
//! the script itself is a row that shows how much code it was, never the code.

use super::*;
use crate::tools::script::{self, Limits, ScriptRequest};

impl Agent {
    /// Run one `run_script` call: the engine, and the calls it makes answered
    /// one at a time until it stops.
    pub(crate) async fn run_script_tool(
        &mut self,
        tool_id: &str,
        args: &serde_json::Value,
    ) -> String {
        let Some(code) = args.get("code").and_then(|code| code.as_str()) else {
            return "Error: run_script takes `code`, a string of JavaScript.".to_string();
        };
        if code.trim().is_empty() {
            return "Error: run_script was called with empty code.".to_string();
        }
        // The switch, checked where the work would start: a text-mode model can
        // write the name of a tool nobody offered it, and a script that runs
        // anyway is the one thing this door exists to prevent.
        if !self.prompt_tools.contains(&ToolType::RunScript) {
            return "Error: code mode is off in this session, so `run_script` does nothing. \
                    The person turns it on with /tools script (or /script)."
                .to_string();
        }
        // The tool's own catalog is the list: installing a function the session
        // does not offer would only give the snippet a call that is refused
        // later, one line further from the mistake.
        let tools: Vec<String> = self
            .prompt_tools
            .iter()
            .filter(|tool| tool.can_run_inside_a_script())
            .map(|tool| tool.name().to_string())
            .collect();

        let limits = Limits::default();
        // The script's own clock. A call the script waits on, such as an MCP
        // call that never answers, ends when this does.
        let deadline = tokio::time::Instant::now() + limits.timeout;
        let (task, mut calls) = script::start(
            code.to_string(),
            tools,
            limits,
            // The call's own token: Esc cancels this one, and the script's
            // thread — and every call it makes — has to end with the turn
            // (lote 179).
            self.current_tool_cancel.clone().unwrap_or_default(),
        );
        let mut task = task;
        let mut answered = 0usize;
        let stop = self.current_tool_cancel.clone().unwrap_or_default();
        let mut watch = self.watch_the_host();
        let outcome = loop {
            tokio::select! {
                biased;
                _ = stop.cancelled() => {
                    // The engine was told too (it holds the token), so its
                    // thread ends at the next statement; it is dropped rather
                    // than waited for, and the calls it still has queued are
                    // nobody's to answer.
                    drop(task);
                    calls.close();
                    break script::Outcome {
                        error: Some("the script was stopped with the turn".to_string()),
                        ..script::Outcome::default()
                    };
                }
                finished = &mut task => {
                    break match finished {
                        Ok(outcome) => outcome,
                        Err(error) => script::Outcome {
                            error: Some(format!("the script engine stopped: {error}")),
                            ..script::Outcome::default()
                        },
                    };
                }
                Some(call) = calls.recv() => {
                    answered += 1;
                    let answer = self
                        .answer_script_call(
                            tool_id,
                            &format!("{tool_id}-{answered}"),
                            &call,
                            deadline,
                            &mut watch,
                        )
                        .await;
                    call.answer(answer);
                }
            }
        };
        self.stop_watching_the_host(&mut watch).await;
        // Stop listening: the engine is done, and anything it still has queued
        // is a call that will never run.
        calls.close();
        outcome.render()
    }

    /// Listen for Esc and a steer while the script works, as the loop does for
    /// any other tool. `None` when there is no host to hear.
    fn watch_the_host(&mut self) -> Option<super::ToolHostWatch> {
        let tool = self.current_tool_cancel.clone().unwrap_or_default();
        let host_rx = self.host_rx.take()?;
        Some(super::spawn_tool_host_watch(
            host_rx,
            self.cancel.clone(),
            self.turn_token.clone(),
            tool,
        ))
    }

    /// Take the host's channel back. A question needs it: with the watch still
    /// holding it there was nobody to ask, and every card a script raised was
    /// approved in silence before the person could answer.
    async fn stop_watching_the_host(&mut self, watch: &mut Option<super::ToolHostWatch>) {
        if let Some(watch) = watch.take() {
            let (host_rx, received) = watch.finish().await;
            self.host_rx = host_rx;
            self.apply_host_messages_from_tool(received);
        }
    }

    /// One call from a script, through the gate, the question and the executor.
    ///
    /// `script_tool_id` is the `run_script` call this one belongs to, and it
    /// rides along in every row and every completion: those rows are the
    /// script's work, not steps of the model's turn.
    async fn answer_script_call(
        &mut self,
        script_tool_id: &str,
        tool_id: &str,
        call: &ScriptRequest,
        deadline: tokio::time::Instant,
        watch: &mut Option<super::ToolHostWatch>,
    ) -> Result<String, String> {
        // The second door over the names (the first is what the engine
        // installs): `__blazer_call` is reachable from a snippet.
        let Some(tool) = script::callable_tool(&call.name) else {
            return Err(format!(
                "`{}` is not available inside a script. Call it from your own turn instead.",
                call.name
            ));
        };
        if !self.prompt_tools.contains(&tool) {
            return Err(format!(
                "`{}` is not one of the tools this session offers.",
                call.name
            ));
        }

        let gate = self
            .gate_tool_call(&tool, &call.name, &call.arguments, false)
            .await;
        if let Some(refusal) = &gate.refusal {
            // The same row the model's refused call leaves: a guardrail as a
            // finished failure, a policy as "not run". A script's refusal that
            // nobody saw would be a call that vanished.
            gate.announce_refusal(
                &self.event_tx,
                tool_id,
                Some(script_tool_id),
                &call.name,
                &call.arguments,
            )
            .await;
            return Err(refusal
                .record
                .strip_prefix("Error: ")
                .unwrap_or(&refusal.record)
                .to_string());
        }

        // The person's hooks see a script's call the same as the model's, so a
        // hook that blocks a tool blocks it here too — with the same row: a
        // failed call, never a request a client would run.
        for hook in &self.hooks {
            if let Ok(result) = hook.pre_tool_use(crate::hooks::HookToolContext {
                name: &call.name,
                args: &call.arguments,
            }) {
                if let Some(reason) = result.blocked {
                    let _ = self
                        .event_tx
                        .send(AgentMessage::ToolCompleted {
                            tool_id: tool_id.to_string(),
                            result: ToolResult {
                                success: false,
                                output: String::new(),
                                error: Some(reason.clone()),
                            },
                            parent_tool_id: Some(script_tool_id.to_string()),
                        })
                        .await;
                    return Err(format!("Blocked by hook: {reason}"));
                }
            }
        }

        // Before the card goes out, so an answer that comes back at once finds
        // somebody listening for it.
        if gate.requires_approval {
            self.stop_watching_the_host(watch).await;
        }

        // The row, and the question when there is one. The arguments shown are
        // the call's own, so the person reads the `bash` line or the path, not
        // the script it came from.
        let _ = self
            .event_tx
            .send(AgentMessage::ToolRequest {
                tool_id: tool_id.to_string(),
                tool_name: call.name.clone(),
                args: gate.tool_request_args.clone(),
                requires_approval: gate.requires_approval,
                risk_warning: gate.risk_warning.clone(),
                preview: None,
                review_note: gate.review_note.clone(),
            })
            .await;
        let mut explicit_yes = false;
        let mut yes_payload = None;
        if gate.requires_approval {
            let decision = self
                .wait_for_tool_approval(tool_id, &call.name, false)
                .await;
            *watch = self.watch_the_host();
            match decision {
                Ok(ToolApprovalDecision::Approved) => explicit_yes = true,
                Ok(ToolApprovalDecision::ApprovedWithPayload { payload }) => {
                    explicit_yes = true;
                    yes_payload = Some(payload);
                }
                // Nobody answered — a silent default. Ordinary calls still run,
                // as they always did; a paid generation does not (lote 247): it
                // leaves only on an explicit yes from the person.
                Ok(ToolApprovalDecision::ApprovedSilently) => {
                    if super::run_loop::generation_kind(&tool).is_some() {
                        let reason = "No se ejecutó: generar cuesta dinero y esta llamada no \
                                      trae el sí explícito de la persona. / Not run: a paid \
                                      generation needs the person's explicit yes, and nobody \
                                      answered."
                            .to_string();
                        self.announce_script_call(
                            script_tool_id,
                            tool_id,
                            &call.name,
                            &Err(reason.clone()),
                        )
                        .await;
                        return Err(reason);
                    }
                }
                Ok(ToolApprovalDecision::ApprovedWithResult {
                    result, is_error, ..
                }) => {
                    let outcome = if is_error { Err(result) } else { Ok(result) };
                    self.announce_script_call(script_tool_id, tool_id, &call.name, &outcome)
                        .await;
                    return outcome;
                }
                Ok(ToolApprovalDecision::Rejected { reason: person_reason }) => {
                    // Lote 168 — when the card was the reviewer's block, a «no»
                    // answers with the reviewer's own words. Lote 226 — a «no»
                    // with the person's own reason answers with that reason,
                    // inside the call's result.
                    let reason = gate.review_refusal.clone().unwrap_or_else(|| {
                        match person_reason.filter(|reason| !reason.trim().is_empty()) {
                            Some(reason) => {
                                format!("Rejected by the person: {}", reason.trim())
                            }
                            None => "the person rejected this call".to_string(),
                        }
                    });
                    self.announce_script_call(script_tool_id, tool_id, &call.name, &Err(reason.clone()))
                        .await;
                    return Err(reason);
                }
                // The person stopped the turn while this call waited for
                // permission. The call did not run; the loop above closes the
                // turn with the line that says who stopped it (21.2).
                Ok(ToolApprovalDecision::Stopped) => {
                    // And the script with it: its next line is not wanted.
                    if let Some(tool) = &self.current_tool_cancel {
                        tool.cancel();
                    }
                    let reason = "Not run: the turn was stopped while this call was waiting \
                                  for permission."
                        .to_string();
                    self.announce_script_call(
                        script_tool_id,
                        tool_id,
                        &call.name,
                        &Err(reason.clone()),
                    )
                    .await;
                    return Err(reason);
                }
                Err(error) => return Err(format!("the call was not approved: {error}")),
            }
        }

        // The same door as the loop's: a pass only on a yes somebody gave.
        self.open_the_jail_door(
            &gate.jail_exit,
            &call.arguments,
            explicit_yes,
            yes_payload.as_ref(),
        )
        .await;
        // The mode decides the jail, and the person may have changed it while
        // the card waited: stamped here as the loop does for its own calls.
        self.tool_executor
            .set_permission_mode(self.permission_mode.clone());

        // The call's own token, not the turn's: Esc, a steer and a pause all
        // cancel this one, and a command a script started is a command the
        // person stopped when they stopped the turn (lote 179).
        let cancel = self.current_tool_cancel.clone().unwrap_or_default();
        // `mcp_call` is not the executor's: the loop answers it, and so does a
        // script, with the executor of the session (the executor refuses it).
        let answer = if tool == ToolType::McpCall {
            self.call_mcp_for_script(&call.arguments, &cancel, deadline)
                .await
        } else {
            match self
                .tool_executor
                .execute_with_cancel(tool.clone(), call.arguments.clone(), Some(cancel))
                .await
            {
                Ok(result) if result.success => Ok(result.output),
                Ok(result) => Err(result
                    .error
                    .filter(|error| !error.trim().is_empty())
                    .unwrap_or(result.output)),
                Err(error) => Err(format!("{error}")),
            }
        };
        // A result that reaches the script is the same text a call from the
        // model would have read, cut by the same ceiling: a script is a chain
        // of calls, not a way around the 4 KB a result is worth.
        let answer = match answer {
            Ok(text) => Ok(crate::tools::result_cap::cap_for_history(&text).await),
            Err(text) => Err(text),
        };
        self.announce_script_call(script_tool_id, tool_id, &call.name, &answer)
            .await;
        answer
    }

    /// An `mcp_call` from a script, answered as the loop answers it: the server
    /// and the tool it names, through the session's MCP executor. The loop
    /// hands a slow call to the background and returns a notice; a script must
    /// wait for the answer, so it uses `await_mcp_call`, which ends at the
    /// script's own time or with Esc.
    async fn call_mcp_for_script(
        &self,
        arguments: &serde_json::Value,
        cancel: &tokio_util::sync::CancellationToken,
        deadline: tokio::time::Instant,
    ) -> Result<String, String> {
        let Some(mcp) = &self.mcp_executor else {
            return Err("MCP is not configured for this agent run.".to_string());
        };
        let resolved = self.resolve_mcp_call(arguments)?;
        let text = crate::tools::mcp_job::await_mcp_call(
            mcp.clone(),
            resolved.server_name,
            resolved.tool_name,
            resolved.arguments,
            cancel,
            deadline,
        )
        .await?;
        // The loop's own test for a failed call, so the script and the model
        // read the same thing as a failure.
        if super::run_loop::tool_result_failed(false, &text) {
            Err(text)
        } else {
            Ok(text)
        }
    }

    /// The completed row of an inner call, so the person sees what ran and
    /// what came of it, exactly as for any other call.
    async fn announce_script_call(
        &self,
        script_tool_id: &str,
        tool_id: &str,
        name: &str,
        outcome: &Result<String, String>,
    ) {
        let (success, output, error) = match outcome {
            Ok(text) => (true, text.clone(), None),
            Err(text) => (false, String::new(), Some(text.clone())),
        };
        let _ = self
            .event_tx
            .send(AgentMessage::ToolCompleted {
                tool_id: tool_id.to_string(),
                result: ToolResult {
                    success,
                    output,
                    error,
                },
                parent_tool_id: Some(script_tool_id.to_string()),
            })
            .await;
        for hook in &self.hooks {
            let text = outcome.as_ref().map(String::as_str).unwrap_or("");
            let _ = hook.post_tool_use(name, success, text);
        }
    }
}

#[cfg(test)]
mod code_mode_tests {
    use super::*;
    use crate::agent::run_loop::native_loop_tests::{done, ScriptedProvider};
    use crate::test_support::blazer_home_guard;
    use blazer_common::llm::{NativeToolCall, StreamEvent};
    use std::sync::Arc;
    use tokio::sync::mpsc;

    /// The point of the whole door: a call made from inside a script is the
    /// SAME call. The project's deny rule refuses it, nothing is written, the
    /// script sees an `Error` carrying the rule's name, and the snippet keeps
    /// going — it is a failed promise, not a dead script.
    #[tokio::test]
    async fn a_call_from_a_script_is_refused_by_the_same_rule_as_one_from_the_model() {
        let _blazer_home = blazer_home_guard();
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::create_dir_all(dir.path().join(".blazer")).unwrap();
        std::fs::write(
            dir.path().join(".blazer").join("permissions.json"),
            r#"{"deny": ["write_file(secrets/**)"]}"#,
        )
        .unwrap();
        let target = dir.path().join("secrets").join("key.txt");

        let code = r#"
            const attempts = [];
            try {
              await write_file({ path: "secrets/key.txt", content: "x" });
              attempts.push("the write ran");
            } catch (error) {
              attempts.push(String(error));
            }
            ({ attempts });
        "#;
        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![
                StreamEvent::ToolCalls(vec![NativeToolCall {
                    id: "r1".into(),
                    name: "run_script".into(),
                    arguments: serde_json::json!({ "code": code }),
                }]),
                done(),
            ],
            vec![
                StreamEvent::Token {
                    content: "ok".into(),
                },
                done(),
            ],
        ]));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider.clone())
            .session_store_dir(dir.path().join("sessions"))
            .session_id("code-mode-deny".into())
            .workspace_dir(dir.path().to_path_buf())
            .permission_mode(PermissionMode::Yolo)
            .tool_mode(blazer_common::llm::ToolMode::Native)
            .session_tools(crate::tools::SessionTools {
                run_script: true,
                ..crate::tools::SessionTools::CLOSED
            })
            .build(event_tx)
            .expect("agent builds");

        agent
            .run_with_images("guarda la clave en un guion".to_string(), vec![])
            .await
            .expect("turn completes");

        assert!(!target.exists(), "a denied write must never happen");
        // What the model reads is the script's own answer: the returned object
        // with the failed call's `Error` inside it, and the rule that refused.
        let inputs = provider.inputs.lock().unwrap();
        let read_by_the_model = inputs
            .get(1)
            .expect("the script's result opens a second turn")
            .messages
            .iter()
            .map(|message| message.content.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            read_by_the_model.contains("[Tool: run_script]"),
            "the script is answered as a normal tool: {read_by_the_model}"
        );
        assert!(
            read_by_the_model.contains("write_file(secrets/**)"),
            "the model must read which rule refused the call: {read_by_the_model}"
        );
        assert!(
            !read_by_the_model.contains("the write ran"),
            "the snippet stops before the line after the refused call: {read_by_the_model}"
        );
        drop(inputs);

        // On screen: the script is one row like any other, and the call it made
        // is another — a finished, failed row, never a question.
        let mut script_row: Option<String> = None;
        let mut inner_rows: Vec<(String, bool)> = Vec::new();
        let mut asked_inner = false;
        while let Ok(msg) = event_rx.try_recv() {
            match msg {
                AgentMessage::ToolRequest {
                    tool_id, tool_name, ..
                } => {
                    if tool_name == "run_script" {
                        script_row = Some(tool_id);
                    } else if is_an_inner_row(script_row.as_deref(), &tool_id) {
                        asked_inner = true;
                    }
                }
                AgentMessage::ToolCompleted {
                    tool_id,
                    result,
                    parent_tool_id,
                } => {
                    // The completed row names the script it belongs to: the
                    // field, not the shape of the id, is what a surface reads.
                    if parent_tool_id.is_some()
                        && parent_tool_id.as_deref() == script_row.as_deref()
                    {
                        inner_rows.push((tool_id, result.success));
                    }
                }
                _ => {}
            }
        }
        assert!(
            script_row.is_some(),
            "the script itself is announced as a tool request"
        );
        assert!(
            inner_rows.iter().any(|(_, success)| !success),
            "the refused call is a finished failure on screen: {inner_rows:?}"
        );
        assert!(
            !asked_inner,
            "a denied call is never offered for approval, not even from a script"
        );
    }

    /// A script's calls carry the script's own id and a number after it.
    fn is_an_inner_row(script_row: Option<&str>, tool_id: &str) -> bool {
        script_row.is_some_and(|script| tool_id.starts_with(&format!("{script}-")))
    }

    /// Lote 261 — the path the encargo names, end to end, with the door open:
    /// `tool_search select:run_script` loads the schema, the NEXT request
    /// carries run_script's own definition, and the call that follows reaches
    /// `run_script_tool` and runs. The manifest is the TUI's own shape (every
    /// tool listed, the switches applied by the builder), the configuration
    /// the live failure ran in. With the door closed the catalog no longer
    /// announces the tool at all (local_capabilities' tests).
    #[tokio::test]
    async fn a_selected_run_script_rides_the_next_request_and_reaches_the_tool() {
        let _blazer_home = blazer_home_guard();
        let dir = tempfile::TempDir::new().unwrap();
        let available: Vec<_> = ToolType::all()
            .iter()
            .map(|tool| serde_json::json!({ "id": tool.name() }))
            .collect();
        let manifest = serde_json::json!({
            "runtime": { "surface": "tui", "workload": "coding" },
            "tools": { "available": available },
        })
        .to_string();
        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![
                StreamEvent::ToolCalls(vec![NativeToolCall {
                    id: "s1".into(),
                    name: "tool_search".into(),
                    arguments: serde_json::json!({ "query": "select:run_script" }),
                }]),
                done(),
            ],
            vec![
                StreamEvent::ToolCalls(vec![NativeToolCall {
                    id: "r1".into(),
                    name: "run_script".into(),
                    arguments: serde_json::json!({ "code": "({ ran: true })" }),
                }]),
                done(),
            ],
            vec![StreamEvent::Token {
                content: "ok".into(),
            }, done()],
        ]));
        let (event_tx, _event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider.clone())
            .session_store_dir(dir.path().join("sessions"))
            .session_id("code-mode-select".into())
            .workspace_dir(dir.path().to_path_buf())
            .host_capabilities_manifest(manifest)
            .permission_mode(PermissionMode::Yolo)
            .tool_mode(blazer_common::llm::ToolMode::Native)
            .session_tools(crate::tools::SessionTools {
                run_script: true,
                ..crate::tools::SessionTools::CLOSED
            })
            .build(event_tx)
            .expect("agent builds");

        agent
            .run_with_images("usa el modo código".to_string(), vec![])
            .await
            .expect("turn completes");

        let inputs = provider.inputs.lock().unwrap();
        assert!(inputs.len() >= 3, "three requests, got {}", inputs.len());
        // The request that follows the select: carries run_script's definition.
        let after_select = &inputs[1];
        assert!(
            after_select.tools.as_ref().is_some_and(|tools| {
                tools.iter().any(|tool| tool.name == "run_script")
            }),
            "the next request must carry run_script's definition"
        );
        // And the call reached run_script_tool: the script's answer comes back.
        let read_by_the_model = inputs[2]
            .messages
            .iter()
            .map(|message| message.content.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            read_by_the_model.contains("[Tool: run_script]"),
            "the script is answered as a normal tool: {read_by_the_model}"
        );
        assert!(
            read_by_the_model.contains("ran"),
            "the script actually ran inside run_script_tool: {read_by_the_model}"
        );
    }

    /// What an MCP executor does when a script calls it.
    #[derive(Clone, Copy)]
    enum FakeMcpBehaviour {
        Answers(&'static str),
        /// Answers, but only after this long: a slow call is still the answer.
        AnswersLater(std::time::Duration, &'static str),
        Fails,
        NeverAnswers,
    }

    /// An MCP executor that counts every call it receives. It asks for every
    /// call to be moved to the background after 50 ms, so a script that were
    /// handed that notice instead of the answer would read it.
    struct FakeMcp {
        behaviour: FakeMcpBehaviour,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl crate::agent::McpToolExecutor for FakeMcp {
        async fn call_mcp_tool(
            &self,
            _server: &str,
            _tool: &str,
            _arguments: serde_json::Value,
        ) -> anyhow::Result<String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match self.behaviour {
                FakeMcpBehaviour::Answers(text) => Ok(text.to_string()),
                FakeMcpBehaviour::AnswersLater(delay, text) => {
                    tokio::time::sleep(delay).await;
                    Ok(text.to_string())
                }
                FakeMcpBehaviour::Fails => Err(anyhow::anyhow!("the server is down")),
                FakeMcpBehaviour::NeverAnswers => {
                    std::future::pending::<()>().await;
                    unreachable!("a call that never answers")
                }
            }
        }

        fn live_mcp_tools(&self) -> Option<Vec<crate::tools::search::McpToolEntry>> {
            Some(vec![crate::tools::search::McpToolEntry {
                server_name: "kicad".into(),
                tool_name: "open_board".into(),
                description: "abre un tablero".into(),
                input_schema: serde_json::json!({ "type": "object" }),
                annotations: Default::default(),
            }])
        }

        fn foreground_limit(&self) -> Option<std::time::Duration> {
            Some(std::time::Duration::from_millis(50))
        }
    }

    /// What the person does while the script waits.
    enum Person {
        /// Nobody touches the host channel.
        Silent,
        /// Approves `run_script` and says no to the MCP call it makes.
        RejectsTheMcpCall,
        /// Presses Esc after this long.
        StopsAfter(std::time::Duration),
    }

    /// What one turn with a script that calls MCP left behind.
    struct McpScriptRun {
        /// What the model read back: the second request it received.
        read: String,
        /// How many calls the MCP executor received.
        calls: usize,
        /// Whether the person was asked about the MCP call.
        asked: bool,
    }

    /// One turn: the model runs `code` as a script, the script's answer goes
    /// back, and the model answers. `mcp` is `None` for a session with no MCP
    /// executor at all.
    async fn run_mcp_script(
        code: &str,
        mcp: Option<FakeMcpBehaviour>,
        mode: PermissionMode,
        project_rules: Option<&str>,
        person: Person,
    ) -> McpScriptRun {
        let _blazer_home = blazer_home_guard();
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::create_dir_all(dir.path().join(".blazer")).unwrap();
        if let Some(rules) = project_rules {
            std::fs::write(dir.path().join(".blazer").join("permissions.json"), rules).unwrap();
        }
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![
                StreamEvent::ToolCalls(vec![NativeToolCall {
                    id: "r1".into(),
                    name: "run_script".into(),
                    arguments: serde_json::json!({ "code": code }),
                }]),
                done(),
            ],
            vec![
                StreamEvent::Token {
                    content: "ok".into(),
                },
                done(),
            ],
        ]));
        let (host_tx, host_rx) = mpsc::unbounded_channel::<HostMessage>();
        let (event_tx, mut event_rx) = mpsc::channel(256);
        let mut builder = AgentBuilder::new()
            .main_provider(provider.clone())
            .session_store_dir(dir.path().join("sessions"))
            .session_id("code-mode-mcp".into())
            .workspace_dir(dir.path().to_path_buf())
            .permission_mode(mode)
            .tool_mode(blazer_common::llm::ToolMode::Native)
            .session_tools(crate::tools::SessionTools {
                run_script: true,
                ..crate::tools::SessionTools::CLOSED
            })
            // The tool the model is offered comes from the hint: without it the
            // MCP call is not in the script's catalog at all.
            .mcp_summary_hint("kicad: open_board".to_string())
            .host_message_receiver(host_rx);
        if let Some(behaviour) = mcp {
            builder = builder.mcp_executor(Arc::new(FakeMcp {
                behaviour,
                calls: calls.clone(),
            }));
        }
        let mut agent = builder.build(event_tx).expect("agent builds");

        let mut asked = false;
        let turn = agent.run_with_images("usa el guion".to_string(), vec![]);
        let person = async {
            match person {
                Person::Silent => {}
                Person::RejectsTheMcpCall => {
                    while let Some(message) = event_rx.recv().await {
                        if let AgentMessage::ToolRequest {
                            tool_id,
                            tool_name,
                            requires_approval: true,
                            ..
                        } = message
                        {
                            if tool_name == "run_script" {
                                let _ = host_tx.send(HostMessage::ApproveTool { tool_id });
                            } else if tool_name == "mcp_call" {
                                asked = true;
                                let _ = host_tx.send(HostMessage::RejectTool {
                                    tool_id,
                                    reason: None,
                                });
                                break;
                            }
                        }
                    }
                }
                Person::StopsAfter(delay) => {
                    tokio::time::sleep(delay).await;
                    let _ = host_tx.send(HostMessage::Cancel);
                }
            }
        };
        let (turn, ()) = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            async { tokio::join!(turn, person) },
        )
        .await
        .expect("the turn ends: a call that never answers does not hold it");
        turn.expect("the turn completes");

        let inputs = provider.inputs.lock().unwrap();
        let read = inputs
            .get(1)
            .map(|request| {
                request
                    .messages
                    .iter()
                    .map(|message| message.content.clone())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        McpScriptRun {
            read,
            calls: calls.load(std::sync::atomic::Ordering::SeqCst),
            asked,
        }
    }

    /// The script that every failure test runs: it catches what the call
    /// throws and keeps going, so "the script goes on" shows it did not die.
    const CATCH_THE_MCP_CALL: &str = r#"
        let outcome;
        try {
          const text = await mcp_call({ server_name: "kicad", tool_name: "open_board", arguments: {} });
          outcome = "answer: " + text;
        } catch (error) {
          outcome = "caught: " + String(error);
        }
        ({ outcome, after: "the script goes on" });
    "#;

    /// The point of the door: `mcp_call` from a script is answered by the
    /// executor and the script gets the text, not an error.
    #[tokio::test]
    async fn a_script_gets_the_text_an_mcp_call_answers() {
        let run = run_mcp_script(
            r#"
            const text = await mcp_call({ server_name: "kicad", tool_name: "open_board", arguments: {} });
            ({ got: text });
            "#,
            Some(FakeMcpBehaviour::Answers("tablero abierto: placa.kicad_pcb")),
            PermissionMode::Yolo,
            None,
            Person::Silent,
        )
        .await;
        assert_eq!(run.calls, 1, "the executor gets the call once");
        assert!(
            run.read.contains("tablero abierto: placa.kicad_pcb"),
            "the script reads the MCP's answer: {}",
            run.read
        );
    }

    /// A slow answer is the answer. The loop would move this call to the
    /// background after 50 ms and hand back a notice; a script must wait.
    #[tokio::test]
    async fn a_script_waits_for_a_slow_mcp_call_instead_of_a_background_notice() {
        let run = run_mcp_script(
            CATCH_THE_MCP_CALL,
            Some(FakeMcpBehaviour::AnswersLater(
                std::time::Duration::from_millis(400),
                "respuesta lenta",
            )),
            PermissionMode::Yolo,
            None,
            Person::Silent,
        )
        .await;
        assert!(
            run.read.contains("answer: respuesta lenta"),
            "the script reads the real answer: {}",
            run.read
        );
        assert!(
            !run.read.contains("moved to background"),
            "no background notice reaches the script: {}",
            run.read
        );
    }

    /// A failed MCP call is an `Error` the script can catch, not text that
    /// looks like a result.
    #[tokio::test]
    async fn a_failed_mcp_call_is_an_error_the_script_catches() {
        let run = run_mcp_script(
            CATCH_THE_MCP_CALL,
            Some(FakeMcpBehaviour::Fails),
            PermissionMode::Yolo,
            None,
            Person::Silent,
        )
        .await;
        assert_eq!(run.calls, 1);
        assert!(
            run.read.contains("caught: Error") && run.read.contains("the server is down"),
            "the failure reaches the script as an Error: {}",
            run.read
        );
        assert!(run.read.contains("the script goes on"), "{}", run.read);
    }

    /// A session with no MCP executor: the call is refused as an error the
    /// script can catch, and the script goes on.
    #[tokio::test]
    async fn an_mcp_call_with_no_mcp_configured_is_a_catchable_error() {
        let run = run_mcp_script(
            CATCH_THE_MCP_CALL,
            None,
            PermissionMode::Yolo,
            None,
            Person::Silent,
        )
        .await;
        assert_eq!(run.calls, 0);
        assert!(
            run.read.contains("MCP is not configured"),
            "the script learns MCP is not configured: {}",
            run.read
        );
        assert!(run.read.contains("the script goes on"), "{}", run.read);
    }

    /// The person's deny rule on that MCP call stops it at the gate: the
    /// executor is never reached.
    #[tokio::test]
    async fn a_project_deny_rule_on_an_mcp_call_keeps_it_from_the_executor() {
        let run = run_mcp_script(
            CATCH_THE_MCP_CALL,
            Some(FakeMcpBehaviour::Answers("no debería verse")),
            PermissionMode::Yolo,
            Some(r#"{"deny": ["mcp_call(kicad/open_board)"]}"#),
            Person::Silent,
        )
        .await;
        assert_eq!(run.calls, 0, "a denied MCP call never reaches the executor");
        assert!(
            run.read.contains("permission rule"),
            "the script reads which rule refused it: {}",
            run.read
        );
        assert!(!run.read.contains("no debería verse"), "{}", run.read);
    }

    /// In a mode that asks, the person's «no» keeps the call from the executor.
    #[tokio::test]
    async fn a_no_from_the_person_keeps_an_mcp_call_from_the_executor() {
        let run = run_mcp_script(
            CATCH_THE_MCP_CALL,
            Some(FakeMcpBehaviour::Answers("no debería verse")),
            PermissionMode::Default,
            None,
            Person::RejectsTheMcpCall,
        )
        .await;
        assert!(run.asked, "the mode asks, so the person was asked");
        assert_eq!(run.calls, 0, "a rejected MCP call never reaches the executor");
        assert!(
            run.read.contains("the person rejected this call"),
            "the script reads the person's no: {}",
            run.read
        );
        assert!(!run.read.contains("no debería verse"), "{}", run.read);
    }

    /// Esc cuts a call that never answers: the turn ends, and the executor was
    /// reached once, not forever.
    #[tokio::test]
    async fn esc_cuts_an_mcp_call_that_never_answers() {
        let run = run_mcp_script(
            CATCH_THE_MCP_CALL,
            Some(FakeMcpBehaviour::NeverAnswers),
            PermissionMode::Yolo,
            None,
            Person::StopsAfter(std::time::Duration::from_millis(300)),
        )
        .await;
        assert_eq!(run.calls, 1, "the call was made and then cut");
    }
}
