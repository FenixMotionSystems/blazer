use super::*;

/// Commands whose handler lives in `handle_command_async` (it needs `.await`,
/// e.g. network calls). Read from the command's row: the table is the only
/// place that says which dispatcher owns it. Pure — unit-tested.
pub(super) fn command_needs_async(command: &str) -> bool {
    crate::tui::utils::resolve_command_spec(command)
        .is_some_and(|spec| spec.handler.dispatcher() == CommandDispatcher::Async)
}

/// Commands allowed to drain out of the queue even while the agent is busy
/// (`AppStatus` isn't `Ready`). This is the row's `WaitWithoutBlocking` class:
/// they do not interact with the running turn, so there is no reason to block
/// them behind it. Pure — unit-tested.
pub(super) fn command_bypasses_ready_gate(command: &str) -> bool {
    crate::tui::utils::resolve_command_spec(command)
        .is_some_and(|spec| spec.when_busy == CommandWhenBusy::WaitWithoutBlocking)
}

/// Slash commands that run IMMEDIATELY even while the agent is busy instead of
/// sitting "En cola" behind it. Read from the row's `Immediate` class; there is
/// no second list to keep in step. Pure — unit-tested.
pub(super) fn slash_command_is_ui_only(command: &str) -> bool {
    crate::tui::utils::resolve_command_spec(command)
        .is_some_and(|spec| spec.when_busy == CommandWhenBusy::Immediate)
}

impl App {
    pub(super) async fn handle_command_async(&mut self, cmd: &str) {
        // Same normalisation as the sync dispatcher: a queued `/model effort
        // high` runs `/effort high`.
        let normalized = match crate::tui::command_families::normalize_command_line(cmd) {
            crate::tui::command_families::CommandLine::Row(line) => line,
            _ => cmd.to_string(),
        };
        let cmd = normalized.as_str();
        let token = cmd.split_whitespace().next().unwrap_or_default();
        let Some(spec) = crate::tui::utils::resolve_command_spec(token) else {
            self.handle_command(cmd);
            return;
        };
        match spec.handler {
            CommandHandler::Async(AsyncCommand::Compact) => {
                // Compaction rewrites the transcript and runs a model turn on it.
                if cmd.split_whitespace().nth(1) == Some("undo") {
                    self.undo_last_emergency_compaction_command();
                } else if self.active_session_is_read_only() {
                    self.push_read_only_session_notice();
                } else {
                    self.trigger_manual_compact().await;
                }
            }
            CommandHandler::Async(AsyncCommand::Mcp) => {
                let message = self.handle_mcp_command_async(cmd).await;
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            CommandHandler::Async(AsyncCommand::Context) => {
                use crate::tui::utils::{parse_context_command, ContextCommand};
                let model = self.active_model_name().unwrap_or_default();
                match parse_context_command(cmd) {
                    ContextCommand::Status => {
                        let declared = self.context_is_declared();
                        let val = self.resolved_max_context_tokens();
                        let value = crate::tui::text_utils::compact_token_count(val as u64);
                        let state = if declared {
                            tr!(self, "context-state-declared")
                        } else {
                            tr!(self, "context-state-undeclared")
                        };
                        let msg = tr!(
                            self,
                            "context-status-line",
                            model = model,
                            value = value,
                            state = state
                        )
                        .into_owned();
                        self.push_system_message(msg);
                    }
                    ContextCommand::Set(v) => {
                        let res = if Self::resolved_connection_mode() == "server" {
                            let pid = self.session_server_provider_id();
                            self.set_server_model_context(&pid, &model, Some(v)).await
                        } else {
                            Self::set_direct_model_context(&model, Some(v))
                        };
                        match res {
                            Ok(_) => {
                                self.invalidate_max_context_cache();
                                let msg = tr!(self, "context-set-ok", model = model, tokens = v)
                                    .into_owned();
                                self.push_system_message(msg);
                            }
                            Err(e) => {
                                let msg = tr!(self, "context-save-failed", error = e).into_owned();
                                self.push_system_message(msg);
                            }
                        }
                    }
                    ContextCommand::Clear => {
                        let res = if Self::resolved_connection_mode() == "server" {
                            let pid = self.session_server_provider_id();
                            self.set_server_model_context(&pid, &model, None).await
                        } else {
                            Self::set_direct_model_context(&model, None)
                        };
                        match res {
                            Ok(_) => {
                                self.invalidate_max_context_cache();
                                let msg = tr!(self, "context-cleared", model = model).into_owned();
                                self.push_system_message(msg);
                            }
                            Err(e) => {
                                let msg = tr!(self, "context-clear-failed", error = e).into_owned();
                                self.push_system_message(msg);
                            }
                        }
                    }
                    ContextCommand::Invalid => {
                        let msg = tr!(self, "context-command-usage").into_owned();
                        self.push_system_message(msg);
                    }
                }
            }
            CommandHandler::Async(AsyncCommand::MaxOutput) => {
                use crate::tui::utils::{parse_maxoutput_command, MaxOutputCommand};
                let model = self.active_model_name().unwrap_or_default();
                match parse_maxoutput_command(cmd) {
                    MaxOutputCommand::Status => {
                        let (val, declared) = self.max_output_status(&model);
                        let line = match val {
                            Some(v) => {
                                let value = crate::tui::text_utils::compact_token_count(v as u64);
                                let state = if declared {
                                    tr!(self, "maxoutput-state-declared")
                                } else {
                                    tr!(self, "maxoutput-state-auto")
                                };
                                tr!(
                                    self,
                                    "maxoutput-status-line",
                                    model = model,
                                    value = value,
                                    state = state
                                )
                                .into_owned()
                            }
                            None => {
                                tr!(self, "maxoutput-status-line-auto", model = model).into_owned()
                            }
                        };
                        self.push_system_message(line);
                    }
                    MaxOutputCommand::Set(v) => {
                        let res = if Self::resolved_connection_mode() == "server" {
                            let pid = self.session_server_provider_id();
                            self.set_server_model_output_tokens(&pid, &model, Some(v))
                                .await
                        } else {
                            Self::set_direct_model_output_tokens(&model, Some(v))
                        };
                        match res {
                            Ok(_) => {
                                let msg = tr!(self, "maxoutput-set-ok", model = model, tokens = v)
                                    .into_owned();
                                self.push_system_message(msg);
                            }
                            Err(e) => {
                                let msg =
                                    tr!(self, "maxoutput-save-failed", error = e).into_owned();
                                self.push_system_message(msg);
                            }
                        }
                    }
                    MaxOutputCommand::Clear => {
                        let res = if Self::resolved_connection_mode() == "server" {
                            let pid = self.session_server_provider_id();
                            self.set_server_model_output_tokens(&pid, &model, None)
                                .await
                        } else {
                            Self::set_direct_model_output_tokens(&model, None)
                        };
                        match res {
                            Ok(_) => {
                                let msg =
                                    tr!(self, "maxoutput-cleared", model = model).into_owned();
                                self.push_system_message(msg);
                            }
                            Err(e) => {
                                let msg =
                                    tr!(self, "maxoutput-clear-failed", error = e).into_owned();
                                self.push_system_message(msg);
                            }
                        }
                    }
                    MaxOutputCommand::Invalid => {
                        let msg = tr!(self, "maxoutput-command-usage").into_owned();
                        self.push_system_message(msg);
                    }
                }
            }
            CommandHandler::Async(AsyncCommand::ToolMode) => {
                let parts: Vec<&str> = cmd.split_whitespace().collect();
                let args: Vec<&str> = parts.iter().skip(1).copied().collect();
                self.toolmode_command(&args).await;
            }
            CommandHandler::Async(AsyncCommand::Sync) => {
                let parts: Vec<&str> = cmd.split_whitespace().collect();
                if parts.len() > 1 {
                    // Power-user / scripted form still works: `/sync push all`, `/sync list`, etc.
                    self.handle_sync_command(cmd).await;
                } else {
                    self.open_sync_modal().await;
                }
            }
            CommandHandler::Async(AsyncCommand::Link) => {
                self.handle_link_command(cmd).await;
            }
            CommandHandler::Async(AsyncCommand::Workspace) => {
                self.handle_workspace_command(cmd).await;
            }
            CommandHandler::Async(AsyncCommand::Login) => {
                use crate::tui::utils::{mask_secret, parse_login_command, LoginCommand};
                let lang = self.lang.clone();
                match parse_login_command(cmd) {
                    LoginCommand::Usage => self.push_system_message(
                        crate::tui::i18n::t_simple(&lang, "login-usage").to_string(),
                    ),
                    LoginCommand::Credentials(user, pass) => {
                        let url = Self::resolved_server_url();
                        let namespace = Self::current_client_connection()
                            .ok()
                            .and_then(|connection| connection.auth_namespace)
                            .unwrap_or_else(|| "tui".to_string());
                        // Persistent surface: log in and mint a long-lived,
                        // revocable API key (falls back to the JWT if minting
                        // fails). Shared bootstrap in blazer-common so FenixPad/
                        // Nexus reuse the same flow.
                        // `tui-<machine>-<install>`, not a bare `tui`: with
                        // every key called the same, the server's list could not
                        // say which machine to revoke.
                        let label = blazer_common::client_identity::client_key_label("tui");
                        match blazer_common::login_and_mint_key(&url, &user, &pass, &label).await {
                            Ok(cred) => {
                                let kind = match cred.kind {
                                    blazer_common::SessionCredentialKind::ApiKey => {
                                        crate::tui::i18n::t_simple(&lang, "login-cred-api-key")
                                            .to_string()
                                    }
                                    blazer_common::SessionCredentialKind::SessionToken => {
                                        crate::tui::i18n::t_simple(
                                            &lang,
                                            "login-cred-session-token",
                                        )
                                        .to_string()
                                    }
                                };
                                match blazer_common::store_provider_api_key(
                                    &namespace,
                                    blazer_common::BLAZER_SERVER_PROVIDER_ID,
                                    &cred.value,
                                ) {
                                    Ok(_) => {
                                        let mask = mask_secret(&cred.value);
                                        let success = crate::tui::i18n::t(
                                            &lang,
                                            "login-success",
                                            &[("user", &user), ("kind", &kind), ("mask", &mask)],
                                        )
                                        .to_string();
                                        self.push_system_message(success.clone());
                                        self.toasts.push(
                                            crate::tui::toast::ToastKind::Success,
                                            crate::tui::i18n::t_simple(&lang, "server-toast-title")
                                                .to_string(),
                                            success,
                                        );
                                        let _ = self.refresh_server_backend_state();
                                    }
                                    Err(e) => {
                                        let message = crate::tui::i18n::t(
                                            &lang,
                                            "login-store-failed",
                                            &[("error", &e)],
                                        )
                                        .to_string();
                                        self.push_system_message(message.clone());
                                        self.toasts.push(
                                            crate::tui::toast::ToastKind::Error,
                                            crate::tui::i18n::t_simple(&lang, "server-toast-title")
                                                .to_string(),
                                            message,
                                        );
                                    }
                                }
                            }
                            Err(e) => {
                                let message =
                                    crate::tui::i18n::t(&lang, "login-failed", &[("error", &e)])
                                        .to_string();
                                self.push_system_message(message.clone());
                                self.toasts.push(
                                    crate::tui::toast::ToastKind::Error,
                                    crate::tui::i18n::t_simple(&lang, "server-toast-title")
                                        .to_string(),
                                    message,
                                );
                            }
                        }
                    }
                }
            }
            CommandHandler::Sync(_) => self.handle_command(cmd),
        }
    }

    /// `/server link [<slug> | clear]` — link **this folder** to a project on
    /// the server (DA6).
    ///
    /// With no argument it shows which project this folder is linked to and
    /// lists the server's projects, by name and slug, so the choice is made
    /// from what exists rather than from what one remembers. The file is
    /// `~/.blazer/workspaces/<id>/link.toml`, one per folder: the old
    /// `[connection] sync_slug` was one per machine and two folders could not
    /// point at two projects.
    pub(super) async fn handle_link_command(&mut self, cmd: &str) {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let lang = self.lang.clone();
        let workspace_dir = Self::current_workspace_dir();
        let legacy = Self::current_client_connection()
            .ok()
            .and_then(|c| c.sync_slug);
        let current = crate::folder_link::project_for(
            &blazer_core::blazer_workspaces_dir(),
            &workspace_dir,
            legacy.as_deref(),
        );
        match parts.get(1).copied() {
            None => {
                let path = crate::folder_link::link_file(&workspace_dir);
                let mut lines = match &current {
                    Some(slug) => vec![i18n::t(
                        &lang,
                        "link-bound-to",
                        &[("slug", slug), ("path", &path.display().to_string())],
                    )
                    .to_string()],
                    None => vec![i18n::t_simple(&lang, "link-unbound").to_string()],
                };
                match Self::server_projects(&Self::resolved_server_url()).await {
                    Ok(projects) if projects.is_empty() => {
                        lines.push(i18n::t_simple(&lang, "link-no-projects").to_string())
                    }
                    Ok(projects) => {
                        lines.push(i18n::t_simple(&lang, "link-projects-available").to_string());
                        for project in projects.iter().take(50) {
                            let mark = if Some(project.slug.as_str()) == current.as_deref() {
                                i18n::t_simple(&lang, "link-slug-current-mark").to_string()
                            } else {
                                String::new()
                            };
                            lines.push(
                                i18n::t(
                                    &lang,
                                    "link-slug-line",
                                    &[
                                        ("name", &project.name),
                                        ("slug", &project.slug),
                                        ("mark", &mark),
                                    ],
                                )
                                .to_string(),
                            );
                        }
                    }
                    Err(error) => lines.push(
                        i18n::t(&lang, "link-list-failed", &[("error", &error)]).to_string(),
                    ),
                }
                lines.push(i18n::t_simple(&lang, "link-usage").to_string());
                self.push_system_message(lines.join("\n"));
            }
            Some("clear") | Some("off") => {
                let path = crate::folder_link::link_file(&workspace_dir);
                let removed = crate::folder_link::clear(&workspace_dir);
                // The machine-wide field is history the moment the folder
                // says it is not linked: leaving it set would keep `/sync`
                // pushing to the project the person just let go of.
                let cleared_legacy = self
                    .update_client_connection(|connection| connection.sync_slug = None)
                    .is_ok();
                let msg = match removed {
                    Ok(()) => i18n::t(
                        &lang,
                        if cleared_legacy {
                            "link-cleared"
                        } else {
                            "link-cleared-no-config"
                        },
                        &[("path", &path.display().to_string())],
                    )
                    .to_string(),
                    Err(error) => {
                        i18n::t(&lang, "link-clear-failed", &[("error", &error)]).to_string()
                    }
                };
                self.push_system_message(msg);
            }
            Some(raw) => {
                let slug = raw.trim().to_string();
                if !crate::folder_link::is_linkable_slug(&slug) {
                    self.push_system_message(
                        i18n::t_simple(&lang, "link-slug-invalid").to_string(),
                    );
                    return;
                }
                // A link to a project that does not exist is a broken link
                // discovered three commands later. When the server answers, the
                // slug has to be one of its own; when it does not, the link is
                // saved and the message says it could not be checked.
                let mut unchecked: Option<String> = None;
                match Self::server_projects(&Self::resolved_server_url()).await {
                    Ok(projects) if !projects.iter().any(|p| p.slug == slug) => {
                        let names = projects
                            .iter()
                            .map(|p| p.slug.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        self.push_system_message(
                            i18n::t(
                                &lang,
                                "link-unknown-project",
                                &[("slug", &slug), ("projects", &names)],
                            )
                            .to_string(),
                        );
                        return;
                    }
                    Ok(_) => {}
                    Err(error) => unchecked = Some(error),
                }
                let msg = match crate::folder_link::write(&workspace_dir, &slug) {
                    Ok(path) => {
                        // Say where this folder works, right away: the person
                        // just linked it, and the Proyecto tab is where they
                        // check. A failure here does not undo the link — the
                        // file is written and the next start announces again.
                        let announced = self.announce_folder_link().await;
                        self.refresh_shared_memory_index().await;
                        // And the project's words, which the next turn carries.
                        self.refresh_project_instructions().await;
                        let mut text = i18n::t(
                            &lang,
                            "link-bound-saved",
                            &[("slug", &slug), ("path", &path.display().to_string())],
                        )
                        .to_string();
                        if let Err(error) = announced {
                            text.push_str(&i18n::t(
                                &lang,
                                "link-announce-failed",
                                &[("error", &error)],
                            ));
                        }
                        if let Some(error) = unchecked {
                            text.push_str(&i18n::t(
                                &lang,
                                "link-saved-unchecked",
                                &[("error", &error)],
                            ));
                        }
                        text
                    }
                    Err(error) => {
                        i18n::t(&lang, "link-bind-failed", &[("error", &error)]).to_string()
                    }
                };
                self.push_system_message(msg);
            }
        }
    }

    /// `/sync [list | folders | pull <ids|all> | push <ids|all>]` — the "git for sessions"
    /// client. Sessions live locally in the TUI; this pushes them to the linked
    /// slug on the server (the remote) and pulls them back on another machine.
    pub(super) async fn handle_sync_command(&mut self, cmd: &str) {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let sub = parts.get(1).copied().unwrap_or("list");

        // `/sync folders` works without a linked slug — uses the cached listing.
        if sub == "folders" {
            if self.sync_folders.is_empty() {
                self.push_system_message(tr!(self, "sync-folders-empty").to_string());
            } else {
                let mut lines =
                    vec![
                        tr!(self, "sync-folders-header", count = self.sync_folders.len())
                            .to_string(),
                    ];
                for f in self.sync_folders.iter().take(50) {
                    lines.push(
                        tr!(self, "sync-folders-item", slug = f.slug, count = f.sessions)
                            .to_string(),
                    );
                }
                self.push_system_message(lines.join("\n"));
            }
            return;
        }

        // The folder's own link, with the machine-wide field as the fallback
        // for a machine that was linked before DA6 wrote one file per folder.
        let Some(slug) = crate::folder_link::project_for(
            &blazer_core::blazer_workspaces_dir(),
            &Self::current_workspace_dir(),
            Self::current_client_connection()
                .ok()
                .and_then(|connection| connection.sync_slug)
                .as_deref(),
        ) else {
            self.push_system_message(tr!(self, "sync-no-slug").to_string());
            return;
        };
        let url = Self::resolved_server_url();
        // Selection: ids after the subcommand, comma/space separated. Empty or
        // "all" → None, meaning "everything".
        let selection: Option<Vec<String>> = {
            let ids: Vec<String> = parts
                .iter()
                .skip(2)
                .flat_map(|chunk| chunk.split(','))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if ids.is_empty() || ids == ["all"] {
                None
            } else {
                Some(ids)
            }
        };

        match sub {
            "list" => {
                match Self::sync_list_request(&url, &slug).await {
                    Ok(sessions) if sessions.is_empty() => self
                        .push_system_message(tr!(self, "sync-list-empty", slug = slug).to_string()),
                    Ok(sessions) => {
                        let mut lines = vec![tr!(
                            self,
                            "sync-list-header",
                            slug = slug,
                            count = sessions.len()
                        )
                        .to_string()];
                        for s in sessions.iter().take(50) {
                            let id = s.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                            let title = s
                                .get("title")
                                .and_then(|v| v.as_str())
                                .filter(|t| !t.is_empty())
                                .map(|t| t.to_string())
                                .unwrap_or_else(|| tr!(self, "sync-untitled").to_string());
                            let size = s.get("sizeBytes").and_then(|v| v.as_u64()).unwrap_or(0);
                            lines.push(
                                tr!(
                                    self,
                                    "sync-list-item",
                                    id = id,
                                    title = title,
                                    size = (size / 1024).max(1)
                                )
                                .to_string(),
                            );
                        }
                        lines.push(tr!(self, "sync-list-usage").to_string());
                        self.push_system_message(lines.join("\n"));
                    }
                    Err(e) => self
                        .push_system_message(tr!(self, "sync-list-error", error = e).to_string()),
                }
            }
            "pull" => {
                let dir = Self::local_sessions_dir();
                match Self::sync_pull(&url, &slug, selection.as_deref()).await {
                    // The bundle goes through the same door as `/sync`'s pull:
                    // with a conversation of the copy already here it asks in
                    // place, and takes it as it comes when nothing is in the
                    // way (lote 221).
                    Ok(bytes) => self.sync_receive_pull(&slug, &dir, bytes),
                    Err(e) => self
                        .push_system_message(tr!(self, "sync-pull-error", error = e).to_string()),
                }
            }
            "push" => {
                let dir = Self::local_sessions_dir();
                let ids: Vec<String> = match selection {
                    Some(ids) => ids,
                    None => blazer_core::load_session_index_in_dir(&dir)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|entry| entry.id)
                        .collect(),
                };
                if ids.is_empty() {
                    self.push_system_message(tr!(self, "sync-push-empty").to_string());
                    return;
                }
                // Show what we're about to push (with titles if available)
                {
                    let index = blazer_core::load_session_index_in_dir(&dir).unwrap_or_default();
                    let mut preview = Vec::new();
                    for id in &ids {
                        let label = index
                            .iter()
                            .find(|e| &e.id == id)
                            .and_then(|e| e.title.as_deref())
                            .map(|t| t.to_string())
                            .unwrap_or_else(|| tr!(self, "sync-untitled").to_string());
                        preview.push(
                            tr!(self, "sync-push-preview-item", id = id, label = label).to_string(),
                        );
                    }
                    self.push_system_message(
                        tr!(
                            self,
                            "sync-push-preview",
                            count = ids.len(),
                            slug = slug,
                            list = preview.join("\n")
                        )
                        .to_string(),
                    );
                }
                match crate::tui::session_sync::build_bundle(&dir, &ids) {
                    Ok(bundle) => match Self::sync_push(&url, &slug, bundle).await {
                        Ok(outcomes) => {
                            let written: Vec<&str> = outcomes
                                .iter()
                                .filter_map(|o| {
                                    if o.get("result").and_then(|r| r.as_str()) == Some("written") {
                                        o.get("id").and_then(|v| v.as_str())
                                    } else {
                                        None
                                    }
                                })
                                .collect();
                            let skipped_older: Vec<&str> = outcomes
                                .iter()
                                .filter_map(|o| {
                                    if o.get("result").and_then(|r| r.as_str())
                                        == Some("skipped_older")
                                    {
                                        o.get("id").and_then(|v| v.as_str())
                                    } else {
                                        None
                                    }
                                })
                                .collect();
                            let unchanged: usize = outcomes
                                .iter()
                                .filter(|o| {
                                    o.get("result").and_then(|r| r.as_str()) == Some("unchanged")
                                })
                                .count();
                            let mut msg = tr!(
                                self,
                                "sync-push-success",
                                slug = slug,
                                written = written.len(),
                                unchanged = unchanged,
                                skipped = skipped_older.len(),
                                total = outcomes.len()
                            )
                            .to_string();
                            if !skipped_older.is_empty() {
                                msg.push_str(
                                    &tr!(
                                        self,
                                        "sync-push-conflicts",
                                        ids = skipped_older.join(", ")
                                    )
                                    .to_string(),
                                );
                            }
                            self.push_system_message(msg);
                            // Refresh folder listing since push may have created a new folder.
                            self.refresh_sync_folders().await;
                        }
                        Err(e) => self.push_system_message(
                            tr!(self, "sync-push-error", error = e).to_string(),
                        ),
                    },
                    Err(e) => self.push_system_message(
                        tr!(self, "sync-push-pack-error", error = e).to_string(),
                    ),
                }
            }
            other => self
                .push_system_message(tr!(self, "sync-unknown-subcommand", sub = other).to_string()),
        }
    }

    /// `/workspace [list]` — show runner workspaces + live status.
    /// `/workspace attach <id>` — attach this session to a workspace.
    pub(super) async fn handle_workspace_command(&mut self, cmd: &str) {
        let url = Self::resolved_server_url();
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let sub = parts.get(1).copied().unwrap_or("list");

        match sub {
            "list" | "ls" => match Self::workspace_list(&url).await {
                Ok((workspaces, busy)) => {
                    if workspaces.is_empty() {
                        self.push_system_message(tr!(self, "workspace-list-empty").to_string());
                        return;
                    }
                    let mut lines =
                        vec![tr!(self, "workspace-list-header", count = workspaces.len())
                            .to_string()];
                    for ws in workspaces.iter().take(30) {
                        let id = ws.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                        let name = ws
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(|t| t.to_string())
                            .unwrap_or_else(|| tr!(self, "workspace-unnamed").to_string());
                        let kind = ws
                            .get("kind")
                            .and_then(|v| v.as_str())
                            .unwrap_or("ephemeral");
                        let status = if busy.contains(&id.to_string()) {
                            tr!(self, "workspace-status-busy").to_string()
                        } else {
                            tr!(self, "workspace-status-idle").to_string()
                        };
                        lines.push(
                            tr!(
                                self,
                                "workspace-list-item",
                                id = id,
                                name = name,
                                kind = kind,
                                status = status
                            )
                            .to_string(),
                        );
                    }
                    lines.push(tr!(self, "workspace-attach-usage").to_string());
                    self.push_system_message(lines.join("\n"));
                }
                Err(e) => self
                    .push_system_message(tr!(self, "workspace-list-error", error = e).to_string()),
            },
            "attach" => {
                let ws_id = parts.get(2).copied().unwrap_or("");
                if ws_id.is_empty() {
                    self.push_system_message(tr!(self, "workspace-attach-usage").to_string());
                    return;
                }
                match Self::workspace_attach(&url, ws_id).await {
                    Ok(output) => self.push_system_message(
                        tr!(self, "workspace-attach-success", output = output).to_string(),
                    ),
                    Err(e) => self.push_system_message(
                        tr!(self, "workspace-attach-error", error = e).to_string(),
                    ),
                }
            }
            other => self.push_system_message(
                tr!(self, "workspace-unknown-subcommand", sub = other).to_string(),
            ),
        }
    }

    pub(super) fn push_system_message(&mut self, content: impl Into<String>) {
        let content = content.into();
        // A blank notice is a "System" row with nothing in it — seen at startup
        // in server mode, between «Conectado al server…» and «Proveedor de esta
        // sesión…» (2026-11-30). Callers build the text from a condition and
        // push it unconditionally; an empty notice is not a notice, so the
        // guard lives here rather than in each of them.
        if content.trim().is_empty() {
            return;
        }
        if let Some(s) = self.active_session_mut() {
            s.messages.push(ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::System,
                content,
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Local::now().into(),
            });
        }
        // Same fix as push_user_message: force-follow to bottom rather than
        // relying on the render-time "was already at the old max_scroll"
        // heuristic, which can silently stop following.
        self.scroll_to_bottom();
    }

