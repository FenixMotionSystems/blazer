//! One place that turns what the agent says into what a surface shows.
//!
//! `AgentMessage` is internal to the loop; `ServerMessage`
//! (`blazer-common/src/protocol.rs`) is what every surface understands. The
//! translation lived inside `blazer-server`'s turn loop, which meant only the
//! server could do it — and the TUI needs the same translation to forward a
//! session it owns to the web (remote control). Moving it here, next to
//! `AgentMessage` itself, is what lets both use one vocabulary: the web needs
//! no second format for a session running on somebody's PC.
//!
//! This module decides nothing about *where* a step goes or *whether* it is
//! sent; it only says what the step looks like on the wire.

use blazer_common::protocol::ServerMessage;
use blazer_common::tools::ToolType;

use crate::protocol::AgentMessage;

/// What the surface on the other end looks like, for the steps whose shape
/// depends on it.
pub struct WireContext<'a> {
    /// The session the steps belong to. Every frame carries it: the web routes
    /// by it before it looks at anything else.
    pub session_id: &'a str,
    /// The surface runs tools itself, so a call has to reach it as a request it
    /// can execute. A surface that does not run tools is only ever shown the
    /// outcome of a call that was refused.
    pub client_runs_tools: bool,
    /// Id the surface knows the question by, so its answer can be matched to
    /// it. `None` mints one, for surfaces that only show it.
    pub ask_id: Option<&'a str>,
    /// Options the surface decides instead of the agent's. The Deep Research
    /// plan gate reshapes a question's options into accept/reject; when it has
    /// nothing to say, the agent's own options travel.
    pub ask_options: Option<Vec<String>>,
}

/// True when the tool belongs to the server and its keys: a client that runs
/// tools must never be handed one, because the credentials are not there.
pub fn is_server_side_tool(name: &str) -> bool {
    ToolType::from_name(name).is_some_and(|tool| tool.is_server_side())
}

