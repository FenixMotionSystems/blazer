use super::*;

impl App {
    pub(super) async fn handle_command_async(&mut self, cmd: &str) {
        match cmd.split_whitespace().next().unwrap_or_default() {
            "/compact" | "/cmp" => {
                match self.compact_current_session(false, None, None, None).await {
                    Ok(_) => {}
                    Err(error) => self.push_system_message(error),
                }
            }
            "/mcp" => {
                let message = self.handle_mcp_command_async(cmd).await;
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            _ => self.handle_command(cmd),
        }
    }

    pub(super) async fn stream_via_server(
        server_url: String,
        content: String,
        session_id: Option<String>,
        mode: String,
        images: Vec<codex_common::llm::ImageAttachment>,
        tx: tokio::sync::mpsc::Sender<AgentMessage>,
        mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<WsMessage>,
    ) -> std::result::Result<(), String> {
        let ws_url = Self::server_chat_ws_url(&server_url);
        tracing::info!(url = %ws_url, "connecting to server WS");
        let (mut socket, _) = connect_async(&ws_url)
            .await
            .map_err(|e| format!("No se pudo conectar al server {}: {}", ws_url, e))?;
        tracing::info!(url = %ws_url, "WS connected");

        // Send Hello to declare local tool execution capability
        let hello = ClientMessage::Hello {
            capabilities: codex_common::ClientCapabilities {
                executes_tools: true,
                surface: Some(ClientSurface::Tui),
            },
        };
        socket
            .send(WsMessage::Text(
                serde_json::to_string(&hello)
                    .map_err(|e| e.to_string())?
                    .into(),
            ))
            .await
            .map_err(|e| format!("No se pudo enviar Hello al server: {}", e))?;

        let attachment_data_urls = pending_images_to_data_urls(&images).await;
        let request = ClientMessage::Message {
            content,
            session_id,
            mode: Some(Self::normalize_mode_value(&mode)),
            attachments: attachment_data_urls,
            attachment_ids: vec![],
            surface: Some(ClientSurface::Tui),
            workload: Some(PromptWorkload::Coding),
        };

        socket
            .send(WsMessage::Text(
                serde_json::to_string(&request)
                    .map_err(|e| e.to_string())?
                    .into(),
            ))
            .await
            .map_err(|e| format!("No se pudo enviar el mensaje al server: {}", e))?;

        let mut saw_terminal = false;
        loop {
            tokio::select! {
                // Outgoing commands (approvals / rejections) from the TUI
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(msg) => {
                            let _ = socket.send(msg).await;
                        }
                        None => break,
                    }
                }
                // Incoming messages from the server
                frame = socket.next() => {
                    let frame = match frame {
                        Some(f) => f,
                        None => {
                            tracing::warn!("WS stream ended (server closed connection)");
                            break;
                        }
                    };
                    let message = frame.map_err(|e| {
                        tracing::error!(error = %e, "WS frame error");
                        format!("WS error: {}", e)
                    })?;
                    let text = match message {
                        WsMessage::Text(text) => text,
                        WsMessage::Close(frame) => {
                            tracing::info!(frame = ?frame, "WS Close frame received");
                            break;
                        }
                        other => {
                            tracing::debug!(kind = ?std::mem::discriminant(&other), "non-text WS frame, skipping");
                            continue;
                        }
                    };

                    let server_msg =
                        serde_json::from_str::<ServerMessage>(&text).map_err(|e| {
                            tracing::error!(error = %e, raw = %text, "failed to parse server message");
                            e.to_string()
                        })?;

                    let mapped = match server_msg {
                        ServerMessage::SessionUpdated { session } => {
                            Some(AgentMessage::SessionMetadataUpdated {
                                session_id: session.id.clone(),
                                name: session.name.clone(),
                                preview: session.preview.clone(),
                            })
                        }
                        ServerMessage::Connected { .. }
                        | ServerMessage::Pong
                        | ServerMessage::SessionCreated { .. }
                        | ServerMessage::SessionLoaded { .. }
                        | ServerMessage::SessionList { .. }
                        | ServerMessage::SessionDeleted { .. }
                        | ServerMessage::ModeChanged { .. }
                        | ServerMessage::UserMessageInjected { .. }
                        | ServerMessage::CoderJobStarted { .. }
                        | ServerMessage::CoderJobProgress { .. }
                        | ServerMessage::CoderJobDone { .. }
                        | ServerMessage::CoderJobError { .. }
                        | ServerMessage::GithubDeviceCode { .. }
                        | ServerMessage::GithubAuthed { .. }
                        | ServerMessage::GithubLogout { .. }
                        | ServerMessage::GithubAccountList { .. }
                        | ServerMessage::RepoList { .. } => None,
                        ServerMessage::Chunk { content, .. } => Some(AgentMessage::ResponseChunk(content)),
                        ServerMessage::Thinking { content, .. } => Some(AgentMessage::ThinkingChunk(content)),
                        ServerMessage::ToolRequest {
                            id,
                            name,
                            args,
                            requires_approval,
                            ..
                        } => {
                            // Forward to the TUI first. The approval handler decides whether
                            // this tool may execute locally and sends ToolResult back to the server.
                            Some(AgentMessage::ToolRequest {
                                tool_id: id,
                                tool_name: name,
                                args,
                                requires_approval,
                            })
                        }
                        ServerMessage::ToolProgress {
                            id,
                            percent,
                            message,
                            ..
                        } => Some(AgentMessage::ToolProgress {
                            tool_id: id,
                            percent,
                            message,
                        }),
                        ServerMessage::ToolResult { id, output, .. } => Some(AgentMessage::ToolCompleted {
                            tool_id: id,
                            result: CoreToolResult {
                                success: true,
                                output,
                                error: None,
                            },
                        }),
                        ServerMessage::Done {
                            tokens_used,
                            duration_ms,
                            estimated_context_tokens,
                            max_context_tokens,
                            compaction_trigger_tokens,
                            last_input_tokens,
                            last_output_tokens,
                            ..
                        } => {
                            saw_terminal = true;
                            Some(AgentMessage::ResponseComplete {
                                tokens_used,
                                duration_ms,
                                estimated_context_tokens,
                                max_context_tokens,
                                compaction_trigger_tokens,
                                last_input_tokens,
                                last_output_tokens,
                            })
                        }
                        ServerMessage::Error { message, .. } => {
                            saw_terminal = true;
                            Some(AgentMessage::Error { message })
                        }
                        ServerMessage::AskUserQuestion {
                            question,
                            options,
                            allow_freeform,
                            ..
                        } => Some(AgentMessage::AskUserQuestion {
                            question,
                            options,
                            allow_freeform,
                        }),
                    };

                    if let Some(agent_msg) = mapped {
                        let terminal = matches!(
                            agent_msg,
                            AgentMessage::ResponseComplete { .. } | AgentMessage::Error { .. }
                        );
                        tracing::debug!(msg_type = agent_message_kind(&agent_msg), terminal, "sending agent event to TUI");
                        tx.send(agent_msg)
                            .await
                            .map_err(|e| {
                                tracing::error!(error = %e, "failed to send agent event to TUI channel");
                                format!("No se pudo actualizar la TUI: {}", e)
                            })?;
                        if terminal {
                            saw_terminal = true;
                            // Don't close immediately — server may send SessionUpdated
                            // with generated title/preview shortly after Done.
                            // Drain for up to 4 seconds then close.
                            let deadline = tokio::time::Instant::now()
                                + tokio::time::Duration::from_secs(4);
                            loop {
                                let remaining = deadline.saturating_duration_since(
                                    tokio::time::Instant::now(),
                                );
                                if remaining.is_zero() {
                                    break;
                                }
                                match tokio::time::timeout(remaining, socket.next()).await {
                                    Ok(Some(Ok(WsMessage::Text(t)))) => {
                                        if let Ok(m) = serde_json::from_str::<ServerMessage>(&t) {
                                            if let ServerMessage::SessionUpdated { session } = m {
                                                let _ = tx
                                                    .send(AgentMessage::SessionMetadataUpdated {
                                                        session_id: session.id,
                                                        name: session.name,
                                                        preview: session.preview,
                                                    })
                                                    .await;
                                            }
                                        }
                                    }
                                    _ => break,
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }

        if !saw_terminal {
            let _ = tx
                .send(AgentMessage::ResponseComplete {
                    tokens_used: 0,
                    duration_ms: 0,
                    estimated_context_tokens: 0,
                    max_context_tokens: 0,
                    compaction_trigger_tokens: 0,
                    last_input_tokens: 0,
                    last_output_tokens: 0,
                })
                .await;
        }

        Ok(())
    }
}