    /// A system notice for the session that emitted the event. Agent events
    /// from a background session must not land in whichever session is
    /// focused; only a focused session follows the bottom.
    pub(super) fn push_system_message_to(&mut self, session_id: &str, content: impl Into<String>) {
        let content = content.into();
        // The same guard `push_system_message` carries, for the same reason: a
        // blank notice is a «System» row with nothing in it (seen right after
        // `/model`, 03-12). Callers build the text from a condition and push it
        // unconditionally, so the guard lives on the way in, not in each one.
        if content.trim().is_empty() {
            return;
        }
        let is_active = self.active_session_id.as_deref() == Some(session_id);
        if let Some(s) = self.sessions.get_mut(session_id) {
            s.messages.push(ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::System,
                content,
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Local::now().into(),
            });
        }
        if is_active {
            self.scroll_to_bottom();
        }
    }

    /// Turn a process-wide SuperShell event into a notice in the panel of the
    /// session that OWNS the shell, and say whether that session's agent should
    /// be woken for it.
    ///
    /// The registry broadcasts every shell of the process, sub-agents' shells
    /// included, so the panel a notice lands in cannot be "whichever is
    /// focused": only the owner can write to the shell, and telling anyone else
    /// to answer it points them at a shell they do not have (reported live
    /// 14-11, a sub-agent's `git add -p` announced in the coordinator's panel).
    /// An event for a shell no session of this app owns is dropped.
    ///
    /// `owner` is the session the shell says it belongs to, passed in so this
    /// never falls back to "whichever panel is focused": a notice for an
    /// unknown owner is dropped rather than delivered to the wrong agent.
    pub(super) fn note_supershell_event(
        &mut self,
        event: &blazer_core::tools::SuperShellEvent,
        owner: Option<&str>,
    ) -> bool {
        use blazer_core::tools::{clean_notice_line, SuperShellEvent};

        let Some(owner) = owner else {
            return false;
        };
        // The registry reports the id the agent was built with (the canonical,
        // persisted one); a panel is keyed by an id of its own, and the two
        // differ. Resolving here is what makes the notice reach the right panel
        // — a plain `contains_key` drops every one of them.
        let Some(owner) = self.session_key_for_runtime_id(owner) else {
            return false;
        };

        let (notice, wakes) = match event {
            SuperShellEvent::StdinBlocking {
                shell_id,
                prompt_hint,
                ..
            } => (
                i18n::t(
                    &self.lang,
                    "supershell-waiting",
                    &[
                        ("id", shell_id),
                        ("prompt", &clean_notice_line(prompt_hint)),
                    ],
                )
                .to_string(),
                true,
            ),
            SuperShellEvent::WatchPatternMatched {
                shell_id,
                pattern,
                matched_line,
                ..
            } => (
                i18n::t(
                    &self.lang,
                    "shell-watch-matched",
                    &[
                        ("id", shell_id),
                        ("pattern", pattern),
                        ("line", &clean_notice_line(matched_line)),
                    ],
                )
                .to_string(),
                true,
            ),
            SuperShellEvent::Exited {
                shell_id,
                exit_code,
                ..
            } => (
                i18n::t(
                    &self.lang,
                    "shell-exited",
                    &[("id", shell_id), ("code", &exit_code)],
                )
                .to_string(),
                false,
            ),
            // Nothing to say about a spawn: the agent that asked for it has the
            // shell id in the tool result.
            SuperShellEvent::Spawned { .. } => return false,
        };

        // The blocker detector fires again every few minutes while the prompt
        // on screen does not move, so what was already said about this shell is
        // remembered per session and compared: same state, nothing new to say
        // (reported 03-12, the same notice arriving over and over).
        let state = event.state();
        let shell_id = event.shell_id().to_string();
        let owner_running = self
            .sessions
            .get(&owner)
            .is_some_and(|session| session.is_agent_running);

        // The note the agent needs travels on the session, not on the shell's
        // channel: the TUI builds a fresh agent per turn, so a shell started
        // during an earlier turn holds a sender whose receiver died with that
        // agent. Only queued when that agent is not running — a running one
        // gets the note down its live channel, and both would be a duplicate —
        // and only recorded as told once it has really been left somewhere,
        // because a repeat of the same state has nothing new in it for anybody.
        let mut note_left_for_the_turn = false;
        let already_told = state.as_ref().is_some_and(|state| {
            self.sessions
                .get(&owner)
                .is_some_and(|session| session.shell_states_told.get(&shell_id) == Some(state))
        });
        if wakes && !already_told && !owner_running {
            if let (Some(note), Some(session)) = (event.agent_note(), self.sessions.get_mut(&owner)) {
                session.pending_runtime_notes.push(note);
            }
            if let (Some(state), Some(session)) = (state.clone(), self.sessions.get_mut(&owner)) {
                session.shell_states_told.insert(shell_id.clone(), state);
            }
            note_left_for_the_turn = true;
        }

        // A notice the running agent already got on its channel is the model's:
        // painting it as «System» in the person's conversation only repeats what
        // their agent is about to answer (03-12). It is still owed to the person
        // once, so it is shown — and only then recorded as shown — as soon as
        // the same state is announced with the agent idle.
        let only_for_the_model = wakes && owner_running;
        let already_shown = state.as_ref().is_some_and(|state| {
            self.sessions
                .get(&owner)
                .is_some_and(|session| session.shell_states_shown.get(&shell_id) == Some(state))
        });
        if !only_for_the_model && !already_shown {
            self.push_system_message_to(&owner, notice);
            if let (Some(state), Some(session)) = (state, self.sessions.get_mut(&owner)) {
                session.shell_states_shown.insert(shell_id, state);
            }
        }

        // A wake-up only means something on the panel whose agent is idle: a
        // working agent gets the note on its runtime channel anyway, and
        // `active_input_should_wait` is the per-session gate for that (a
        // background swarm keeps the global status busy while this coordinator
        // is idle). A repeat of a state already given to that agent wakes
        // nobody.
        note_left_for_the_turn
            && self.active_session_id.as_deref() == Some(owner.as_str())
            && !self.active_input_should_wait()
    }

    pub(super) fn push_user_message(&mut self, content: impl Into<String>) {
        if let Some(s) = self.active_session_mut() {
            s.messages.push(ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::User,
                content: content.into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Local::now().into(),
            });
        }
        // Reported live 2026-07-01: a long message's tail rendered off-screen
        // right after sending, with no manual scrolling — the chat pane's only
        // "follow to bottom" mechanism compares the current scroll to LAST
        // FRAME's max_scroll (render/chat.rs), which silently stops following
        // if that ever falls even one line short. Explicit like app_history.rs
        // does when loading a session, instead of relying on that heuristic.
        self.scroll_to_bottom();
    }

    pub(super) fn inject_away_summary_if_needed(&mut self) {
        let s = match self.active_session_mut() {
            Some(s) => s,
            None => return,
        };

        let Some(session_entry) = s.session.as_ref() else {
            return;
        };

        s.messages.retain(|message| {
            !matches!(message.role, MessageRole::System)
                || !message.content.starts_with(AWAY_SUMMARY_PREFIX)
        });

        let updated_at = chrono::DateTime::parse_from_rfc3339(&session_entry.last_updated)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or_else(|_| chrono::Utc::now());
        let created_at = chrono::DateTime::parse_from_rfc3339(&session_entry.created_at)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or_else(|_| updated_at);
        let temp_session = Session {
            id: session_entry.id.clone(),
            name: session_entry
                .title
                .clone()
                .unwrap_or_else(|| "Blazer Session".into()),
            preview: session_entry.preview.clone(),
            mode: s.mode.clone(),
            workspace: session_entry
                .project_dir
                .clone()
                .unwrap_or_else(|| ".".into()),
            created_at,
            updated_at,
            message_count: s
                .messages
                .iter()
                .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                .count(),
            ephemeral: false,
            agent_slug: None,
            origin: None,
            machine: None,
            connected: None,
            state: None,
            model: None,
        };

        let Some(summary) = build_away_summary(&temp_session, &s.messages, chrono::Utc::now())
        else {
            return;
        };

        s.messages.push(ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role: MessageRole::System,
            content: summary,
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Local::now().into(),
        });
    }

    pub(super) fn ensure_session(&mut self) -> &SessionIndexEntry {
        if self
            .active_session()
            .and_then(|s| s.session.as_ref())
            .is_none()
        {
            if let Some(s) = self.active_session_mut() {
                let now = chrono::Utc::now().to_rfc3339();
                let model = s.model.clone();
                let provider_id = s.provider_id.clone();
                s.session = Some(SessionIndexEntry {
                    // The panel's own id, never a second one minted here: one
                    // id per conversation means a session's key and its
                    // directory can never name different conversations, which
                    // is what sent a running turn's text into a newer one.
                    id: s.id.clone(),
                    title: Some("Blazer Session".into()),
                    preview: None,
                    project_dir: Some(Self::current_workspace_dir().to_string_lossy().to_string()),
                    agent_slug: None,
                    model,
                    provider_id,
                    parent_session_id: None,
                    origin: None,
                    created_at: now.clone(),
                    last_updated: now,
                });
            }
        }
        self.active_session()
            .and_then(|s| s.session.as_ref())
            .expect("session must exist")
    }

    /// The App-global view state a fresh conversation starts from. Nothing
    /// here belongs to a running generation, so `start_new_session` may use it
    /// while another session keeps generating.
    pub(super) fn reset_view_state(&mut self) {
        self.modal = None;
        self.modal_scroll = 0;
        self.command_menu_selected = None;
        self.mention_popup_selected = None;
        self.pending_approval_click = None;
        self.deny_input = None;
        self.deny_input_cursor = 0;
        self.chat_area = None;
        self.selectable_chat_area = None;
        self.scroll_area = None;
        self.scroll_areas.clear();
        self.scrollbar_drag_session = None;
        self.scrollbar_arrow_session = None;
        self.clear_selection();
        self.pending_selection_copy = false;
        self.mouse_dragged = false;
        self.status = AppStatus::Ready;
    }

    pub(super) fn has_persisted_context_entries(entries: &[SessionEntry]) -> bool {
        entries.iter().any(|entry| {
            matches!(
                entry,
                SessionEntry::User { .. }
                    | SessionEntry::Assistant { .. }
                    | SessionEntry::Compaction { .. }
                    | SessionEntry::ToolCall { .. }
                    | SessionEntry::Attachment { .. }
                    | SessionEntry::Artifact { .. }
            )
        })
    }

    /// Convert JSONL SessionEntries to the ChatMessage vec used by the TUI.
    /// Only produces User, Assistant, ToolCall and Compaction entries as chat
    /// messages; structural entries (SessionStart, SessionMeta, CompactionLink,
    /// Attachment, Artifact) are skipped or aggregated.
    /// Test-only: the renderer keeps its own conversion; the tests open the
    /// same entries the session file holds.
    #[cfg(test)]
    pub(super) fn session_entries_to_chat_messages(
        entries: &[SessionEntry],
        lang: &unic_langid::LanguageIdentifier,
    ) -> Vec<ChatMessage> {
        use blazer_common::ChatAttachment;

        let mut messages: Vec<ChatMessage> = Vec::new();
        let mut pending_attachments: Vec<ChatAttachment> = Vec::new();

        for entry in entries {
            match entry {
                SessionEntry::User { content, ts, kind } => {
                    if blazer_core::is_hidden_injected_user_content(content) {
                        continue;
                    }
                    let timestamp = chrono::DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::User,
                        content: blazer_core::sanitize_user_content(content),
                        thinking: None,
                        tools: vec![],
                        attachments: std::mem::take(&mut pending_attachments),
                        // Carried, not dropped: this is the TUI's own copy of
                        // the load-from-disk conversion in `blazer-core`, and a
                        // kind that survives on the web but vanishes here is
                        // worse than no kind at all.
                        kind: kind.clone(),
                        timestamp,
                    });
                }
                SessionEntry::Assistant {
                    content,
                    thinking,
                    ts,
                    kind,
                    ..
                } => {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::Assistant,
                        // The stored text still carries the `<tool_call>`
                        // payloads the live stream hid; the calls themselves
                        // come back as tool cards from their own entries.
                        content: blazer_core::visible_answer_text(content),
                        thinking: thinking.clone(),
                        tools: vec![],
                        attachments: vec![],
                        kind: kind.clone(),
                        timestamp,
                    });
                }
                SessionEntry::ToolCall {
                    name,
                    args,
                    result,
                    ts,
                } => {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    let is_agent_result_tool =
                        matches!(name.as_str(), "sub_agent_result" | "swarm_member_result");
                    // A session file keeps no success flag, only the result
                    // text, and the agent writes every failure as "Error: …".
                    // A question that failed must read back as failed, or the
                    // question card would swallow it.
                    let question_failed =
                        render::utils::is_question_tool(name) && result.starts_with("Error: ");
                    let tool_success = !question_failed
                        && (!is_agent_result_tool
                            || (args.get("status").and_then(|value| value.as_str())
                                != Some("error")
                                && !result.trim_start().starts_with("sub_agent error:")));
                    let failure =
                        crate::tui::i18n::t_simple(lang, "subagent-tool-failed").to_string();
                    let tool = ToolExecution {
                        id: uuid::Uuid::new_v4().to_string(),
                        tool_name: name.clone(),
                        args: args.clone(),
                        status: if tool_success {
                            ToolStatus::Success { duration_ms: 0 }
                        } else {
                            ToolStatus::Error {
                                message: failure.clone(),
                            }
                        },
                        result: Some(ToolExecutionResult {
                            success: tool_success,
                            output: result.clone(),
                            error: if tool_success { None } else { Some(failure) },
                            metadata: ToolMetadata {
                                duration_ms: 0,
                                bytes_read: None,
                                bytes_written: None,
                                files_affected: vec![],
                            },
                        }),
                    };
                    if matches!(
                        name.as_str(),
                        "sub_agent_result" | "swarm_member_result" | "swarm_message"
                    ) {
                        messages.push(ChatMessage {
                            id: uuid::Uuid::new_v4().to_string(),
                            role: MessageRole::Assistant,
                            content: String::new(),
                            thinking: None,
                            tools: vec![tool],
                            attachments: vec![],
                            kind: None,
                            timestamp,
                        });
                        continue;
                    }
                    // Attach to the last assistant message if there is one
                    if let Some(last_assistant) = messages
                        .iter_mut()
                        .rev()
                        .find(|m| matches!(m.role, MessageRole::Assistant))
                    {
                        last_assistant.tools.push(tool);
                    } else {
                        // Orphaned tool call — create a synthetic assistant message
                        messages.push(ChatMessage {
                            id: uuid::Uuid::new_v4().to_string(),
                            role: MessageRole::Assistant,
                            content: String::new(),
                            thinking: None,
                            tools: vec![tool],
                            attachments: vec![],
                            kind: None,
                            timestamp,
                        });
                    }
                }
                SessionEntry::Compaction {
                    summary,
                    ts,
                    report,
                    ..
                } => {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(&ts)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: Self::compaction_marker_content(lang, summary, report.as_ref()),
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        kind: None,
                        timestamp,
                    });
                }
                SessionEntry::Attachment {
                    file_id,
                    original_name,
                    stored_path,
                    mime_type,
                    kind,
                    size_bytes,
                    ..
                } => {
                    pending_attachments.push(ChatAttachment {
                        id: file_id.clone(),
                        name: original_name.clone(),
                        mime_type: Some(mime_type.clone()),
                        kind: Some(kind.clone()),
                        relative_path: Some(stored_path.clone()),
                        size_bytes: Some(*size_bytes),
                    });
                }
                SessionEntry::AgentEvent { event, .. } => {
                    if let Some(card) = super::swarm_message_card::delivered_message(lang, event) {
                        messages.push(card);
                    }
                }
                SessionEntry::TurnFailed { message, ts } => {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now());
                    messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: Self::turn_failed_notice(lang, message),
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        kind: None,
                        timestamp,
                    });
                }
                // SessionStart, SessionMeta, CompactionLink, Artifact → skip
                _ => {}
            }
        }

        messages
    }

    /// What the transcript says about a turn that died: one title and the
    /// reason, the same while it happens and after a reload.
    ///
    /// The label and the advice are said in the language of the interface
    /// (decision of 11-12, 17.1). Both travel in the provider's message in one
    /// language only — `provider_error` writes them, and it has no interface to
    /// ask — so this screen takes Blazer's own two sentences out and puts its
    /// own in: the words of the provider stay exactly where they were, and
    /// nothing is guessed from them.
    pub(super) fn turn_failed_notice(lang: &unic_langid::LanguageIdentifier, error: &str) -> String {
        use blazer_common::provider_error;

        let reason = provider_error::reason_for_a_notice(error);
        // The class the message names, read back from Blazer's own label: the
        // same mark the classifier treats as a contract (`KEY_LIMIT_LABEL`).
        let kind = provider_error::ALL_KINDS
            .into_iter()
            .find(|kind| reason.contains(provider_error::describe(*kind)));
        // The provider's words stay exactly where they were; our two sentences
        // leave and the same two come back in the language of the screen.
        let words = provider_error::without_our_advice(&provider_error::without_our_label(&reason));
        let Some(kind) = kind else {
            return format!("{}\n{words}", i18n::t_simple(lang, "turn-failed-title"));
        };
        let label = i18n::t_simple(lang, provider_error::label_key(kind)).to_string();
        let mut body = format!("{words} ({label})");
        if let Some(key) = provider_error::advice_key(kind, error) {
            let advice = match provider_error::advice_wait_secs(kind, error) {
                Some(secs) => i18n::t(lang, key, &[("secs", &secs.to_string())]).to_string(),
                None => i18n::t_simple(lang, key).to_string(),
            };
            body = format!("{body}\n\n{advice}");
        }
        format!("{}\n{body}", i18n::t_simple(lang, "turn-failed-title"))
    }

    /// The two cut marks are stored in English because the model reads the
    /// transcript back; the screen says them in the language of the interface.
    ///
    /// The `kind` the entry carries says which of the two it is, so nothing is
    /// guessed from the text: the stored mark — the very constant the core
    /// wrote — is taken out and the same sentence goes in its place.
    pub(super) fn show_cut_marks_in_the_screen_language(
        lang: &unic_langid::LanguageIdentifier,
        messages: &mut [ChatMessage],
    ) {
        for message in messages {
            let Some((key, stored)) = (match message.kind.as_deref() {
                Some(blazer_core::TURN_CUT_PROVIDER_KIND) => {
                    Some(("turn-cut-provider", blazer_core::TURN_CUT_PROVIDER_MARK))
                }
                Some(blazer_core::TURN_CUT_OUTPUT_LIMIT_KIND) => {
                    Some(("turn-cut-output-limit", blazer_core::TURN_CUT_OUTPUT_LIMIT_MARK))
                }
                _ => None,
            }) else {
                continue;
            };
            let cut = i18n::t_simple(lang, key).to_string();
            message.content = match message.content.trim_end().strip_suffix(stored) {
                Some(said) => {
                    let said = said.trim_end();
                    if said.is_empty() {
                        cut
                    } else {
                        format!("{said}\n\n{cut}")
                    }
                }
                // A mark the core did not write: the turn keeps whatever it
                // says rather than losing a line to a rule that did not apply.
                None => message.content.clone(),
            };
            message.kind = None;
        }
    }

    /// The shared loader hands a failed turn over as an assistant message with a
    /// kind, because the web folds it onto the question. Here it is a notice of
    /// its own: under Blazer's name it read as something Blazer had said.
    pub(super) fn show_failures_as_notices(
        lang: &unic_langid::LanguageIdentifier,
        messages: &mut [ChatMessage],
    ) {
        for message in messages {
            if message.kind.as_deref() == Some(blazer_core::TURN_FAILED_KIND) {
                message.role = MessageRole::System;
                message.kind = None;
                message.content = Self::turn_failed_notice(lang, &message.content);
            }
        }
    }

    pub(super) fn start_new_session(&mut self, reason: Option<&str>) {
        // A new conversation always gets a panel of its own. Reusing the panel
        // it came from left that panel's key naming a conversation that was no
        // longer in it: the selector, which finds an open session by its id,
        // met the stale key and showed the new, empty conversation under the
        // old name until the TUI restarted. It also wiped whatever the old
        // panel still held — its transcript, its owner lock and its agent
        // channel — when what it held was a turn that kept writing.
        self.new_session();
        self.reset_view_state();
        let name = format!("Blazer Session {}", chrono::Local::now().format("%H:%M"));
        let now = chrono::Utc::now().to_rfc3339();
        let key = self
            .active_session_id
            .clone()
            .expect("new_session always leaves a panel");
        let index_entry = SessionIndexEntry {
            // The panel key IS the on-disk id, like every session opened from
            // the selector or a fork: one id per conversation, so no lookup can
            // take one for another.
            id: key,
            title: Some(name),
            preview: None,
            project_dir: Some(Self::current_workspace_dir().to_string_lossy().to_string()),
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: now.clone(),
            last_updated: now,
        };
        if let Some(s) = self.active_session_mut() {
            // Nothing is claimed yet: the first turn takes the lock, once the
            // session has a directory to hold it.
            s.session = Some(index_entry);
        }
        self.release_idle_session_owners();
        self.add_welcome_message();
        if let Some(reason) = reason {
            self.push_system_message(reason);
        }
        self.save_history();
    }

    /// Esc on the slash menu: close it and keep the line.
    ///
    /// The line is what Esc used to throw away, arguments included
    /// (`/model effort` vanished with one press). Closing is remembered
    /// against the exact text, so the redraw does not reopen the menu a
    /// moment later, and typing anything at all asks for suggestions again.
    pub(super) fn close_command_menu(&mut self) {
        self.command_menu_selected = None;
        self.command_menu_dismissed = self.active_session().map(|s| s.input.clone());
    }

    pub(super) fn refresh_command_menu(&mut self) {
        let current_input = self
            .active_session()
            .map(|s| s.input.clone())
            .unwrap_or_default();
        // A dismissal belongs to the text it was made on. Anything typed
        // since then is a new question for the menu.
        if self.command_menu_dismissed.as_deref() != Some(current_input.as_str()) {
            self.command_menu_dismissed = None;
        }
        if self.command_menu_dismissed.is_some() {
            self.command_menu_selected = None;
            return;
        }
        let menu_open = self.active_session().is_some_and(|s| {
            slash_menu_query(&s.input).is_some()
                || crate::tui::command_families::family_being_typed(&s.input).is_some()
        });
        if !menu_open {
            self.command_menu_selected = None;
            return;
        }

        let filtered = self.filtered_commands();
        // An empty menu selects nothing. It used to keep row 0, and Enter then
        // "ran" that missing row and cleared the box: `/server on` and
        // `/provider opencode-go` did nothing at all (17-11). With nothing
        // selected, Enter sends the line as written.
        if filtered.is_empty() {
            self.command_menu_selected = None;
            return;
        }
        let selected = self.command_menu_selected.unwrap_or(0);
        self.command_menu_selected = Some(selected.min(filtered.len() - 1));
    }

    pub(super) fn execute_or_queue_command(&mut self, cmd: String) {
        // The composer is for what is being written, never for what has already
        // been asked: running (or queueing) an order empties it here, at the one
        // door every order from the box comes through, instead of leaving it to
        // each caller — `/new` and friends stayed written in the box when one of
        // them forgot (reported 03-12). Pictures pasted beside the line go with
        // it: an order never sends them.
        //
        // What the box holds is only taken when it was showing THIS order — the
        // line itself, or the beginning of it that the menu completed. An order
        // launched from `/help`, or from any other door that spells a command the
        // person did not type, never came from the box and does not eat the draft
        // being written in it.
        let shown = self
            .active_session()
            .map(|session| session.input.trim().to_string())
            .unwrap_or_default();
        let from_the_box =
            shown.is_empty() || cmd.starts_with(&shown) || shown.starts_with(cmd.trim());
        if from_the_box {
            if let Some(session) = self.active_session_mut() {
                session.input.clear();
                session.input_cursor = 0;
                session.pending_images.clear();
                session.input_draft.clear();
            }
        }
        // The family spelling is normalised BEFORE routing: `/compact undo`
        // has to wait for the turn like `/compact`, and the queue must hold
        // the row's spelling.
        let cmd = match crate::tui::command_families::normalize_command_line(&cmd) {
            crate::tui::command_families::CommandLine::Row(line) => line,
            crate::tui::command_families::CommandLine::UnknownSubcommand { .. }
            | crate::tui::command_families::CommandLine::Passthrough(_) => cmd,
        };
        let command = cmd.split_whitespace().next().unwrap_or_default();
        let immediate_while_busy = slash_command_is_ui_only(command);
        if self.is_agent_busy() && !immediate_while_busy || command_needs_async(command) {
            let priority = if matches!(command, "/compact" | "/cmp") {
                CommandPriority::High
            } else {
                CommandPriority::Normal
            };
            self.command_queue()
                .push(QueuedCommand::SlashCommand(cmd), priority);
        } else {
            self.handle_command(&cmd);
        }
    }

    pub(super) async fn process_next_queued_command(&mut self) {
        // A modal in front holds the orders, and only them: see
        // `queue_waits_for_the_modal`. It used to hold everything, so a message
        // left waiting while the agent worked sat in the queue until the person
        // closed whatever they had opened to read (03-12).
        if self.queue_waits_for_the_modal() {
            return;
        }
        // Most queued commands wait for AppStatus::Ready because they interact
        // with the active agent turn (e.g. /sync, /compact). A few don't — see
        // command_bypasses_ready_gate — and must drain even while busy, or they
        // get popped, re-queued by execute_or_queue_command, and never make
        // progress: an unbreakable loop for anything driving the TUI without
        // manually waiting for Ready.
        let next_bypasses_gate = matches!(
            self.command_queue().peek(),
            Some(QueuedCommand::SlashCommand(cmd))
                if command_bypasses_ready_gate(cmd.split_whitespace().next().unwrap_or_default())
        );
        // A message cannot leave while the server is restarting (`/server`
        // mode): popping it would only push it back with a fresh notice, over
        // and over, and shuffle the order of everything queued behind it. It
        // waits at the head of the queue for the watch to say the server is
        // back. Orders still drain — `/server off` is how someone in this state
        // gets out of it.
        let head_is_a_message = matches!(
            self.command_queue().peek(),
            Some(QueuedCommand::UserTurn { .. } | QueuedCommand::UserMessage(_))
        );
        if head_is_a_message && self.server_restart_wait().is_some() {
            return;
        }
        // The global `app.status` conflates every session. A background swarm
        // keeps it `Generating` even when the FOCUSED session is idle, which
        // stranded a member-completion wake on an idle coordinator until the
        // user typed (the "results dump on my next message" sighting). Carve out
        // exactly that case — `Generating` while the active session is genuinely
        // idle — and leave every other status (WaitingApproval, WaitingUserInput,
        // Error, Starting, Connecting) gating exactly as before.
        let active_idle = self
            .active_session()
            .map(|s| !s.is_agent_running && s.agent_host_tx.is_none())
            .unwrap_or(false)
            // A turn staged here, or still building its agent, is a turn that
            // has not started. Popping the next message now would stage a
            // second one over the build in flight: `start_pending_turn` holds
            // one build, the first would be dropped, and its turn would never
            // run. It used to take two fast keystrokes; Esc hands the whole
            // queue over at once, so it became the ordinary case (lote 177).
            && !self.has_pending_turn()
            && !self.has_pending_build();
        let blocked_by_status = !matches!(self.status, AppStatus::Ready)
            && !(matches!(self.status, AppStatus::Generating) && active_idle);
        // TRACE(swarm-wake): a wake (or any command) sat in the queue and was
        // NOT drained because the status gate is closed.
        if blocked_by_status && !next_bypasses_gate {
            if self.command_queue().peek().is_some() {
                let is_user_msg = matches!(
                    self.command_queue().peek(),
                    Some(QueuedCommand::UserMessage(_) | QueuedCommand::UserTurn { .. })
                );
                tracing::info!(
                    target: "swarm_wake",
                    app_status = ?self.status,
                    head_is_user_message = is_user_msg,
                    "queue drain BLOCKED by status gate ({} item(s) waiting)",
                    self.command_queue().len()
                );
            }
            return;
        }

        // What is at the head of this queue is this session's: an order typed
        // here, a message left here while the agent worked, a reminder, a note
        // the app composed for this agent. Nothing of another session's can be
        // in it — that was the cross-panel bookkeeping this queue replaced
        // (03-12) — so the drain goes straight to it.
        let Some(next) = self.command_queue().pop() else {
            return;
        };

        match next {
            QueuedCommand::SlashCommand(cmd) => self.handle_command_async(&cmd).await,
            QueuedCommand::UserMessage(message) => {
                // Like `UserTurn` below: send the queued text and give back
                // whatever the person was composing. Rejecting a tool with a
                // reason queues one of these, and the half-written message
                // used to be overwritten by it and lost (2026-10-02).
                let composing = self.active_session_mut().map(|s| {
                    let input = std::mem::replace(&mut s.input, message);
                    s.input_cursor = s.input.len();
                    input
                });
                self.handle_submit().await;
                if let (Some(input), Some(s)) = (composing, self.active_session_mut()) {
                    s.input_cursor = input.len();
                    s.input = input;
                }
            }
            QueuedCommand::UserTurn {
                text,
                images,
                citations,
            } => {
                // Submit the queued turn with ITS images and citations, and
                // give back whatever the person was composing meanwhile
                // untouched.
                let composing = self.active_session_mut().map(|s| {
                    let input = std::mem::replace(&mut s.input, text);
                    let pasted = std::mem::replace(&mut s.pending_images, images);
                    let cited = std::mem::replace(&mut s.pending_citations, citations);
                    s.input_cursor = s.input.len();
                    (input, pasted, cited)
                });
                self.handle_submit().await;
                if let (Some((input, pasted, cited)), Some(s)) =
                    (composing, self.active_session_mut())
                {
                    s.input_cursor = input.len();
                    s.input = input;
                    s.pending_images = pasted;
                    s.pending_citations = cited;
                }
            }
            QueuedCommand::Reminder { id, text, images } => {
                // Still in the queue means the model never read it mid-turn
                // (the turn was cancelled, or ended before the next call), so
                // it goes out as the ordinary message it is. Out of the box
                // first, or the next turn would deliver it twice.
                self.withdraw_reminder(&id);
                let composing = self.active_session_mut().map(|s| {
                    let input = std::mem::replace(&mut s.input, text);
                    let pasted = std::mem::replace(&mut s.pending_images, images);
                    s.input_cursor = s.input.len();
                    (input, pasted)
                });
                self.handle_submit().await;
                if let (Some((input, pasted)), Some(s)) = (composing, self.active_session_mut()) {
                    s.input_cursor = input.len();
                    s.input = input;
                    s.pending_images = pasted;
                }
            }
        }
    }

}