/// The steps one agent message becomes. Most are one; a call that was not run
/// and handed to a surface that does not execute tools is two (the row, and the
/// failure that closes it); messages a surface has no use for are none.
pub fn translate_agent_message(ctx: &WireContext<'_>, msg: AgentMessage) -> Vec<ServerMessage> {
    let sid = ctx.session_id.to_string();
    let one = match msg {
        AgentMessage::NewGeneration {
            discards_previous, ..
        } => ServerMessage::NewGeneration {
            session_id: sid,
            discards_previous,
        },
        AgentMessage::ResponseChunk(content) => ServerMessage::Chunk {
            content,
            session_id: sid,
        },
        AgentMessage::ThinkingChunk(content) => ServerMessage::Thinking {
            content,
            session_id: sid,
        },
        AgentMessage::CanvasPreview {
            title,
            canvas_type,
            content,
        } => ServerMessage::CanvasPreview {
            title,
            canvas_type,
            content,
            session_id: sid,
        },
        AgentMessage::ResponseComplete {
            tokens_used,
            duration_ms,
            estimated_context_tokens,
            max_context_tokens,
            compaction_trigger_tokens,
            last_input_tokens,
            last_output_tokens,
            // The estimate behind those two numbers never reaches the web: it
            // exists for the surface that learns a model's correction factor
            // from its own turns, and the browser does not measure tokens.
            estimated_prompt_tokens: _,
            // The web totals its own spend from these; the WebSocket shape has
            // no field for them, so they stop here rather than travelling
            // half-forwarded.
            turn_input_tokens: _,
            turn_output_tokens: _,
            turn_cached_input_tokens: _,
            turn_cache_write_input_tokens: _,
            finish_reason: _,
        } => {
            let tps = if duration_ms > 0 {
                tokens_used as f32 / (duration_ms as f32 / 1000.0)
            } else {
                0.0
            };
            ServerMessage::Done {
                tokens_used,
                duration_ms,
                tokens_per_sec: tps,
                estimated_context_tokens,
                max_context_tokens,
                compaction_trigger_tokens,
                last_input_tokens,
                last_output_tokens,
                session_id: sid,
            }
        }
        AgentMessage::ToolRequest {
            tool_id,
            tool_name,
            args,
            requires_approval,
            risk_warning,
            preview,
            // Lote 168 — the reviewer's sentence is for the card of a person
            // who is in front. A client on the other end of this wire never is:
            // the request it gets is a permission to run the tool, and nothing
            // there paints a question.
            review_note: _,
        } => ServerMessage::ToolRequest {
            id: tool_id,
            name: tool_name,
            args,
            requires_approval,
            risk_warning,
            preview,
            session_id: sid,
        },
        AgentMessage::ToolNotRun {
            tool_id,
            tool_name,
            args,
            reason,
        } => {
            if ctx.client_runs_tools {
                // An outcome, never a request: a request there is permission
                // to run it.
                return vec![ServerMessage::ToolNotRun {
                    id: tool_id,
                    name: tool_name,
                    args,
                    reason,
                    session_id: sid,
                }];
            }
            // Nothing on that side runs a tool it is sent, so the request is
            // only a row to show, followed by the failed result that closes it.
            return vec![
                ServerMessage::ToolRequest {
                    id: tool_id.clone(),
                    name: tool_name,
                    args,
                    requires_approval: false,
                    risk_warning: None,
                    preview: None,
                    session_id: ctx.session_id.to_string(),
                },
                ServerMessage::ToolResult {
                    id: tool_id,
                    output: String::new(),
                    session_id: sid,
                    success: false,
                    error: Some(reason),
                },
            ];
        }
        AgentMessage::TurnStopped { text } => ServerMessage::SkillNotice {
            text,
            session_id: sid,
        },
        // Typed, not a notice string: the browser says this in the language the
        // person is reading, and the TUI says it in its own (21.2).
        AgentMessage::StoppedWhileAwaitingApproval { tool_name } => {
            ServerMessage::StoppedWhileAwaitingApproval {
                session_id: sid,
                tool_name,
            }
        }
        AgentMessage::ToolCompleted {
            tool_id,
            result,
            parent_tool_id: _,
        } => ServerMessage::ToolResult {
            id: tool_id,
            output: result.output,
            session_id: sid,
            success: result.success,
            error: result.error,
        },
        AgentMessage::ToolProgress {
            tool_id,
            percent,
            message,
            tool_name,
        } => ServerMessage::ToolProgress {
            id: tool_id,
            percent,
            message,
            session_id: sid,
            tool_name,
        },
        AgentMessage::AskUserQuestion {
            question,
            options,
            allow_freeform,
            rich,
            position,
        } => ServerMessage::AskUserQuestion {
            session_id: sid,
            id: ctx
                .ask_id
                .map(str::to_string)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            question,
            options: ctx.ask_options.clone().unwrap_or(options),
            allow_freeform,
            rich,
            position,
        },
        AgentMessage::Error { message } => ServerMessage::Error {
            message,
            session_id: sid,
            code: None,
        },
        AgentMessage::SkillNotice { text } => ServerMessage::SkillNotice {
            text,
            session_id: sid,
        },
        AgentMessage::SkillProposal {
            id,
            name,
            description,
        } => ServerMessage::SkillProposal {
            session_id: sid,
            id,
            name,
            description,
        },
        AgentMessage::UserMessageDelivered { id } => ServerMessage::UserMessageDelivered {
            session_id: sid,
            id,
        },
        // On the wire it says only that the reply in progress is closed: who
        // follows a session from elsewhere reads the message itself in the
        // transcript, and a type an older server does not know would cost the
        // whole frame.
        AgentMessage::PeerMessageRead { .. } => ServerMessage::UserMessageDelivered {
            session_id: sid,
            id: None,
        },
        AgentMessage::PermissionModeChanged { mode, previous } => {
            ServerMessage::PermissionModeChanged {
                mode,
                previous,
                session_id: sid,
            }
        }
        AgentMessage::Compacting => ServerMessage::Compacting { session_id: sid },
        // The facts travel, not a sentence: the surface on the other end words
        // the notice in its own language (lote 260).
        AgentMessage::CompactionNotice { kind } => {
            use crate::protocol::CompactionNoticeKind;
            match kind {
                CompactionNoticeKind::TailCondensed {
                    stubbed_results,
                    chars_removed,
                } => ServerMessage::CompactionNotice {
                    session_id: sid,
                    kind: "tail_condensed".to_string(),
                    stubbed_results: Some(stubbed_results),
                    chars_removed: Some(chars_removed),
                    finish_reason: None,
                },
                CompactionNoticeKind::SummaryCut { finish_reason } => {
                    ServerMessage::CompactionNotice {
                        session_id: sid,
                        kind: "summary_cut".to_string(),
                        stubbed_results: None,
                        chars_removed: None,
                        finish_reason: Some(finish_reason),
                    }
                }
            }
        }
        AgentMessage::Compacted {
            messages_compacted,
            tokens_before,
            tokens_after,
            part,
            session_id: _,
            summary,
            report,
        } => ServerMessage::Compacted {
            messages_compacted,
            tokens_before,
            tokens_after,
            part,
            session_id: sid,
            summary,
            report: report.and_then(|r| serde_json::to_value(r).ok()),
        },
        _ => return Vec::new(),
    };
    vec![one]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ToolResult;
    use serde_json::{json, Value};

    fn frames(steps: Vec<ServerMessage>) -> Vec<Value> {
        steps
            .into_iter()
            .map(|step| serde_json::to_value(step).expect("a step always serialises"))
            .collect()
    }

    fn ctx<'a>(client_runs_tools: bool, ask_id: Option<&'a str>) -> WireContext<'a> {
        WireContext {
            session_id: "s1",
            client_runs_tools,
            ask_id,
            ask_options: None,
        }
    }

    /// The equivalence this move has to keep: the same list of agent messages
    /// comes out as exactly the frames the server used to write. The golden
    /// list is the server's old inline match, written out frame by frame.
    #[test]
    fn the_same_steps_come_out_as_the_server_used_to_send_them() {
        let messages = vec![
            AgentMessage::ResponseChunk("hola".into()),
            AgentMessage::ThinkingChunk("pienso".into()),
            AgentMessage::CanvasPreview {
                title: Some("T".into()),
                canvas_type: Some("html".into()),
                content: "<p>".into(),
            },
            AgentMessage::ToolRequest {
                tool_id: "t1".into(),
                tool_name: "ReadFile".into(),
                args: json!({ "path": "a" }),
                requires_approval: true,
                risk_warning: Some("ojo".into()),
                preview: None,
                review_note: None,
            },
            AgentMessage::ToolCompleted {
                tool_id: "t1".into(),
                result: ToolResult {
                    success: true,
                    output: "ok".into(),
                    error: None,
                },
                // A call the model made itself: the golden frame below is the
                // one a server from before this field wrote, and the two have
                // to stay equal.
                parent_tool_id: None,
            },
            // No name on purpose: the golden frame below is the one a server
            // from before this field wrote, and the two have to stay equal.
            AgentMessage::ToolProgress {
                tool_id: "t1".into(),
                percent: 40,
                message: "mitad".into(),
                tool_name: None,
            },
            AgentMessage::AskUserQuestion {
                question: "¿?".into(),
                options: vec!["a".into(), "b".into()],
                allow_freeform: false,
                rich: None,
                position: None,
            },
            AgentMessage::ResponseComplete {
                tokens_used: 100,
                duration_ms: 2000,
                estimated_context_tokens: 10,
                max_context_tokens: 20,
                compaction_trigger_tokens: 30,
                last_input_tokens: 5,
                last_output_tokens: 6,
                estimated_prompt_tokens: 0,
                turn_input_tokens: 7,
                turn_output_tokens: 8,
                turn_cached_input_tokens: None,
                turn_cache_write_input_tokens: None,
                finish_reason: Some("stop".into()),
            },
            AgentMessage::Error {
                message: "roto".into(),
            },
            AgentMessage::SkillNotice {
                text: "aviso".into(),
            },
            AgentMessage::SkillProposal {
                id: "p1".into(),
                name: "n".into(),
                description: "d".into(),
            },
            AgentMessage::UserMessageDelivered {
                id: Some("m1".into()),
            },
            AgentMessage::PeerMessageRead {
                kind: "peer:casa/diseño".into(),
                content: "hola".into(),
            },
            AgentMessage::PermissionModeChanged {
                mode: "plan".into(),
                previous: "default".into(),
            },
            AgentMessage::Compacting,
            AgentMessage::Compacted {
                messages_compacted: 3,
                tokens_before: 100,
                tokens_after: 10,
                part: 1,
                session_id: "s1".into(),
                summary: "resumen".into(),
                report: None,
            },
            AgentMessage::TurnStopped {
                text: "parado".into(),
            },
        ];

        let mut got = Vec::new();
        for message in messages {
            got.extend(frames(translate_agent_message(&ctx(false, Some("q-1")), message)));
        }

        let expected = vec![
            json!({ "type": "chunk", "content": "hola", "session_id": "s1" }),
            json!({ "type": "thinking", "content": "pienso", "session_id": "s1" }),
            json!({ "type": "canvas_preview", "title": "T", "canvas_type": "html",
                    "content": "<p>", "session_id": "s1" }),
            json!({ "type": "tool_request", "id": "t1", "name": "ReadFile",
                    "args": { "path": "a" }, "requires_approval": true,
                    "risk_warning": "ojo", "session_id": "s1" }),
            json!({ "type": "tool_result", "id": "t1", "output": "ok",
                    "session_id": "s1", "success": true, "error": null }),
            json!({ "type": "tool_progress", "id": "t1", "percent": 40,
                    "message": "mitad", "session_id": "s1" }),
            json!({ "type": "ask_user_question", "session_id": "s1", "id": "q-1",
                    "question": "¿?", "options": ["a", "b"], "allow_freeform": false }),
            json!({ "type": "done", "tokens_used": 100, "duration_ms": 2000,
                    "tokens_per_sec": 50.0, "estimated_context_tokens": 10,
                    "max_context_tokens": 20, "compaction_trigger_tokens": 30,
                    "last_input_tokens": 5, "last_output_tokens": 6,
                    "session_id": "s1" }),
            json!({ "type": "error", "message": "roto", "session_id": "s1" }),
            json!({ "type": "skill_notice", "text": "aviso", "session_id": "s1" }),
            json!({ "type": "skill_proposal", "session_id": "s1", "id": "p1",
                    "name": "n", "description": "d" }),
            json!({ "type": "user_message_delivered", "session_id": "s1", "id": "m1" }),
            json!({ "type": "user_message_delivered", "session_id": "s1" }),
            json!({ "type": "permission_mode_changed", "mode": "plan",
                    "previous": "default", "session_id": "s1" }),
            json!({ "type": "compacting", "session_id": "s1" }),
            json!({ "type": "compacted", "messages_compacted": 3, "tokens_before": 100,
                    "tokens_after": 10, "part": 1, "session_id": "s1",
                    "summary": "resumen" }),
            json!({ "type": "skill_notice", "text": "parado", "session_id": "s1" }),
        ];
        assert_eq!(got, expected);
    }

    /// Lote 260: a compaction notice crosses the wire as facts — which notice
    /// and its numbers — never as a sentence in one or two languages.
    #[test]
    fn a_compaction_notice_crosses_as_data() {
        let tail = frames(translate_agent_message(
            &ctx(false, None),
            AgentMessage::CompactionNotice {
                kind: crate::protocol::CompactionNoticeKind::TailCondensed {
                    stubbed_results: 30,
                    chars_removed: 12_000,
                },
            },
        ));
        assert_eq!(
            tail,
            vec![json!({ "type": "compaction_notice", "session_id": "s1",
                         "kind": "tail_condensed", "stubbed_results": 30,
                         "chars_removed": 12_000 })]
        );
        let cut = frames(translate_agent_message(
            &ctx(false, None),
            AgentMessage::CompactionNotice {
                kind: crate::protocol::CompactionNoticeKind::SummaryCut {
                    finish_reason: "length".to_string(),
                },
            },
        ));
        assert_eq!(
            cut,
            vec![json!({ "type": "compaction_notice", "session_id": "s1",
                         "kind": "summary_cut", "finish_reason": "length" })]
        );
    }

    /// And when the sender does know the name, it travels: that is the whole
    /// reason the field exists.
    #[test]
    fn a_tool_progress_carries_the_name_when_the_sender_knows_it() {
        let named = frames(translate_agent_message(
            &ctx(false, None),
            AgentMessage::ToolProgress {
                tool_id: "t1".into(),
                percent: 40,
                message: "mitad".into(),
                tool_name: Some("grep".into()),
            },
        ));
        assert_eq!(
            named,
            vec![json!({ "type": "tool_progress", "id": "t1", "percent": 40,
                         "message": "mitad", "session_id": "s1",
                         "tool_name": "grep" })]
        );
    }

    /// A call the turn refused is an outcome, not a request: a surface that
    /// runs tools gets the outcome alone. One that does not is shown the row
    /// and the failure that closes it, which is what the row would look like
    /// had the call run and failed.
    #[test]
    fn a_refused_call_is_a_request_only_for_a_surface_that_does_not_run_tools() {
        let refused = || AgentMessage::ToolNotRun {
            tool_id: "t9".into(),
            tool_name: "Bash".into(),
            args: json!({ "command": "rm -rf /" }),
            reason: "no".into(),
        };

        let running = frames(translate_agent_message(&ctx(true, None), refused()));
        assert_eq!(
            running,
            vec![json!({ "type": "tool_not_run", "id": "t9", "name": "Bash",
                         "args": { "command": "rm -rf /" }, "reason": "no",
                         "session_id": "s1" })]
        );

        let watching = frames(translate_agent_message(&ctx(false, None), refused()));
        assert_eq!(
            watching,
            vec![
                json!({ "type": "tool_request", "id": "t9", "name": "Bash",
                        "args": { "command": "rm -rf /" }, "requires_approval": false,
                        "session_id": "s1" }),
                json!({ "type": "tool_result", "id": "t9", "output": "",
                        "session_id": "s1", "success": false, "error": "no" }),
            ]
        );
    }

    /// The question of the multi-question form reaches the surface whole: its
    /// header, each option with its description and drawing, whether it takes
    /// several answers, and where it sits in the call. A surface that knows
    /// none of that keeps reading `question` and `options`, which are still
    /// there (decision 10.3).
    #[test]
    fn a_rich_question_travels_with_its_header_drawings_and_place() {
        let ask = blazer_common::ask::AskQuestion {
            header: "Diseño".into(),
            question: "¿Qué maqueta prefieres?".into(),
            options: vec![
                blazer_common::ask::AskOption {
                    label: "Una columna".into(),
                    description: Some("estrecha".into()),
                    preview: None,
                },
                blazer_common::ask::AskOption {
                    label: "Dos columnas".into(),
                    description: None,
                    preview: Some(blazer_common::ask::AskPreview {
                        kind: blazer_common::ask::AskPreviewKind::Text,
                        content: "┌────┬────┐".into(),
                    }),
                },
            ],
            multiple: false,
        };
        let step = translate_agent_message(
            &ctx(false, Some("q-3")),
            AgentMessage::AskUserQuestion {
                question: ask.question.clone(),
                options: ask.labels(),
                allow_freeform: true,
                rich: Some(ask),
                position: Some(blazer_common::ask::AskPosition { index: 1, total: 3 }),
            },
        )
        .remove(0);
        let json = serde_json::to_value(&step).expect("a step always serialises");
        assert_eq!(json["type"], "ask_user_question");
        assert_eq!(json["rich"]["header"], "Diseño");
        assert_eq!(json["rich"]["options"][0]["description"], "estrecha");
        assert_eq!(
            json["rich"]["options"][1]["preview"]["content"],
            "┌────┬────┐"
        );
        assert_eq!(json["rich"]["options"][1]["preview"]["type"], "text");
        assert_eq!(json["position"]["index"], 1);
        assert_eq!(json["position"]["total"], 3);
        // A surface that predates the form still draws it.
        assert_eq!(json["question"], "¿Qué maqueta prefieres?");
        assert_eq!(json["options"][1], "Dos columnas");
    }

    /// The plan gate decides the options the person is offered; without it the
    /// agent's own travel untouched.
    #[test]
    fn the_plan_gate_decides_the_options_when_it_has_an_answer() {
        let ask = AgentMessage::AskUserQuestion {
            question: "¿plan?".into(),
            options: vec!["si".into(), "no".into()],
            allow_freeform: true,
            rich: None,
            position: None,
        };
        let mut context = ctx(false, Some("q-2"));
        context.ask_options = Some(vec!["Aprobar".into(), "Rechazar".into()]);
        match translate_agent_message(&context, ask).remove(0) {
            ServerMessage::AskUserQuestion { options, id, .. } => {
                assert_eq!(id, "q-2");
                assert_eq!(options, vec!["Aprobar".to_string(), "Rechazar".to_string()]);
            }
            other => panic!("{other:?}"),
        }
    }

    /// A surface that does not name the question still gets one it can answer:
    /// every ask carries an id.
    #[test]
    fn an_ask_without_an_id_gets_one_of_its_own() {
        let ask = || AgentMessage::AskUserQuestion {
            question: "¿?".into(),
            options: vec![],
            allow_freeform: true,
            rich: None,
            position: None,
        };
        let first = match translate_agent_message(&ctx(false, None), ask()).remove(0) {
            ServerMessage::AskUserQuestion { id, .. } => id,
            other => panic!("{other:?}"),
        };
        let second = match translate_agent_message(&ctx(false, None), ask()).remove(0) {
            ServerMessage::AskUserQuestion { id, .. } => id,
            other => panic!("{other:?}"),
        };
        assert!(!first.is_empty());
        assert_ne!(first, second);
    }

    /// Nothing a surface shows: live token counters, the early tool-name
    /// announcement and the swarm bookkeeping stay in the loop that consumes
    /// them.
    #[test]
    fn the_messages_a_surface_has_no_use_for_become_nothing() {
        for message in [
            AgentMessage::ToolCallPending {
                name: "swarm_spawn".into(),
            },
            AgentMessage::LlmCallUsage {
                input_tokens: 1,
                output_tokens: 2,
                cached_input_tokens: None,
                cache_write_input_tokens: None,
            },
            AgentMessage::SubAgentResult {
                session_id: "c1".into(),
                output: "ok".into(),
                status: "done".into(),
                tool_name: None,
            },
            AgentMessage::SwarmModeActivated {
                coordinator_session_id: "s1".into(),
            },
            AgentMessage::SwarmModeDeactivated,
            AgentMessage::GoalActivated {
                objective: "x".into(),
            },
            AgentMessage::GoalFinished {
                objective: "x".into(),
                achieved: true,
                reason: "hecho".into(),
            },
            AgentMessage::TodoUpdated { items: vec![] },
            AgentMessage::SessionMetadataUpdated {
                session_id: "s1".into(),
                name: "n".into(),
                preview: None,
            },
            AgentMessage::SessionMetadataFailed {
                session_id: "s1".into(),
                reason: "r".into(),
                preview: None,
            },
        ] {
            assert!(
                translate_agent_message(&ctx(false, None), message).is_empty(),
                "a surface has nothing to show for this one"
            );
        }
    }

    /// Which tools a surface that runs tools must not be handed: exactly the
    /// server's own.
    #[test]
    fn the_servers_own_tools_are_never_handed_to_a_client() {
        assert!(is_server_side_tool("web_search"));
        assert!(!is_server_side_tool("ReadFile"));
        assert!(!is_server_side_tool("no_existe"));
    }
}