#[cfg(test)]
mod tool_rejection_queue_drain_tests {
    use crate::tui::App;
    use blazer_core::command_queue::{CommandPriority, QueuedCommand};

    // Regression check for a long-standing reported bug (blazer_pending_fixes,
    // 2026-06-04): rejecting a tool queues the redirect text as a HIGH-priority
    // QueuedCommand::UserMessage and sets status back to Ready, but the user
    // observed the agent staying parked — needing a second manual message to
    // "wake it up". Reading the current code: process_next_queued_command()
    // only requires status == Ready (set synchronously by the rejection
    // handler) and is called unconditionally at the top of every run-loop
    // iteration — nothing here looked broken. This test exercises the REAL
    // drain path end-to-end (not just the gating logic in isolation) to
    // confirm rather than assume.
    #[tokio::test]
    async fn queued_user_message_drains_and_reaches_handle_submit() {
        let mut app = App::default();
        app.status = crate::tui::AppStatus::Ready;
        app.command_queue().push(
            QueuedCommand::UserMessage("No uses esa herramienta. test reason".into()),
            CommandPriority::High,
        );

        app.process_next_queued_command().await;

        assert!(
            app.command_queue().is_empty(),
            "the queued rejection-redirect message was never drained"
        );
        let reached_handle_submit = app
            .active_session()
            .map(|s| {
                s.messages
                    .iter()
                    .any(|m| m.content.contains("No uses esa herramienta"))
            })
            .unwrap_or(false);
        assert!(
            reached_handle_submit,
            "the queued message never reached handle_submit (pushed as a chat turn) \
             — the agent would stay parked exactly as the user reported"
        );
    }

    // Live 2026-10-02: rejecting a tool with a reason wiped the message the
    // person was halfway through writing.
    #[tokio::test]
    async fn a_queued_message_leaves_the_draft_being_written_alone() {
        let mut app = App::default();
        app.status = crate::tui::AppStatus::Ready;
        if let Some(s) = app.active_session_mut() {
            s.input = "estaba escribiendo esto".into();
            s.input_cursor = s.input.len();
        }
        app.command_queue().push(
            QueuedCommand::UserMessage("No uses esa herramienta. motivo".into()),
            CommandPriority::High,
        );
        app.process_next_queued_command().await;
        let s = app.active_session().unwrap();
        assert!(
            s.messages.iter().any(|m| m.content.contains("motivo")),
            "the reason was sent"
        );
        assert_eq!(s.input, "estaba escribiendo esto", "the draft is back");
        assert_eq!(s.input_cursor, s.input.len());
    }
}

#[cfg(test)]
mod blank_notice_tests {
    use super::*;

    /// 03-12: justo después de `/model` apareció un aviso «System» vacío. Un
    /// aviso en blanco no dice nada y ocupa un renglón con una etiqueta que
    /// promete algo; la guarda vive en el camino que lo pinta, no en cada
    /// llamante (que construye el texto desde una condición).
    #[test]
    fn a_blank_notice_is_not_a_system_row() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        let Some(session_id) = app.active_session_id.clone() else {
            panic!("the app starts with a session");
        };

        app.push_system_message_to(&session_id, "   ");
        app.push_system_message_to(&session_id, "");
        app.push_system_message_to(&session_id, "\n\t ");

        let blank = app
            .active_session()
            .expect("the session is there")
            .messages
            .iter()
            .filter(|message| matches!(message.role, MessageRole::System))
            .filter(|message| message.content.trim().is_empty())
            .count();
        assert_eq!(blank, 0, "no blank System row");
    }

    /// Y el aviso bueno de al lado sigue saliendo: la guarda es del vacío, no
    /// del camino.
    #[test]
    fn a_real_notice_still_lands() {
        let mut app = App::default();
        let Some(session_id) = app.active_session_id.clone() else {
            panic!("the app starts with a session");
        };
        app.push_system_message_to(&session_id, "hola");
        assert!(app
            .active_session()
            .expect("the session is there")
            .messages
            .iter()
            .any(|message| matches!(message.role, MessageRole::System) && message.content == "hola"));
    }
}

#[cfg(test)]
mod queue_and_the_modal_in_front_tests {
    use crate::tui::App;
    use crate::tui::AppStatus;
    use blazer_core::command_queue::{CommandPriority, QueuedCommand};

    /// A modal that opens without I/O and answers none of the queue's keys.
    fn with_a_modal_in_front() -> App {
        let mut app = App::default();
        app.status = AppStatus::Ready;
        app.modal = Some(crate::tui::modals::AppModal::ImagePreview(
            "/tmp/captura.png".into(),
        ));
        app
    }

    /// Reported 03-12: with a modal open the queue did not drain at all, so a
    /// message left waiting while the agent worked sat there until the person
    /// closed the modal. A message is not on the modal's tab — it goes to the
    /// conversation behind it — so it leaves.
    #[tokio::test]
    async fn a_message_at_the_head_goes_out_behind_the_modal() {
        let mut app = with_a_modal_in_front();
        app.command_queue().push(
            QueuedCommand::UserTurn {
                text: "revisa el informe".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );

        app.process_next_queued_command().await;

        assert!(
            app.command_queue().is_empty(),
            "the message left the queue while the modal stayed open"
        );
        assert!(app.modal.is_some(), "the modal is still the one in front");
        let sent = app
            .active_session()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.content == "revisa el informe");
        assert!(sent, "the message reached the conversation behind it");
    }

    /// An order does wait for the modal: most of them open a modal of their
    /// own, and one landing on top of the one being read would eat it.
    #[tokio::test]
    async fn an_order_waits_for_the_modal_to_close() {
        let mut app = with_a_modal_in_front();
        app.lang = crate::tui::i18n::lang_es();
        app.command_queue().push(
            QueuedCommand::SlashCommand("/lang en".into()),
            CommandPriority::Normal,
        );

        app.process_next_queued_command().await;

        assert_eq!(
            app.command_queue().len(),
            1,
            "the order waited for the modal to close"
        );
        assert_eq!(app.lang, crate::tui::i18n::lang_es(), "it did not run");

        app.modal = None;
        app.process_next_queued_command().await;

        assert!(app.command_queue().is_empty(), "closing it lets it go");
        assert_eq!(app.lang, crate::tui::i18n::lang_en(), "and it ran");
    }

    /// The status bar says why nothing left: otherwise «N en cola» over a modal
    /// reads as a broken queue.
    #[test]
    fn the_bar_says_the_order_is_waiting_for_the_modal() {
        let mut app = with_a_modal_in_front();
        app.command_queue().push(
            QueuedCommand::SlashCommand("/lang en".into()),
            CommandPriority::Normal,
        );
        let hint = super::super::chrome::shortcut_text_for_tests(&app);
        assert!(
            hint.contains("modal"),
            "the bar names the reason: {hint:?}"
        );

        app.modal = None;
        let hint = super::super::chrome::shortcut_text_for_tests(&app);
        assert!(
            !hint.contains("modal"),
            "with no modal there is nothing to wait for: {hint:?}"
        );
    }

    /// The line the bar borrows exists in both languages, or one of them reads
    /// `{missing: queue-modal-hint}` at the exact moment it has to explain
    /// itself.
    #[test]
    fn the_modal_reason_is_written_in_both_languages() {
        for lang in [crate::tui::i18n::lang_es(), crate::tui::i18n::lang_en()] {
            let text = crate::tui::i18n::t_simple(&lang, "queue-modal-hint").to_string();
            assert!(
                !text.contains("missing:"),
                "queue-modal-hint is not translated: {text:?}"
            );
            assert!(text.contains("modal"), "it names the modal: {text:?}");
        }
    }
}

#[cfg(test)]
mod queued_image_tests {
    use crate::tui::App;
    use blazer_common::llm::ImageAttachment;

    fn busy_app_with_a_pasted_image() -> App {
        let mut app = App::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let session = app.active_session_mut().unwrap();
        // The focused agent is mid-turn, so a new message has to queue.
        session.agent_host_tx = Some(tx);
        session.input = "mira esto [Image 1]".into();
        session.input_cursor = session.input.len();
        session.pending_images.push(ImageAttachment {
            path: "/tmp/queued.png".into(),
            mime_type: "image/png".into(),
        });
        std::mem::forget(_rx);
        app
    }

    // Reported 2026-09-23/27: a message queued while the agent worked was
    // sent with its `[Image 1]` marker but without the image. The queue only
    // stored the text; the images had already been taken off the session.
    #[tokio::test]
    async fn a_queued_message_is_sent_with_its_image() {
        let mut app = busy_app_with_a_pasted_image();
        app.handle_submit().await;
        assert!(
            app.active_session().unwrap().pending_images.is_empty(),
            "the image must travel with the queued message, not wait on the session"
        );

        // The agent finishes; the queue drains into a real turn.
        app.active_session_mut().unwrap().agent_host_tx = None;
        app.status = crate::tui::AppStatus::Ready;
        app.process_next_queued_command().await;

        let sent = app
            .active_session()
            .unwrap()
            .messages
            .iter()
            .rev()
            .find(|m| m.content.contains("mira esto"))
            .expect("the queued message was sent");
        assert_eq!(sent.attachments.len(), 1, "sent without its image");
    }

    // Same report: recalling the queue (Ctrl+Shift+T) brought back the text
    // alone.
    #[tokio::test]
    async fn recalling_a_queued_message_brings_its_image_back() {
        let mut app = busy_app_with_a_pasted_image();
        app.handle_submit().await;
        app.active_session_mut().unwrap().input.clear();

        assert!(app.queue_next_command_into_input());

        let session = app.active_session().unwrap();
        assert!(session.input.contains("mira esto [Image 1]"));
        assert_eq!(
            session.pending_images.len(),
            1,
            "the image did not come back"
        );
        assert_eq!(session.pending_images[0].path, "/tmp/queued.png");
    }
}

#[cfg(test)]
mod push_message_scroll_tests {
    use crate::tui::App;

    // Reported live 2026-07-01: a long user message's tail rendered off-screen
    // right after sending, with no manual scrolling involved — the chat pane's
    // only "follow to bottom" mechanism (render/chat.rs) compares the current
    // scroll to LAST FRAME's max_scroll and silently stops following if that
    // ever falls even one line short. push_user_message/push_system_message
    // now force scroll_offset to the usize::MAX sentinel (same one
    // app_history.rs uses when loading a session), so the next render always
    // shows the new content regardless of prior scroll state.
    #[test]
    fn push_user_message_forces_scroll_to_bottom() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = 3; // simulate having scrolled up
        }
        app.push_user_message("hola");
        assert_eq!(app.active_session().unwrap().scroll_offset, usize::MAX);
    }

    #[test]
    fn push_system_message_forces_scroll_to_bottom() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = 3;
        }
        app.push_system_message("aviso");
        assert_eq!(app.active_session().unwrap().scroll_offset, usize::MAX);
    }

    /// 2026-11-30: at startup in server mode the transcript showed a "System"
    /// row with nothing in it, between «Conectado al server…» and «Proveedor de
    /// esta sesión…». Whatever pushed it built the text from a condition and
    /// pushed it anyway; an empty notice is not a notice, so it never lands.
    #[test]
    fn an_empty_system_message_is_not_pushed() {
        let mut app = App::default();
        let before = app.active_session().unwrap().messages.len();
        app.push_system_message("");
        app.push_system_message("   \n\t ");
        assert_eq!(
            app.active_session().unwrap().messages.len(),
            before,
            "a blank row is noise between two real ones"
        );
    }

    /// The other half: the guard must not swallow a real notice.
    #[test]
    fn a_real_system_message_still_lands() {
        let mut app = App::default();
        let before = app.active_session().unwrap().messages.len();
        app.push_system_message("aviso");
        assert_eq!(app.active_session().unwrap().messages.len(), before + 1);
    }
}

#[cfg(test)]
mod routing_tests {
    use super::{command_bypasses_ready_gate, command_needs_async, slash_command_is_ui_only};

    #[test]
    fn ui_only_commands_skip_the_queue_while_busy() {
        // Reported live 2026-07-20: with the agent busy running a swarm,
        // `/provider` sat "En cola" instead of opening its picker. Pure-UI
        // commands must execute immediately while the agent works.
        for cmd in [
            "/provider",
            "/p",
            "/model",
            "/lm",
            "/agents",
            "/ag",
            "/models",
            "/mods",
            "/help",
            "/h",
            "/mode",
            "/m",
            "/effort",
            "/e",
            "/clear",
            "/c",
            "/sessions",
            "/ls",
            "/search",
            "/s",
        ] {
            assert!(slash_command_is_ui_only(cmd), "{cmd} must be UI-only");
        }
    }

    #[test]
    fn read_only_commands_skip_the_queue_while_busy() {
        // Reported live 2026-09-12: `/usage` queued behind a swarm run. It only
        // formats counters already held in memory — waiting for the turn to end
        // defeats the point of asking mid-run. Theme and language are repaints.
        for cmd in ["/usage", "/uso", "/theme", "/th", "/lang", "/language"] {
            assert!(slash_command_is_ui_only(cmd), "{cmd} must be UI-only");
            // Their arms live in the SYNC handler; flagging them async would
            // route them to a dispatcher with no arm for them.
            assert!(!command_needs_async(cmd), "{cmd} must not route to async");
        }
    }

    #[test]
    fn state_mutating_commands_still_queue_while_busy() {
        // /compact folds the running session, /sync moves session data and
        // /revert rewrites the history under the running turn's feet — those
        // genuinely have to wait for the turn.
        for cmd in ["/compact", "/cmp", "/sync", "/revert"] {
            assert!(!slash_command_is_ui_only(cmd), "{cmd} must NOT be UI-only");
        }
    }

    #[test]
    fn settings_commands_answer_instantly_while_busy() {
        // Requested 2026-10-21: a slash command answers INSTANTLY and is
        // launchable mid-generation; its effect lands on the next turn (the
        // agent is rebuilt per turn). `/server` here is "de server a directo"
        // — the exact case that used to sit "En cola". /goal and /ask answer
        // at once and queue only their MESSAGE: the message waits its turn,
        // the command never does.
        for cmd in [
            "/server",
            "/srv",
            "/apiformat",
            "/af",
            "/cost",
            "/spend",
            "/todo",
            "/todos",
            "/key",
            "/k",
            "/probe",
            "/pb",
            "/recap",
            "/rc",
            "/computer-use",
            "/cu",
            "/browser",
            "/br",
            "/exa",
            "/new",
            "/n",
            "/goal",
            "/g",
            "/ask",
            "/a",
            "/extras",
            "/ext",
            "/conectores",
            "/connectors",
            "/permisos",
            "/permissions",
            "/perm",
        ] {
            assert!(slash_command_is_ui_only(cmd), "{cmd} must be UI-only");
            // Their arms live in the SYNC handler; flagging them async would
            // route them to a dispatcher with no arm for them.
            assert!(!command_needs_async(cmd), "{cmd} must not route to async");
        }
    }

    #[test]
    fn skills_command_is_ui_only_and_reaches_the_sync_handler() {
        // `/skills` writes blazer-client.toml and prints one line; the running
        // turn's agent is already built, so queuing it behind the turn would
        // only make the user wait for nothing.
        for cmd in ["/skills", "/sk"] {
            assert!(slash_command_is_ui_only(cmd), "{cmd} must be UI-only");
            // Its arm lives in the SYNC handler — flagging it async would send
            // it to a dispatcher with no arm for it, the "cites the command but
            // does nothing" bug.
            assert!(!command_needs_async(cmd), "{cmd} must not route to async");
        }
    }

    #[test]
    fn status_command_is_ui_only_and_reaches_the_sync_handler() {
        // The session portrait only reads counters already held in memory —
        // same class as /usage: asking mid-run must not sit "En cola".
        for cmd in ["/status", "/st"] {
            assert!(slash_command_is_ui_only(cmd), "{cmd} must be UI-only");
            // Its arm lives in the SYNC handler; flagging it async would route
            // it to a dispatcher with no arm for it.
            assert!(!command_needs_async(cmd), "{cmd} must not route to async");
        }
    }

    #[test]
    fn context_commands_route_to_async_dispatcher() {
        // Regression: /context's handler lives only in handle_command_async. If the
        // router doesn't flag it, it falls through to the sync handler and does
        // nothing (the "cites the command but does nothing" bug).
        assert!(command_needs_async("/context"));
        assert!(command_needs_async("/ctx"));
    }

    #[test]
    fn maxoutput_commands_route_to_async_dispatcher() {
        // Same regression class as /context: /maxoutput's handler lives only in
        // handle_command_async, so the router must flag it.
        assert!(command_needs_async("/maxoutput"));
        assert!(command_needs_async("/mo"));
    }

    #[test]
    fn async_only_commands_flagged() {
        assert!(command_needs_async("/compact"));
        assert!(command_needs_async("/cmp"));
        assert!(command_needs_async("/mcp"));
    }

    #[test]
    fn sync_commands_not_flagged() {
        assert!(!command_needs_async("/clear"));
        assert!(!command_needs_async("/model"));
        assert!(!command_needs_async("/provider"));
        assert!(!command_needs_async("/help"));
    }

    #[test]
    fn context_commands_bypass_the_ready_gate() {
        // Regression 2026-07-02: /context always queues (command_needs_async is
        // true for it), and process_next_queued_command only drains the queue
        // once AppStatus::Ready — except for /login, which was already special-
        // cased to bypass that gate because it doesn't touch the running agent
        // turn. /context is the same class of command (pure local/server config
        // write) and had no such bypass, so re-submitting a queued /context while
        // the agent was still busy just pushed it back onto the queue forever —
        // an unbreakable loop for anything driving the TUI without knowing to
        // wait for AppStatus::Ready.
        assert!(command_bypasses_ready_gate("/context"));
        assert!(command_bypasses_ready_gate("/ctx"));
    }

    #[test]
    fn maxoutput_commands_bypass_the_ready_gate() {
        // Same class as /context: a pure local/server config write that must not
        // get stuck in the queue behind a busy agent turn.
        assert!(command_bypasses_ready_gate("/maxoutput"));
        assert!(command_bypasses_ready_gate("/mo"));
    }

    #[test]
    fn login_still_bypasses_the_ready_gate() {
        assert!(command_bypasses_ready_gate("/login"));
    }

    #[test]
    fn agent_interacting_commands_do_not_bypass_the_ready_gate() {
        assert!(!command_bypasses_ready_gate("/sync"));
        assert!(!command_bypasses_ready_gate("/compact"));
    }
}

#[cfg(test)]
mod rebuilt_transcript_tests {
    use crate::tui::App;
    use blazer_core::SessionEntry;

    /// The model's copy of a message carries the note naming each attachment's
    /// original file; the transcript keeps the person's own words, with the
    /// marker the chip is drawn from and no path. Both live in the same
    /// session file, so a reload must not pick the wrong one.
    #[test]
    fn a_reloaded_transcript_paints_the_marker_and_not_the_note() {
        use blazer_common::llm::{ChatMessage, ImageAttachment};

        let note = blazer_core::agent::attachment_paths_note(&[ImageAttachment::from_path(
            "/home/user/.blazer/sessions/abc/assets/esquema.png",
        )]);
        let model_copy = ChatMessage::with_images(
            "user",
            format!("mira el esquema [Image 1]{note}"),
            vec![ImageAttachment::from_path(
                "/home/user/.blazer/sessions/abc/assets/esquema.png",
            )],
        );
        let entries = vec![
            SessionEntry::TurnStart {
                ts: "2026-11-18T09:00:00Z".into(),
                turn: None,
            },
            SessionEntry::User {
                content: "mira el esquema [Image 1]".into(),
                ts: "2026-11-18T09:00:00Z".into(),
                kind: None,
            },
            SessionEntry::WireTurn {
                messages: vec![model_copy],
                ts: "2026-11-18T09:05:00Z".into(),
                appended: false,
                turn: None,
            },
        ];

        let messages =
            App::session_entries_to_chat_messages(&entries, &crate::tui::i18n::lang_es());

        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "mira el esquema [Image 1]");
        assert!(
            !messages[0].content.contains("→"),
            "the path is the model's, not the screen's: {}",
            messages[0].content
        );
    }

    // Live bug (2026-09-23): right after an emergency compaction the TUI
    // showed raw `<tool_call>{…}</tool_call>` text. That rung (and micro) are
    // the only paths that repaint the chat from the JSONL, whose assistant
    // text keeps the payloads the live stream had hidden.
    #[test]
    fn a_transcript_rebuilt_from_the_session_hides_tool_call_payloads() {
        let entries = vec![SessionEntry::Assistant {
            content: "Leo el fichero. <tool_call>{\"name\": \"read_file\", \"arguments\": {\"path\": \"a\"}}</tool_call>".into(),
            thinking: None,
            ts: "2026-09-23T01:30:00Z".into(),
            input_tokens: None,
            output_tokens: None,
            model: None,
            provider: None,
            kind: None,
        }];

        let messages =
            App::session_entries_to_chat_messages(&entries, &crate::tui::i18n::lang_es());

        assert_eq!(messages.len(), 1);
        assert!(
            !messages[0].content.contains("<tool_call>"),
            "got {:?}",
            messages[0].content
        );
        assert!(messages[0].content.starts_with("Leo el fichero."));
    }

    /// Same stored shape the live bug left on screen: prose, seven newlines,
    /// several calls. Rebuilt from the JSONL, the answer must end where the
    /// prose ends — no blank lines under it.
    #[test]
    fn a_transcript_rebuilt_from_the_session_has_no_blank_lines_under_the_answer() {
        let content = format!(
            "mientras leo el plan.\n\n\n\n\n\n\n{}",
            (0..3)
                .map(|i| format!(
                    "<tool_call>{{\"name\": \"read_file\", \"arguments\": {{\"path\": \"{i}\"}}}}</tool_call>"
                ))
                .collect::<String>()
        );
        let entries = vec![SessionEntry::Assistant {
            content,
            thinking: None,
            ts: "2026-11-13T17:18:00Z".into(),
            input_tokens: None,
            output_tokens: None,
            model: None,
            provider: None,
            kind: None,
        }];

        let messages =
            App::session_entries_to_chat_messages(&entries, &crate::tui::i18n::lang_es());

        assert_eq!(messages[0].content, "mientras leo el plan.");
    }
}

#[cfg(test)]
mod new_session_reset_tests {
    use crate::tui::App;
    use blazer_core::todo::{TodoItem, TodoPriority, TodoStatus, TodoStore};

    fn todo(title: &str) -> TodoItem {
        TodoItem {
            id: 1,
            title: title.into(),
            status: TodoStatus::Pending,
            priority: TodoPriority::Medium,
            created_at: 0,
            completed_at: None,
        }
    }

    // Reported 2026-11-11: /new on an idle session reused its state but kept
    // painting the previous conversation's todo list. On disk the list still
    // belongs to the old session, so only the in-memory copy may go.
    #[test]
    fn a_new_conversation_starts_without_the_previous_todo_list() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = TodoStore::new(dir.path());

        let mut app = App::default();
        let old_key = app.active_session_id.clone().expect("default session");
        app.active_session_mut().unwrap().todos = vec![todo("lo de antes")];

        let mut list = store.create(&old_key, "Blazer").unwrap();
        list.create("tarea vieja".into(), TodoPriority::Medium);
        store.save(&list, &old_key).unwrap();

        app.start_new_session(None);

        assert!(
            app.active_session().unwrap().todos.is_empty(),
            "the previous conversation's todo list is still painted"
        );
        let on_disk = store
            .hooked_by(&old_key)
            .expect("the old list must stay hooked to the old session");
        assert_eq!(on_disk.read().len(), 1, "the disk list was touched");
        assert_eq!(store.all().len(), 1, "the disk list was removed");
    }
}

#[cfg(test)]
mod queued_message_per_session_tests {
    use crate::tui::session_state::TuiSessionState;
    use crate::tui::{App, AppStatus};
    use blazer_core::command_queue::{CommandPriority, QueuedCommand};
    use blazer_core::MailboxHub;
    use std::sync::Arc;
    use tempfile::TempDir;

    fn state_with_canonical_id(
        key: &str,
        session_id: &blazer_core::AgentSessionId,
    ) -> TuiSessionState {
        let mut state = TuiSessionState::new(key.to_string());
        let now = chrono::Utc::now().to_rfc3339();
        state.session = Some(blazer_core::SessionIndexEntry {
            id: session_id.to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: now.clone(),
            last_updated: now,
        });
        state
    }

    /// A coordinator and one of its swarm members, both with an on-disk id so
    /// the member's mailbox can be read.
    fn coordinator_and_member() -> (
        App,
        TempDir,
        Arc<MailboxHub>,
        blazer_core::AgentSessionId,
        blazer_core::AgentSessionId,
    ) {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::for_root(root.path()).unwrap();
        let coordinator_id = blazer_core::AgentSessionId::new();
        let member_id = blazer_core::AgentSessionId::new();
        let mut app = App::default();
        app.sessions.clear();
        app.sessions.insert(
            "coord".into(),
            state_with_canonical_id("coord", &coordinator_id),
        );
        let mut member = state_with_canonical_id("member", &member_id);
        member.is_subagent = true;
        member.parent_session_id = Some("coord".into());
        app.sessions.insert("member".into(), member);
        app.active_session_id = Some("coord".into());
        app.attach_mailbox_hub(hub.clone());
        (app, root, hub, coordinator_id, member_id)
    }

    /// Reported 03-12 with screenshots: a message left waiting while the
    /// coordinator works came along to whichever session the person looked at
    /// next — it showed in that composer's queue rows as «esperando al chat
    /// principal» («si dejo encolado algo, se viene conmigo»). The queue is the
    /// session's: what is waiting for one agent is invisible everywhere else,
    /// and each message goes out in the chat it was typed in.
    #[tokio::test]
    async fn a_message_left_in_one_session_never_shows_up_in_another() {
        let (mut app, _root, _hub, _coordinator_id, _member_id) = coordinator_and_member();
        app.status = AppStatus::Generating;
        {
            let coordinator = app.active_session_mut().unwrap();
            coordinator.is_agent_running = true;
            coordinator.input = "revisa el informe".into();
            coordinator.input_cursor = coordinator.input.len();
        }
        app.handle_submit().await;
        assert_eq!(
            app.sessions["coord"].command_queue.len(),
            1,
            "busy: it waits in the coordinator's queue"
        );

        // Alt+W: the person looks at the idle member while the coordinator
        // keeps working.
        app.active_session_id = Some("member".into());

        assert!(
            app.sessions["member"].command_queue.is_empty(),
            "the member has nothing waiting: the queue is the session's"
        );
        assert!(
            app.queued_command_previews(3).is_empty(),
            "nothing of the coordinator's queue is visible here: {:?}",
            app.queued_command_previews(3)
        );
        assert!(
            !app.queue_next_command_into_input(),
            "Ctrl+T must not pull another session's message into this composer"
        );
        assert!(
            app.sessions["member"].input.is_empty(),
            "this composer is the member's: {:?}",
            app.sessions["member"].input
        );
        app.process_next_queued_command().await;
        assert!(
            app.sessions["member"].messages.is_empty(),
            "the member must not be handed the coordinator's note"
        );

        // Back in the coordinator it is still waiting, ready to go out there.
        assert_eq!(
            app.sessions["coord"].command_queue.len(),
            1,
            "and the message waited in its own chat"
        );
        app.active_session_id = Some("coord".into());
        assert_eq!(
            app.queued_command_previews(3),
            ["revisa el informe"],
            "shown where it was typed"
        );
    }

    /// The queue rows of one session never show another's.
    #[test]
    fn the_queue_rows_show_only_the_session_in_front() {
        let (mut app, _root, _hub, _coordinator_id, _member_id) = coordinator_and_member();
        app.sessions["coord"].command_queue.push(
            QueuedCommand::UserTurn {
                text: "revisa el informe".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );

        app.active_session_id = Some("member".into());
        assert!(app.queued_command_previews(3).is_empty());

        app.active_session_id = Some("coord".into());
        assert_eq!(app.queued_command_previews(3), ["revisa el informe"]);
    }

    /// …and when the person is back in the coordinator and it is free, the
    /// message goes out there, as a user message, once.
    #[tokio::test]
    async fn it_goes_out_in_its_own_chat_when_it_is_free_again() {
        let (mut app, _root, hub, _coordinator_id, member_id) = coordinator_and_member();
        app.sessions["coord"].command_queue.push(
            QueuedCommand::UserTurn {
                text: "revisa el informe".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );

        app.active_session_id = Some("member".into());
        app.process_next_queued_command().await;
        assert_eq!(
            app.sessions["coord"].command_queue.len(),
            1,
            "looking elsewhere drains nothing of the coordinator's"
        );

        app.active_session_id = Some("coord".into());
        app.status = AppStatus::Ready;
        app.process_next_queued_command().await;

        assert!(
            app.sessions["coord"].command_queue.is_empty(),
            "it left the queue"
        );
        let delivered = app.sessions["coord"]
            .messages
            .iter()
            .filter(|message| message.content == "revisa el informe")
            .count();
        assert_eq!(delivered, 1, "once, in its own chat");
        assert!(
            hub.claim_next(&member_id).unwrap().is_none(),
            "still nothing for the member"
        );
    }

    /// A note typed in a member's own panel keeps going to that member.
    #[tokio::test]
    async fn a_message_typed_in_a_member_panel_still_goes_to_that_member() {
        let (mut app, _root, hub, _coordinator_id, member_id) = coordinator_and_member();
        app.active_session_id = Some("member".into());
        app.status = AppStatus::Ready;
        app.sessions["member"].command_queue.push(
            QueuedCommand::UserTurn {
                text: "hazlo así".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );

        app.process_next_queued_command().await;

        let direct = hub
            .claim_next(&member_id)
            .unwrap()
            .expect("the member's mailbox");
        assert_eq!(direct.event().body, "hazlo así");
        assert!(app.sessions["member"].command_queue.is_empty());
        // Painted the moment it is sent: it is the person's message in the
        // panel it was typed in, even though the member starts it later.
        let painted = app.sessions["member"]
            .messages
            .last()
            .expect("the person's message must be visible in the panel");
        assert_eq!(painted.content, "hazlo así");
        assert!(matches!(painted.role, blazer_common::MessageRole::User));
    }

    /// A panel's queue is its own and dies with it: there is no cross-panel
    /// waiting room any more, so nothing of a closed session is handed to the
    /// one in front — the words are not dropped into another composer either.
    #[tokio::test]
    async fn a_panel_that_closed_takes_its_queue_with_it() {
        let (mut app, _root, hub, _coordinator_id, member_id) = coordinator_and_member();
        app.sessions["member"].command_queue.push(
            QueuedCommand::UserTurn {
                text: "no lo pierdas".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );
        app.sessions.remove("member");
        app.active_session_id = Some("coord".into());
        app.status = AppStatus::Ready;

        app.process_next_queued_command().await;

        let coord = &app.sessions["coord"];
        assert!(coord.command_queue.is_empty(), "nothing was handed over");
        assert!(
            coord.messages.is_empty(),
            "the closed panel's words are not sent by another: {:?}",
            coord.messages.iter().map(|m| &m.content).collect::<Vec<_>>()
        );
        assert!(coord.input.is_empty(), "nor dropped in its composer");
        assert!(hub.claim_next(&member_id).unwrap().is_none());
    }

    /// An order keeps its panel too: `/lang` left waiting in the coordinator
    /// cannot run while the member's panel is on screen, and it runs in the
    /// coordinator when that panel is back in front.
    ///
    /// The audit of 03-12 asked for `push_from` on `QueuedCommand::SlashCommand`
    /// because the queue was one for the whole app. Lote 56 removed the origin
    /// with the shared queue (`782d7273`, `c39e7c4a`): what waits in a session's
    /// queue is that session's, orders included. This is the guard for the
    /// order half, which lote 56's own tests did not cover.
    #[tokio::test]
    async fn a_queued_order_runs_in_the_chat_it_was_typed_in() {
        let (mut app, _root, _hub, _coordinator_id, _member_id) = coordinator_and_member();
        app.lang = crate::tui::i18n::lang_es();
        app.status = AppStatus::Generating;
        app.active_session_mut().unwrap().is_agent_running = true;
        app.sessions["coord"].command_queue.push(
            QueuedCommand::SlashCommand("/lang en".into()),
            CommandPriority::Normal,
        );
        assert_eq!(
            app.sessions["coord"].command_queue.len(),
            1,
            "the order waits in the coordinator's queue"
        );

        // Alt+W to the idle member while the coordinator keeps working.
        app.active_session_id = Some("member".into());
        app.process_next_queued_command().await;
        assert_eq!(
            app.lang,
            crate::tui::i18n::lang_es(),
            "another panel's order must not run here"
        );
        assert_eq!(
            app.sessions["coord"].command_queue.len(),
            1,
            "and it is still waiting where it was typed"
        );

        app.active_session_id = Some("coord".into());
        app.status = AppStatus::Ready;
        app.process_next_queued_command().await;
        assert_eq!(
            app.lang,
            crate::tui::i18n::lang_en(),
            "it ran in its own chat"
        );
        assert!(app.sessions["coord"].command_queue.is_empty());
    }

    /// A wake the app composes itself is queued in the session it is aimed at
    /// and drains there, like any order.
    #[tokio::test]
    async fn a_wake_the_app_composed_drains_like_any_order() {
        let (mut app, _root, _hub, _coordinator_id, _member_id) = coordinator_and_member();
        app.active_session_id = Some("member".into());
        app.status = AppStatus::Ready;
        app.sessions["member"].command_queue.push(
            QueuedCommand::UserMessage("[wake] el miembro ha terminado".into()),
            CommandPriority::High,
        );

        app.process_next_queued_command().await;

        assert!(
            app.sessions["member"].command_queue.is_empty(),
            "the wake left its own queue"
        );
    }
}

#[cfg(test)]
mod turn_failed_notice_tests {
    use super::App;
    use crate::tui::i18n::{lang_en, lang_es};

    /// A turn that died of a 429, as the agent loop hands it over: the
    /// provider's words, Blazer's English label and the two-language advice.
    const RATE_LIMITED: &str = "Retry in 30s. HTTP 429 (rate limit / quota): too many \
requests\n\nEl proveedor limita el ritmo: espera 30 s o cambia de modelo con /model. / The \
provider is rate-limiting: wait 30 s, or switch model with /model.";

    /// Lote 205 (decision 17.1): the label and the advice are in the language of
    /// the screen, never English with both languages in the same sentence.
    #[test]
    fn the_label_and_the_advice_are_said_in_the_language_of_the_screen() {
        let es = App::turn_failed_notice(&lang_es(), RATE_LIMITED);
        assert!(es.contains("límite de ritmo o cuota"), "{es}");
        assert!(es.contains("espera 30 s"), "{es}");
        assert!(!es.contains("rate limit / quota"), "no English label: {es}");
        assert!(
            !es.contains(" / The provider"),
            "one language, not two: {es}"
        );

        let en = App::turn_failed_notice(&lang_en(), RATE_LIMITED);
        assert!(en.contains("rate limit or quota"), "{en}");
        assert!(en.contains("wait 30 s"), "{en}");
        assert!(!en.contains("limita el ritmo"), "no Spanish advice: {en}");
    }

    /// What the provider said is not reworded, and the status stays where it
    /// was: only Blazer's own two sentences are replaced.
    #[test]
    fn the_providers_own_words_stay_where_they_were() {
        let es = App::turn_failed_notice(&lang_es(), RATE_LIMITED);
        assert!(es.contains("HTTP 429"), "{es}");
        assert!(es.contains("too many requests"), "{es}");
        assert!(es.contains("Retry in 30s."), "{es}");
    }

    /// A failure that never carried a label keeps its words and gains nothing.
    #[test]
    fn a_failure_without_a_label_is_not_reworded() {
        let es = App::turn_failed_notice(&lang_es(), "connection refused");
        assert!(es.contains("connection refused"), "{es}");
        assert!(es.contains("No se ha podido completar el turno"), "{es}");
    }
}

#[cfg(test)]
mod cut_mark_tests {
    use super::App;
    use crate::tui::i18n::{lang_en, lang_es};
    use blazer_common::{ChatMessage, MessageRole};

    fn cut(kind: &str, content: &str) -> ChatMessage {
        ChatMessage {
            id: "m1".to_string(),
            role: MessageRole::Assistant,
            content: content.to_string(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: Some(kind.to_string()),
            timestamp: chrono::Utc::now(),
        }
    }

    /// Lote 219: the transcript keeps the mark in English because the model
    /// reads it back; the screen says it in the language the person reads,
    /// which is what the `kind` the entry carries is for.
    #[test]
    fn a_cut_turn_is_said_in_the_language_of_the_screen() {
        let mut es = vec![cut(
            blazer_core::TURN_CUT_PROVIDER_KIND,
            &format!("El plan era revisar la caché.\n\n{}", blazer_core::TURN_CUT_PROVIDER_MARK),
        )];
        App::show_cut_marks_in_the_screen_language(&lang_es(), &mut es);
        assert!(
            es[0].content.trim_end().ends_with("_[Turno cortado: el proveedor falló.]_"),
            "{:?}",
            es[0].content
        );
        assert!(es[0].content.contains("El plan era revisar la caché."), "{:?}", es[0].content);
        assert!(!es[0].content.contains("Turn cut:"), "no English on the screen: {:?}", es[0].content);
        assert_eq!(es[0].kind, None, "the row is ordinary prose once it is worded");

        let mut en = vec![cut(
            blazer_core::TURN_CUT_OUTPUT_LIMIT_KIND,
            blazer_core::TURN_CUT_OUTPUT_LIMIT_MARK,
        )];
        App::show_cut_marks_in_the_screen_language(&lang_en(), &mut en);
        assert_eq!(en[0].content.trim(), "_[Turn cut: it ran out of output.]_");
    }

    /// A turn that was not cut is left exactly as it was: no kind, no rewording.
    #[test]
    fn an_ordinary_turn_is_left_alone() {
        let mut messages = vec![cut("", "La respuesta es 42.")];
        messages[0].kind = None;
        App::show_cut_marks_in_the_screen_language(&lang_es(), &mut messages);
        assert_eq!(messages[0].content, "La respuesta es 42.");
    }
}

#[cfg(test)]
mod supershell_notice_tests {
    use crate::tui::session_state::TuiSessionState;
    use crate::tui::App;
    use blazer_common::MessageRole;
    use blazer_core::tools::SuperShellEvent;

    fn child_session(id: &str, parent: &str) -> TuiSessionState {
        let mut s = TuiSessionState::new(id.to_string());
        s.is_subagent = true;
        s.parent_session_id = Some(parent.to_string());
        s
    }

    fn blocking(shell_id: &str, prompt_hint: &str) -> SuperShellEvent {
        SuperShellEvent::StdinBlocking {
            shell_id: shell_id.to_string(),
            prompt_hint: prompt_hint.to_string(),
            owner: None,
        }
    }

    /// Give `key` the canonical, persisted id an agent is built with, which is
    /// not the id its panel is keyed by.
    fn set_canonical_id(state: &mut TuiSessionState, canonical: &str) {
        let now = chrono::Utc::now().to_rfc3339();
        state.session = Some(blazer_core::SessionIndexEntry {
            id: canonical.to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: now.clone(),
            last_updated: now,
        });
    }

    /// A shell's owner is reported by the tool executor, which knows its session
    /// by the canonical id the agent was built with. Panels are keyed by an id
    /// of their own — they differ even for the first session of an app — so the
    /// notice has to be resolved to its panel instead of looked up as one:
    /// otherwise every notice is dropped and the feature never fires.
    #[test]
    fn a_notice_finds_its_panel_through_the_canonical_session_id() {
        let mut app = App::default();
        let key = app
            .active_session_id
            .clone()
            .expect("default active session");
        let canonical = "6d1b7b0e-0000-4000-8000-000000000001";
        {
            let mut session = TuiSessionState::new(key.clone());
            set_canonical_id(&mut session, canonical);
            app.sessions.insert(key.clone(), session);
        }

        let wake =
            app.note_supershell_event(&blocking("shell-4", "Continue? [Y/n]"), Some(canonical));

        assert!(wake, "the shell's owner is this panel's agent");
        assert_eq!(
            app.sessions[&key].messages.len(),
            1,
            "the notice lands in the panel whose agent owns the shell"
        );
        assert_eq!(
            app.sessions[&key].pending_runtime_notes.len(),
            1,
            "and the wake-up leaves its note behind"
        );
    }

    /// Reported live 14-11: a `git add -p` started by a sub-agent announced
    /// "esperando entrada: Stage this hunk…" in the COORDINATOR's panel and told
    /// it to answer with SuperShellWrite — a shell it does not own and cannot
    /// write to. The notice belongs to the agent that owns the shell.
    #[test]
    fn a_child_shell_notice_reaches_the_child_and_not_the_parent() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");
        app.sessions
            .insert("sub-a".into(), child_session("sub-a", &coordinator));

        let wake =
            app.note_supershell_event(&blocking("shell-7", "Stage this hunk?"), Some("sub-a"));

        assert!(
            !wake,
            "a child's shell must not start a turn on the coordinator"
        );
        assert!(
            app.sessions[&coordinator].messages.is_empty(),
            "the coordinator's panel must stay clean: {:?}",
            app.sessions[&coordinator]
                .messages
                .iter()
                .map(|m| &m.content)
                .collect::<Vec<_>>()
        );
        let child = &app.sessions["sub-a"].messages;
        assert_eq!(child.len(), 1, "the child gets one notice");
        assert!(child[0].content.contains("Stage this hunk?"));
    }

    /// Reported live 15-11: the same notice showed twice in the panel, once as
    /// System and once as "You" — the wake-up was typed into the composer and
    /// submitted as if the person had written it.
    #[test]
    fn a_notice_is_one_system_message_and_never_a_user_turn() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");

        let wake = app.note_supershell_event(
            &blocking("shell-1", "[sudo] password: "),
            Some(&coordinator),
        );

        assert!(wake, "the owner's own shell must still wake it");
        let messages = &app.sessions[&coordinator].messages;
        assert_eq!(messages.len(), 1, "the notice must appear exactly once");
        assert!(
            matches!(messages[0].role, MessageRole::System),
            "a notice is the system's, not the person's: {:?}",
            messages[0].role
        );
    }

    /// Reported live 15-11: notices arrived with raw SGR codes and, when a
    /// full-screen program was running, a whole screen of box drawing, because
    /// such a program repaints without newlines and the log has no line to cut.
    #[test]
    fn a_screenful_of_escape_codes_reaches_the_panel_clean_and_short() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");
        let screen = format!("\x1b[1;34m{}\x1b[0m Enter passphrase:", "░▒▓█".repeat(2000));

        app.note_supershell_event(&blocking("shell-2", &screen), Some(&coordinator));

        let content = &app.sessions[&coordinator].messages[0].content;
        assert!(
            !content.contains('\x1b'),
            "escape sequences must not reach the panel: {content:?}"
        );
        assert_eq!(content.lines().count(), 1, "one line: {content:?}");
        assert!(
            content.chars().count() < 400,
            "the notice must be clamped, got {} chars",
            content.chars().count()
        );
        assert!(
            content.contains("Enter passphrase:"),
            "the readable tail is what matters: {content:?}"
        );
    }

    /// A wake-up is a turn on an agent that was built AFTER the shell started,
    /// so the shell's injection channel is gone: without the note on the
    /// session, the agent wakes with no idea which shell is waiting or how to
    /// answer it.
    #[test]
    fn a_wake_up_leaves_the_agent_a_note_naming_its_shell() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");

        let wake = app.note_supershell_event(
            &blocking("shell-7", "Stage this hunk [y,n,q,a,d]?"),
            Some(&coordinator),
        );

        assert!(wake);
        let notes = app.sessions[&coordinator].pending_runtime_notes.clone();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("shell-7"), "{:?}", notes[0]);
        assert!(notes[0].contains("Stage this hunk"), "{:?}", notes[0]);
        assert!(notes[0].contains("SuperShellWrite"), "{:?}", notes[0]);
    }

    /// A child's shell is not the coordinator's to answer, so nothing is
    /// queued for the coordinator's next turn either.
    #[test]
    fn a_child_notice_leaves_the_coordinator_nothing_to_do() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");
        app.sessions
            .insert("sub-a".into(), child_session("sub-a", &coordinator));

        let wake =
            app.note_supershell_event(&blocking("shell-7", "Stage this hunk?"), Some("sub-a"));

        assert!(!wake);
        assert!(
            app.sessions[&coordinator].pending_runtime_notes.is_empty(),
            "{:?}",
            app.sessions[&coordinator].pending_runtime_notes
        );
        // What the child does need is the note itself: the shell waits for it,
        // and nobody else can write to it.
        let child_notes = app.sessions["sub-a"].pending_runtime_notes.clone();
        assert_eq!(child_notes.len(), 1, "{child_notes:?}");
        assert!(child_notes[0].contains("shell-7"), "{:?}", child_notes[0]);
        assert!(
            child_notes[0].contains("Stage this hunk?"),
            "{:?}",
            child_notes[0]
        );
    }

    /// A watch-pattern match carries a matched line from the same log, so it
    /// needs the same treatment, and it wakes its owner just the same.
    #[test]
    fn a_watch_pattern_notice_is_clean_and_wakes_its_owner() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");

        let wake = app.note_supershell_event(
            &SuperShellEvent::WatchPatternMatched {
                shell_id: "shell-3".into(),
                pattern: "ERROR".into(),
                matched_line: "\x1b[31mERROR\x1b[0m compile failed".into(),
                owner: None,
            },
            Some(&coordinator),
        );

        assert!(wake);
        let messages = &app.sessions[&coordinator].messages;
        assert_eq!(messages.len(), 1);
        assert!(
            matches!(messages[0].role, MessageRole::System),
            "a notice is the system's, not the person's: {:?}",
            messages[0].role
        );
        assert!(
            !messages[0].content.contains('\x1b'),
            "{:?}",
            messages[0].content
        );
        assert!(messages[0].content.contains("compile failed"));
    }

    /// Reported 03-12: the same shell's notice («[SuperShell '…' is waiting for
    /// input. Prompt: 'bash-5.3$'…]») arrived as a System message every few
    /// minutes while the agent was busy with something else. The blocker
    /// detector fires again for as long as the prompt does not change, so the
    /// listener remembers what it already said: nothing changed, nothing new to
    /// say — no second notice, no second wake, no second note for the model.
    #[test]
    fn the_same_waiting_shell_is_announced_once() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");

        assert!(app.note_supershell_event(&blocking("shell-1", "bash-5.3$"), Some(&coordinator)));
        for _ in 0..3 {
            assert!(
                !app.note_supershell_event(&blocking("shell-1", "bash-5.3$"), Some(&coordinator)),
                "its state did not change: nothing to announce and nobody to wake"
            );
        }

        assert_eq!(
            app.sessions[&coordinator].messages.len(),
            1,
            "one notice, not four: {:?}",
            app.sessions[&coordinator]
                .messages
                .iter()
                .map(|m| &m.content)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            app.sessions[&coordinator].pending_runtime_notes.len(),
            1,
            "and one note for the model"
        );
    }

    /// A different prompt is a different state: that it is said.
    #[test]
    fn a_new_prompt_from_the_same_shell_is_announced() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");

        assert!(app.note_supershell_event(&blocking("shell-1", "bash-5.3$"), Some(&coordinator)));
        assert!(
            app.note_supershell_event(&blocking("shell-1", "[sudo] password: "), Some(&coordinator)),
            "the shell moved on to another prompt"
        );

        assert_eq!(app.sessions[&coordinator].messages.len(), 2);
        assert_eq!(app.sessions[&coordinator].pending_runtime_notes.len(), 2);
    }

    /// While the owner's agent is running, the note reaches it on its live
    /// channel — the notice is the model's, so it is not painted as «System» in
    /// the person's conversation (03-12). When the turn ends with the shell
    /// still waiting, that same state is shown to the person, once.
    #[test]
    fn a_notice_the_model_gets_on_its_channel_is_not_painted() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");
        app.sessions.get_mut(&coordinator).unwrap().is_agent_running = true;

        let wake = app.note_supershell_event(&blocking("shell-1", "bash-5.3$"), Some(&coordinator));

        assert!(!wake, "a running agent needs no separate wake-up");
        assert!(
            app.sessions[&coordinator].messages.is_empty(),
            "the model was told on its channel: {:?}",
            app.sessions[&coordinator]
                .messages
                .iter()
                .map(|m| &m.content)
                .collect::<Vec<_>>()
        );
        assert!(
            app.sessions[&coordinator].pending_runtime_notes.is_empty(),
            "the live channel carried it, not the next turn's notes"
        );

        // The turn ends. The shell is still waiting, and now nobody else can
        // tell the person.
        app.sessions.get_mut(&coordinator).unwrap().is_agent_running = false;
        let wake = app.note_supershell_event(&blocking("shell-1", "bash-5.3$"), Some(&coordinator));

        assert!(wake, "an idle agent is woken for the shell it owns");
        assert_eq!(
            app.sessions[&coordinator].messages.len(),
            1,
            "shown to the person exactly once"
        );
        assert_eq!(
            app.sessions[&coordinator].pending_runtime_notes.len(),
            1,
            "and its note left for the turn"
        );
    }
}

#[cfg(test)]
mod session_switch_tests {
    //! Moving between conversations: `/new`, Ctrl+Shift+N and the selector.
    //!
    //! A session's transcript, its owner lock and its stream belong to the
    //! conversation, not to whichever panel happens to be on screen. These
    //! tests pin that going somewhere else never takes any of the three with it.

    use crate::tui::test_env::HomeGuard;
    use crate::tui::{AgentMessage, App, AppModal, AppStatus, StreamingResponse};
    use blazer_common::MessageRole;
    use blazer_core::{SessionEntry, SessionIndexEntry, SessionStore};
    use std::path::Path;

    fn now() -> String {
        chrono::Utc::now().to_rfc3339()
    }

    fn index_entry(id: &str, title: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.to_string(),
            title: Some(title.to_string()),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: now(),
            last_updated: now(),
        }
    }

    fn assistant(content: &str) -> SessionEntry {
        SessionEntry::Assistant {
            content: content.to_string(),
            thinking: None,
            ts: now(),
            input_tokens: None,
            output_tokens: None,
            model: None,
            provider: None,
            kind: None,
        }
    }

    /// A session already on disk with a short conversation, the way the picker
    /// and `--resume` find one.
    fn seed_session(
        dir: &Path,
        id: &str,
        title: &str,
        ask: &str,
        answer: &str,
    ) -> SessionIndexEntry {
        let mut store = SessionStore::new_in_dir(dir, id).expect("session store");
        store.ensure_open().expect("open the session");
        store
            .append(&SessionEntry::User {
                content: ask.to_string(),
                ts: now(),
                kind: None,
            })
            .expect("append the question");
        store.append(&assistant(answer)).expect("append the answer");
        index_entry(id, title)
    }

    /// An `App` that started with no panel at all, then opened `entry` the way
    /// the selector does.
    fn app_with_open_session(entry: &SessionIndexEntry, dir: &Path) -> App {
        let mut app = App::default();
        app.sessions.clear();
        app.active_session_id = None;
        app.load_session_from_picker_entry_in_dir(entry, dir)
            .expect("open the session from the picker");
        app
    }

    /// A turn that failed comes back as the notice it was when it happened, not
    /// as something Blazer said, and with the reason instead of the JSON of two
    /// routers (10-12).
    #[tokio::test]
    async fn a_failed_turn_is_a_notice_after_a_reload_too() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let entry = seed_session(dir.path(), "failed", "Fallida", "¿sigues?", "Sigo.");
        let body = r#"the provider sent an error inside the stream: HTTP 400: {"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"error\":{\"code\":null,\"message\":\"Duplicate function_call_output for call_id 'c1'.\",\"param\":\"call_id\"}}"#;
        let mut store = SessionStore::new_in_dir(dir.path(), "failed").unwrap();
        let failed = SessionEntry::TurnFailed {
            message: body.into(),
            ts: "2026-12-10T12:45:00Z".into(),
        };
        store.append(&failed).unwrap();
        drop(store);

        let app = app_with_open_session(&entry, dir.path());
        let opened = &app.active_session().unwrap().messages;
        let repainted = App::session_entries_to_chat_messages(&[failed], &crate::tui::i18n::lang_es());
        for messages in [opened, &repainted] {
            let notice = messages
                .iter()
                .find(|message| message.content.contains("Duplicate function_call_output"))
                .expect("the person can still read why the turn died");
            assert!(matches!(notice.role, MessageRole::System), "{notice:?}");
            assert!(notice.content.contains("(HTTP 400)"), "{}", notice.content);
            assert!(!notice.content.contains('{'), "no JSON: {}", notice.content);
        }
    }

    /// The main reported case (Windows, 10-11): one conversation is answering, the
    /// person opens a new one to work on something else, and every event of the
    /// running turn — chunks, the end of the turn, its spend — is named by ITS
    /// session id. That is where it has to land. The new conversation cannot
    /// show a word of it, and coming back to the old one shows its whole
    /// transcript.
    #[test]
    fn a_turn_that_keeps_running_lands_in_its_own_session_and_on_its_own_file() {
        let _home = HomeGuard::new();
        let dir = App::local_sessions_dir();
        std::fs::create_dir_all(&dir).expect("sessions dir");
        let old = seed_session(&dir, "sesion-vieja", "La de antes", "hola", "qué tal");

        let mut app = app_with_open_session(&old, &dir);
        assert_eq!(app.active_session().unwrap().messages.len(), 2);

        // Working: the turn runs in this process, with its channel and its run
        // flag, exactly as `handle_submit_kind` leaves them.
        let (host_tx, _host_rx) = tokio::sync::mpsc::unbounded_channel();
        {
            let s = app.active_session_mut().unwrap();
            s.is_agent_running = true;
            s.agent_host_tx = Some(host_tx);
            s.streaming_response = Some(StreamingResponse::new());
        }
        app.status = AppStatus::Generating;

        app.handle_command("/new");

        let new_key = app.active_session_id.clone().expect("new session");
        assert_ne!(
            new_key, "sesion-vieja",
            "/new reused the panel of the session that is working"
        );

        // The rest of the turn arrives while the new conversation is on screen.
        app.handle_session_agent_message(
            "sesion-vieja",
            AgentMessage::ThinkingChunk("pienso".into()),
        );
        app.handle_session_agent_message(
            "sesion-vieja",
            AgentMessage::ResponseChunk("sigo trabajando".into()),
        );
        // A tool that was in flight when the person left, finishing now.
        app.sessions
            .get_mut("sesion-vieja")
            .unwrap()
            .active_tool_catalog
            .insert(
                "tool-1".to_string(),
                crate::tui::models::ToolStub {
                    tool_name: "read_file".into(),
                    args: serde_json::json!({ "path": "a.txt" }),
                },
            );
        app.handle_session_agent_message(
            "sesion-vieja",
            AgentMessage::ToolCompleted {
                tool_id: "tool-1".into(),
                result: blazer_core::protocol::ToolResult::ok("contenido"),
                parent_tool_id: None,
            },
        );
        app.handle_session_agent_message(
            "sesion-vieja",
            AgentMessage::LlmCallUsage {
                input_tokens: 1_200,
                output_tokens: 40,
                cached_input_tokens: None,
                cache_write_input_tokens: None,
            },
        );
        app.handle_session_agent_message(
            "sesion-vieja",
            AgentMessage::ResponseComplete {
                estimated_prompt_tokens: 0,
                tokens_used: 1_240,
                duration_ms: 900,
                estimated_context_tokens: 1_240,
                max_context_tokens: 200_000,
                compaction_trigger_tokens: 180_000,
                last_input_tokens: 1_200,
                last_output_tokens: 40,
                turn_input_tokens: 1_200,
                turn_output_tokens: 40,
                turn_cached_input_tokens: None,
                turn_cache_write_input_tokens: None,
                finish_reason: None,
            },
        );

        let running = &app.sessions["sesion-vieja"];
        let answer = running
            .messages
            .iter()
            .find(|m| {
                matches!(m.role, MessageRole::Assistant) && m.content.contains("sigo trabajando")
            })
            .unwrap_or_else(|| {
                panic!(
                    "the answer did not stay in the session that wrote it: {:?}",
                    running
                        .messages
                        .iter()
                        .map(|m| m.content.as_str())
                        .collect::<Vec<_>>()
                )
            });
        assert!(
            answer.tools.iter().any(|tool| {
                tool.tool_name == "read_file"
                    && matches!(
                        tool.status,
                        blazer_common::protocol::ToolStatus::Success { .. }
                    )
            }),
            "the tool that finished with the turn is missing from it: {:?}",
            answer
                .tools
                .iter()
                .map(|t| &t.tool_name)
                .collect::<Vec<_>>()
        );
        assert!(
            !running.is_agent_running,
            "the turn did not close on its own session"
        );
        assert!(
            !app.active_session()
                .unwrap()
                .messages
                .iter()
                .any(|m| m.content.contains("sigo trabajando")),
            "the answer leaked into the new conversation"
        );
        // The bill is the account's, not a panel's: the turn counts once.
        assert_eq!(app.spent_tokens.input, 1_200);

        // The agent writes its own transcript, as it does in production: the
        // turn goes to A's conversation.jsonl, and A stays A.
        let mut store = SessionStore::new_in_dir(&dir, "sesion-vieja").expect("store");
        store
            .append(&assistant("sigo trabajando desde A"))
            .expect("append the turn");
        store
            .append(&SessionEntry::ToolCall {
                name: "read_file".into(),
                args: serde_json::json!({ "path": "a.txt" }),
                result: "contenido".into(),
                ts: now(),
            })
            .expect("append the tool call");
        drop(store);

        // Coming back shows the conversation, not the empty one.
        app.load_session_from_picker_entry_in_dir(&old, &dir)
            .expect("come back to the old session");
        let back = app.active_session().unwrap();
        assert_eq!(
            back.session.as_ref().map(|e| e.id.as_str()),
            Some("sesion-vieja")
        );
        assert!(back.messages.iter().any(|m| m.content == "hola"));
        assert!(back
            .messages
            .iter()
            .any(|m| m.content.contains("sigo trabajando")));

        // …and a window that never saw it reads the same thing off the file.
        let reopened = app_with_open_session(&old, &dir);
        let disk = &reopened.active_session().unwrap().messages;
        assert!(disk.iter().any(|m| m.content == "hola"));
        assert!(disk
            .iter()
            .any(|m| m.content.contains("sigo trabajando desde A")));
        assert!(
            disk.iter()
                .any(|m| m.tools.iter().any(|t| t.tool_name == "read_file")),
            "the tool call of the turn is missing from the transcript"
        );
    }

    /// Lote 110 — the browser, computer-use and code-mode doors belong to the
    /// session and nothing is written down: the conversation that had them open
    /// comes back shut, in the same process that had them open a moment ago.
    #[test]
    fn a_session_reopened_from_disk_starts_with_the_doors_shut() {
        let _home = HomeGuard::new();
        let dir = App::local_sessions_dir();
        std::fs::create_dir_all(&dir).expect("sessions dir");
        let entry = seed_session(&dir, "con-navegador", "La del navegador", "hola", "qué tal");

        let mut app = app_with_open_session(&entry, &dir);
        app.active_session_mut()
            .expect("the session is open")
            .session_tools = blazer_core::tools::SessionTools {
            browser: true,
            computer_use: true,
            run_script: true,
        };

        // The panel closes (or the TUI restarts) and the conversation is
        // opened again from its transcript.
        app.sessions.clear();
        app.active_session_id = None;
        app.load_session_from_picker_entry_in_dir(&entry, &dir)
            .expect("the saved session opens again");

        assert_eq!(
            app.active_session().expect("open").session_tools,
            blazer_core::tools::SessionTools::CLOSED,
            "the switch is not saved, so reopening starts with every door shut"
        );
    }

    /// The reproduction in the encargo: `/sessions` → Enter on S1 → `/new` →
    /// `/sessions` → Enter on S1. The window kept the panel key of the session
    /// it came from, so the second visit found that key, believed S1 was
    /// already open, and showed the new, empty conversation under S1's name.
    /// The old one did not come back until a restart.
    #[test]
    fn coming_back_to_a_session_opened_before_the_new_one_shows_its_own_conversation() {
        let _home = HomeGuard::new();
        let dir = App::local_sessions_dir();
        std::fs::create_dir_all(&dir).expect("sessions dir");
        let s1 = seed_session(&dir, "sesion-uno", "La primera", "hola", "qué tal");

        let mut app = app_with_open_session(&s1, &dir);

        app.handle_command("/new");
        assert_ne!(app.active_session_id.as_deref(), Some("sesion-uno"));

        app.load_session_from_picker_entry_in_dir(&s1, &dir)
            .expect("come back to S1");

        let back = app.active_session().unwrap();
        assert_eq!(
            back.session.as_ref().map(|e| e.id.as_str()),
            Some("sesion-uno"),
            "the panel the picker opened is not S1"
        );
        assert!(
            back.messages.iter().any(|m| m.content == "hola"),
            "coming back to S1 shows the new, empty conversation: {:?}",
            back.messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
        );
    }

    /// `/new` at rest dropped the panel lock and cleared the panel's state
    /// without looking at `agent_host_tx`, which `release_idle_session_owners`
    /// treats as "still busy". A session with an open agent channel is not at
    /// rest, and whatever arrives on that channel would land in the new
    /// conversation.
    #[test]
    fn a_new_conversation_never_detaches_a_session_still_holding_its_agent_channel() {
        let _home = HomeGuard::new();
        let dir = App::local_sessions_dir();
        std::fs::create_dir_all(&dir).expect("sessions dir");
        let old = seed_session(&dir, "con-anfitrion", "Con anfitrión", "hola", "qué tal");

        let mut app = app_with_open_session(&old, &dir);
        let (host_tx, _host_rx) = tokio::sync::mpsc::unbounded_channel();
        app.active_session_mut().unwrap().agent_host_tx = Some(host_tx);

        app.handle_command("/new");

        let kept = app
            .sessions
            .get("con-anfitrion")
            .expect("the session with a live agent channel is gone");
        assert!(
            kept.agent_host_tx.is_some(),
            "its agent channel was dropped"
        );
        assert_eq!(
            kept.session.as_ref().map(|e| e.id.as_str()),
            Some("con-anfitrion"),
            "the panel now names another conversation"
        );
        assert!(kept.messages.iter().any(|m| m.content == "hola"));
        assert_ne!(app.active_session_id.as_deref(), Some("con-anfitrion"));
    }

    /// The focused panel shows `id`'s own conversation, and it is this
    /// window's to write: not read-only, and holding its lock.
    fn assert_own_conversation(app: &App, id: &str, first_question: &str) {
        let session = app.active_session().expect("a focused session");
        assert_eq!(
            session.session.as_ref().map(|e| e.id.as_str()),
            Some(id),
            "the focused panel is not {id}"
        );
        assert!(
            !session.read_only,
            "{id} is showing itself as «otra ventana»"
        );
        assert!(session.owner_lock.is_some(), "{id} lost its lock");
        assert!(
            session.messages.iter().any(|m| m.content == first_question),
            "{id} is not showing its own conversation: {:?}",
            session
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
        );
    }

    /// The round trip the person asked for: A, B, back to A, a new
    /// conversation, back to A. Every stop shows its own transcript, keeps its
    /// lock, and never meets its own lock and reports itself as another window.
    #[test]
    fn a_session_survives_a_round_trip_through_another_one_and_a_new_conversation() {
        let _home = HomeGuard::new();
        let dir = App::local_sessions_dir();
        std::fs::create_dir_all(&dir).expect("sessions dir");
        let a = seed_session(&dir, "sesion-a", "A", "pregunta de A", "respuesta de A");
        let b = seed_session(&dir, "sesion-b", "B", "pregunta de B", "respuesta de B");

        let mut app = App::default();
        app.sessions.clear();
        app.active_session_id = None;

        app.load_session_from_picker_entry_in_dir(&a, &dir).unwrap();
        assert_own_conversation(&app, "sesion-a", "pregunta de A");

        app.load_session_from_picker_entry_in_dir(&b, &dir).unwrap();
        assert_own_conversation(&app, "sesion-b", "pregunta de B");

        app.load_session_from_picker_entry_in_dir(&a, &dir).unwrap();
        assert_own_conversation(&app, "sesion-a", "pregunta de A");

        app.handle_command("/new");
        assert!(
            app.active_session()
                .unwrap()
                .messages
                .iter()
                .all(|m| !m.content.contains("pregunta de A")),
            "the new conversation is showing A"
        );

        app.load_session_from_picker_entry_in_dir(&a, &dir).unwrap();
        assert_own_conversation(&app, "sesion-a", "pregunta de A");
    }

    /// Five sessions in the index, the fifth one still working. Opening a new
    /// conversation while it works must not touch the other five: their ids,
    /// their titles and their creation dates stay on disk, the new one gets an
    /// entry of its own at its first turn, and the selector lists every one.
    #[test]
    fn a_new_session_while_another_works_keeps_every_entry_in_the_index() {
        let _home = HomeGuard::new();
        let dir = App::local_sessions_dir();
        std::fs::create_dir_all(&dir).expect("sessions dir");
        let mut seeded = Vec::new();
        for n in 1..=5 {
            seeded.push(seed_session(
                &dir,
                &format!("sesion-{n}"),
                &format!("Sesión {n}"),
                "hola",
                "qué tal",
            ));
        }
        let before = blazer_core::load_session_index_in_dir(&dir).expect("index");
        assert_eq!(
            before.len(),
            5,
            "{:?}",
            before.iter().map(|e| &e.id).collect::<Vec<_>>()
        );

        // The fifth is the one that is working when the person opens a new one.
        let mut app = app_with_open_session(&seeded[4], &dir);
        let (host_tx, _host_rx) = tokio::sync::mpsc::unbounded_channel();
        {
            let s = app.active_session_mut().unwrap();
            s.is_agent_running = true;
            s.agent_host_tx = Some(host_tx);
            s.streaming_response = Some(StreamingResponse::new());
        }
        app.status = AppStatus::Generating;

        app.handle_command("/new");

        // The new conversation's first turn: the agent opens its own store,
        // which is what puts the entry in the index.
        let new_id = app.active_disk_session_id().expect("the new session's id");
        assert_ne!(new_id, "sesion-5");
        SessionStore::new_in_dir(&dir, &new_id)
            .expect("store")
            .ensure_open()
            .expect("open the new session");

        let after = blazer_core::load_session_index_in_dir(&dir).expect("index");
        assert_eq!(
            after.len(),
            6,
            "index: {:?}",
            after.iter().map(|e| (&e.id, &e.title)).collect::<Vec<_>>()
        );
        for entry in &before {
            let kept = after
                .iter()
                .find(|e| e.id == entry.id)
                .unwrap_or_else(|| panic!("{} left the index", entry.id));
            assert_eq!(kept.title, entry.title, "{} lost its title", entry.id);
            assert_eq!(
                kept.created_at, entry.created_at,
                "{}'s entry was replaced",
                entry.id
            );
        }
        assert!(
            after.iter().any(|e| e.id == new_id),
            "the new session never reached the index"
        );

        app.open_session_picker();
        let rows = match app.modal.as_ref() {
            Some(AppModal::SessionPicker(modal)) => modal.entries.len(),
            _ => panic!("no session picker was opened"),
        };
        assert_eq!(rows, 6, "the selector does not list every session");
    }
    /// `--resume` and the selector look in **every** folder, so a session that
    /// belongs to another project can be open in this process. Its turn is
    /// written where the session lives: writing it under the folder the TUI was
    /// launched in left one conversation split in two JSONLs (audit 30-11, C2).
    #[test]
    fn a_session_from_another_folder_keeps_its_turn_in_its_own_folder() {
        let _home = HomeGuard::new();
        // A project that is not the one this test process was started in.
        let other_workspace =
            blazer_common::machine_guard::unique_temp_path("blazer-otro-proyecto");
        std::fs::create_dir_all(&other_workspace).expect("the other project");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);
        std::fs::create_dir_all(&other_sessions).expect("its sessions dir");
        let mut entry = seed_session(
            &other_sessions,
            "sesion-ajena",
            "De otro proyecto",
            "hola",
            "qué tal",
        );
        // The index row of a real session names the project it belongs to.
        entry.project_dir = Some(other_workspace.display().to_string());

        let app = app_with_open_session(&entry, &other_sessions);

        // The turn's store: the session's folder, not the launch folder.
        assert_eq!(
            app.session_store_dir(),
            other_sessions,
            "the turn would be written into the folder we were launched in"
        );
        assert_ne!(app.session_store_dir(), App::local_sessions_dir());

        // Written the way the agent writes a turn.
        let mut store =
            SessionStore::new_in_dir(&app.session_store_dir(), &entry.id).expect("store");
        store
            .append(&SessionEntry::User {
                content: "otra pregunta".to_string(),
                ts: now(),
                kind: None,
            })
            .expect("append the turn");

        let written = other_sessions.join(&entry.id).join("conversation.jsonl");
        assert!(written.exists(), "the turn never reached the session's folder");
        assert!(
            !App::local_sessions_dir().join(&entry.id).exists(),
            "a second JSONL appeared in the folder we were launched in"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }
    /// The metadata mirror follows the session as well. Written here, it was a
    /// second copy of another project's conversation under this one.
    #[test]
    fn a_session_from_another_folder_keeps_its_metadata_there_too() {
        let _home = HomeGuard::new();
        let other_workspace =
            blazer_common::machine_guard::unique_temp_path("blazer-otro-meta");
        std::fs::create_dir_all(&other_workspace).expect("the other project");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);
        std::fs::create_dir_all(&other_sessions).expect("its sessions dir");
        let mut entry = seed_session(
            &other_sessions,
            "sesion-ajena-meta",
            "De otro proyecto",
            "hola",
            "qué tal",
        );
        entry.project_dir = Some(other_workspace.display().to_string());

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.save_history();

        let there =
            App::project_session_history_path_in(&other_workspace, &entry.id).expect("its path");
        let here = App::project_session_history_path_in(&App::current_workspace_dir(), &entry.id)
            .expect("the launch folder's path");
        // `save_history` writes from a background thread.
        for _ in 0..100 {
            if there.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            there.exists(),
            "the metadata never reached the session's folder"
        );
        assert!(
            !here.exists(),
            "the launch folder got a copy of another project's session"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }
    /// The owner lock follows the session too. Leaving a panel drops its lock
    /// (`release_idle_session_owners`), and the next send claims it again: that
    /// claim has to be on the session's own folder. Taken in the launch folder,
    /// it made an empty directory there and "won" while another window held
    /// the real one, so two processes appended to the same JSONL.
    #[test]
    fn a_session_from_another_folder_is_claimed_in_its_own_folder() {
        use blazer_core::session_dir;
        use crate::tui::test_other_window::OtherWindow;

        let _home = HomeGuard::new();
        let other_workspace =
            blazer_common::machine_guard::unique_temp_path("blazer-otro-cerrojo");
        std::fs::create_dir_all(&other_workspace).expect("the other project");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);
        std::fs::create_dir_all(&other_sessions).expect("its sessions dir");
        let mut entry = seed_session(
            &other_sessions,
            "sesion-ajena-cerrojo",
            "De otro proyecto",
            "hola",
            "qué tal",
        );
        entry.project_dir = Some(other_workspace.display().to_string());

        let mut app = app_with_open_session(&entry, &other_sessions);
        // The person moved away and the idle panel let go of its lock.
        app.active_session_mut().unwrap().owner_lock = None;
        // Meanwhile another window (a process of its own) opened the session
        // from its own folder.
        let _other_window = OtherWindow::holding(&session_dir(&other_sessions, &entry.id));

        assert!(
            !app.active_session_may_start_turn(true),
            "a turn started on a session another window is writing"
        );
        assert!(
            !App::local_sessions_dir().join(&entry.id).exists(),
            "the claim made a directory for it in the folder we were launched in"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// A session opened from another folder and the folder to run these three
    /// checks in: one conversation living in another project, this process
    /// launched somewhere else.
    fn a_session_from_another_folder(id: &str) -> (std::path::PathBuf, SessionIndexEntry) {
        let other_workspace =
            blazer_common::machine_guard::unique_temp_path(&format!("blazer-otro-{id}"));
        std::fs::create_dir_all(&other_workspace).expect("the other project");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);
        std::fs::create_dir_all(&other_sessions).expect("its sessions dir");
        let mut entry = seed_session(
            &other_sessions,
            id,
            "De otro proyecto",
            "hola",
            "qué tal",
        );
        entry.project_dir = Some(other_workspace.display().to_string());
        (other_workspace, entry)
    }

    /// The mode a session is used in is written with the session, where the
    /// session lives. Written under the launch folder it was silently dropped —
    /// the file it guards on was not there — so reopening the conversation
    /// elsewhere came back as "chat".
    #[test]
    fn a_session_from_another_folder_keeps_its_mode_there() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-modo");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.set_active_session_mode("edit");

        let there = blazer_core::session_file_path(&other_sessions, &entry.id);
        let text = std::fs::read_to_string(&there).expect("the session's own file");
        assert!(
            text.contains("\"edit\""),
            "the mode never reached the session's folder: {text}"
        );
        assert!(
            !App::local_sessions_dir().join(&entry.id).exists(),
            "the launch folder got a copy of another project's session"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// The agent can change a conversation's mode itself (`switch_mode`), also
    /// while another conversation is on screen. The change belongs to the one
    /// that asked for it, so it is written where THAT one lives: the folder of
    /// the focused panel is somebody else's, and there the mode was dropped.
    #[test]
    fn a_mode_the_agent_switches_lands_with_its_own_session_even_in_the_background() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-fondo");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.handle_command("/new");
        let focused = app.active_session_id.clone().expect("the new panel");
        assert_ne!(focused, entry.id, "/new reused the other project's panel");

        app.handle_session_agent_message(
            &entry.id,
            AgentMessage::PermissionModeChanged {
                mode: "accept_edits".into(),
                previous: "ask".into(),
            },
        );

        let there = blazer_core::session_file_path(&other_sessions, &entry.id);
        let text = std::fs::read_to_string(&there).expect("the session's own file");
        assert!(
            text.contains("\"edit\""),
            "the background session's mode never reached its folder: {text}"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// The model the person picked follows the session too: written under the
    /// launch folder, it made a second transcript for another project's
    /// conversation and the real one kept the old model.
    #[test]
    fn a_session_from_another_folder_keeps_its_chosen_model_there() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-modelo");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.set_focused_session_pair(Some("local".into()), Some("qwen3-coder".into()))
            .expect("the pair on the focused session");
        app.persist_focused_session_pair();

        let there = blazer_core::session_file_path(&other_sessions, &entry.id);
        let text = std::fs::read_to_string(&there).expect("the session's own file");
        assert!(
            text.contains("qwen3-coder"),
            "the chosen model never reached the session's folder: {text}"
        );
        assert!(
            !App::local_sessions_dir().join(&entry.id).exists(),
            "the launch folder got a copy of another project's session"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// In server mode the pair never reaches the transcript.
    ///
    /// `persist_focused_session_pair_in_dir` returns at its first line for
    /// server sessions, and the comment promises the pair "will travel with
    /// the request and be persisted through the session API (later step)".
    /// That step does not exist: nothing in `blazer-server` appends a model
    /// pair, so the session reopens with the server's default — the
    /// «no guardaba modelo; se usará inkling-2-mini» of 03-12, which is how a
    /// ChatGPT conversation came back on another provider.
    #[test]
    fn a_server_session_keeps_its_pair_in_its_own_transcript() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-server-pareja");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .expect("the pair on the focused session");
        app.persist_focused_session_pair();

        let there = blazer_core::session_file_path(&other_sessions, &entry.id);
        let text = std::fs::read_to_string(&there).expect("the session's own file");
        assert!(
            text.contains("gpt-6.2-sol") && text.contains("chatgpt"),
            "a server session's pair never reached its transcript: {text}"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// `/compact undo` undoes the compaction of the conversation it is in, in
    /// the file that holds it. Named after the launch folder it found no
    /// emergency rung at all and said there was nothing to undo.
    #[test]
    fn a_session_from_another_folder_is_undone_where_it_lives() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-undo");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        // The session hit the emergency rung while it was open somewhere else.
        {
            let mut store = SessionStore::new_in_dir(&other_sessions, &entry.id)
                .expect("the session's store");
            store
                .append(&SessionEntry::Compaction {
                    summary: String::new(),
                    part: 1,
                    ts: now(),
                    rung: Some(blazer_core::context_metrics::CompactionLevel::Emergency),
                    trigger: None,
                    report: None,
                    replay_history: None,
                })
                .expect("the emergency the person wants back");
        }

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.undo_last_emergency_compaction_command();

        let there = blazer_core::session_file_path(&other_sessions, &entry.id);
        let text = std::fs::read_to_string(&there).expect("the session's own file");
        assert!(
            text.contains("compaction_undo"),
            "the undo never reached the session's folder: {text}"
        );
        assert!(
            !App::local_sessions_dir().join(&entry.id).exists(),
            "the launch folder got a copy of another project's session"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// `/coauthor off` is the conversation's answer and is kept with it. Under
    /// the launch folder it made a second transcript for another project's
    /// session, and reopening it there came back with the co-author on.
    #[test]
    fn a_session_from_another_folder_keeps_its_coauthor_there() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-coautor");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.handle_command("/coauthor off");

        assert_eq!(
            blazer_core::load_session_coauthor_in_dir(&other_sessions, &entry.id),
            Some(false),
            "the co-author answer never reached the session's folder"
        );
        assert!(
            !App::local_sessions_dir().join(&entry.id).exists(),
            "the launch folder got a copy of another project's session"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// The same switch from the `/tools` panel (Enter on «co-author») writes
    /// to the same place as the command.
    #[test]
    fn a_session_from_another_folder_keeps_its_coauthor_from_the_tools_panel() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-panel");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.handle_command("/tools");
        assert!(matches!(app.modal, Some(AppModal::Tools(_))));
        let coauthor = app
            .tools_switches()
            .iter()
            .position(|switch| switch.id == "coauthor")
            .expect("the co-author switch");
        app.move_tools_selection(coauthor as isize);
        app.toggle_tools_switch();
        assert!(!app.active_session().unwrap().coauthor, "turned off");

        assert_eq!(
            blazer_core::load_session_coauthor_in_dir(&other_sessions, &entry.id),
            Some(false),
            "the co-author answer never reached the session's folder"
        );
        assert!(
            !App::local_sessions_dir().join(&entry.id).exists(),
            "the launch folder got a copy of another project's session"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// `/fork` copies the conversation next to the original: it is the same
    /// project's conversation. Under the launch folder the copy started empty
    /// (the source file was not there) and lived in the wrong project; and the
    /// new panel has to keep writing there too.
    #[test]
    fn a_session_from_another_folder_is_forked_there() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-fork");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.handle_command("/fork copia");
        let fork_key = app.active_session_id.clone().expect("the fork's panel");
        let fork_id = app.active_disk_session_id().expect("the fork's id");
        assert_ne!(fork_id, entry.id, "/fork stayed on the original");

        let there = blazer_core::session_file_path(&other_sessions, &fork_id);
        let text = std::fs::read_to_string(&there).expect("the fork's file next to the original");
        assert!(text.contains("qué tal"), "the fork lost the conversation: {text}");
        assert!(
            !App::local_sessions_dir().join(&fork_id).exists(),
            "the fork landed in the launch folder"
        );
        assert_eq!(
            app.session_store_dir_of(&fork_key),
            other_sessions,
            "the fork's panel writes its next turn somewhere else"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// The auto-namer writes the title where the conversation lives. Written
    /// under the launch folder it made a stub session there and the real
    /// transcript kept its old title, so the generated title was gone the next
    /// time the session was opened.
    #[test]
    fn a_session_from_another_folder_is_named_there() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-titulo");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.apply_session_metadata(&entry.id, Some("Nombre generado".to_string()), None);

        let there = blazer_core::session_file_path(&other_sessions, &entry.id);
        let text = std::fs::read_to_string(&there).expect("the session's own file");
        assert!(
            text.contains("Nombre generado"),
            "the generated title never reached the session's folder: {text}"
        );
        assert!(
            !App::local_sessions_dir().join(&entry.id).exists(),
            "the launch folder got a stub of another project's session"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// A session from another folder that already carries a name is not the
    /// namer's to name again. Here the person locked the old default title
    /// (Ctrl+R and Enter in the picker, on a session from before titles were
    /// generated). Read in the launch folder, where such a session has no
    /// file, that name and that lock do not exist: the namer went after the
    /// session on every turn until its attempt budget ran out, and with the
    /// title written in the right folder it would have replaced the one its
    /// owner had chosen.
    #[tokio::test]
    async fn the_namer_leaves_a_named_session_of_another_folder_alone() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-cerrada");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);
        let mut store = SessionStore::new_in_dir(&other_sessions, &entry.id).expect("store");
        store
            .append_locked_title("Blazer Session")
            .expect("the lock");

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.maybe_generate_local_session_metadata();

        assert!(
            app.session_metadata_inflight.is_empty(),
            "the namer went after a session named in its own folder"
        );
        assert!(
            app.session_title_attempts.is_empty(),
            "the namer spent an attempt on a title that is already there"
        );
        assert!(
            blazer_core::session_has_locked_title(&other_sessions, &entry.id),
            "the lock in the session's folder is gone"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// `blazer attach` opens its session with `--resume`, which looks in every
    /// known folder, and the headless agent writes into the session's own
    /// file. Polled in the launch folder there is nothing to read, so a window
    /// attached to another project's session never showed what the agent did.
    #[test]
    fn an_attached_session_from_another_folder_is_read_there() {
        let _home = HomeGuard::new();
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-attach");
        let other_sessions = App::sessions_dir_for_workspace(&other_workspace);

        let mut app = app_with_open_session(&entry, &other_sessions);
        app.attached_agent = Some("agente".to_string());
        // The host answers in the session file, not on this window's channel.
        let mut store = SessionStore::new_in_dir(&other_sessions, &entry.id).expect("store");
        store
            .append(&assistant("respuesta del host"))
            .expect("the host's answer");

        assert!(
            app.refresh_attached_session(),
            "the window never re-read the session's own file"
        );
        assert_eq!(
            app.active_session().expect("the panel").messages.len(),
            3,
            "the host's answer never reached the window"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// The selector lists the sessions of the folder it is opened in, plus the
    /// copies of another computer's sessions, which open read-only. It never
    /// lists another project's folder, so a row there is always a session of
    /// this folder and renaming or deleting it from the selector is right.
    #[test]
    fn the_selector_lists_only_the_folder_it_opens_in() {
        let _home = HomeGuard::new();
        let here = App::local_sessions_dir();
        std::fs::create_dir_all(&here).expect("sessions dir");
        let mine = seed_session(&here, "sesion-de-aqui", "La de aquí", "hola", "qué tal");
        let (other_workspace, entry) = a_session_from_another_folder("sesion-ajena-selector");

        let mut app = app_with_open_session(&mine, &here);
        assert!(
            app.open_session_picker().is_empty(),
            "the selector refused to open"
        );
        let ids: Vec<String> = match app.modal.as_ref() {
            Some(AppModal::SessionPicker(modal)) => {
                modal.entries.iter().map(|row| row.id.clone()).collect()
            }
            _ => panic!("no session picker was opened"),
        };
        assert!(
            ids.contains(&mine.id),
            "the selector does not list this folder's session"
        );
        assert!(
            !ids.contains(&entry.id),
            "the selector listed another folder's session, so its rows and this folder disagree"
        );

        let _ = std::fs::remove_dir_all(&other_workspace);
    }

    /// Lote 257: reopening a saved conversation must paint every finished
    /// turn's reasoning folded and every compaction marker folded. The live
    /// path already folds them when the turn ends; the reload path used to
    /// leave `collapsed_thinking`/`collapsed_compaction` empty, so everything
    /// came back expanded.
    #[test]
    fn a_reloaded_session_starts_with_reasoning_and_compaction_folded() {
        let _home = HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let entry = index_entry("folded-reload", "Plegada");

        let mut store = SessionStore::new_in_dir(dir.path(), "folded-reload").expect("store");
        store.ensure_open().expect("open");
        store
            .append(&SessionEntry::User {
                content: "hola".into(),
                ts: now(),
                kind: None,
            })
            .expect("user");
        // A finished turn with reasoning.
        store
            .append(&SessionEntry::Assistant {
                content: "respuesta".into(),
                thinking: Some("pensando en voz alta".into()),
                ts: now(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .expect("assistant with thinking");
        // A compaction marker.
        store
            .append(&SessionEntry::Compaction {
                summary: "resumen".into(),
                part: 1,
                ts: now(),
                rung: Some(blazer_core::CompactionLevel::Auto),
                trigger: Some(blazer_core::CompactionTrigger::Manual),
                report: None,
                replay_history: None,
            })
            .expect("compaction");
        drop(store);

        let mut app = App::default();
        app.sessions.clear();
        app.active_session_id = None;
        app.load_session_from_picker_entry_in_dir(&entry, dir.path())
            .expect("open the session");

        let session = app.active_session().expect("open");
        // Every assistant message that carries reasoning must be folded.
        let thinking_ids: Vec<&str> = session
            .messages
            .iter()
            .filter(|m| m.thinking.as_deref().is_some_and(|t| !t.trim().is_empty()))
            .map(|m| m.id.as_str())
            .collect();
        assert!(
            !thinking_ids.is_empty(),
            "the seeded turn had reasoning; the reload must carry it"
        );
        for id in &thinking_ids {
            assert!(
                session.collapsed_thinking.contains(*id),
                "reasoning of a finished turn must start folded on reload: {id}"
            );
        }
        // Every compaction marker must be folded.
        let compaction_ids: Vec<&str> = session
            .messages
            .iter()
            .filter(|m| m.content.starts_with("[Compactado"))
            .map(|m| m.id.as_str())
            .collect();
        assert!(
            !compaction_ids.is_empty(),
            "the seeded compaction must survive the reload"
        );
        for id in &compaction_ids {
            assert!(
                session.collapsed_compaction.contains(*id),
                "a compaction marker must start folded on reload: {id}"
            );
        }
    }
}
