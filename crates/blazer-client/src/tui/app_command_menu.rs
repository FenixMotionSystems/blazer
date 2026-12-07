use super::*;

impl App {
    pub(super) fn filtered_commands(&self) -> Vec<usize> {
        let input = self
            .active_session()
            .map_or(String::new(), |s| s.input.clone());
        let Some(prefix) = slash_menu_query(&input) else {
            // `/conv <prefix>`: what the family holds, so the spelling is
            // learned while it is being typed.
            let Some((family, sub_prefix)) =
                crate::tui::command_families::family_being_typed(&input)
            else {
                return vec![];
            };
            return crate::tui::command_families::matching_subcommands(family, sub_prefix)
                .into_iter()
                .filter_map(|sub| COMMANDS.iter().position(|spec| spec.name == sub.row))
                .collect();
        };
        COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, spec)| {
                prefix.is_empty()
                    || spec.name.starts_with(prefix)
                    || spec.short.starts_with(prefix)
                    || spec.aliases.iter().any(|alias| alias.starts_with(prefix))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// How a chosen row is written in the composer: the family spelling while a
    /// family is being typed (`/conv new`), the row's own name otherwise.
    pub(super) fn command_menu_spelling(&self, row_name: &str) -> String {
        let input = self
            .active_session()
            .map_or(String::new(), |s| s.input.clone());
        match crate::tui::command_families::family_being_typed(&input) {
            Some((family, _)) => family
                .subcommands
                .iter()
                .find(|sub| sub.row == row_name)
                .map(|sub| format!("/{} {}", family.name, sub.sub))
                .unwrap_or_else(|| format!("/{row_name}")),
            None => format!("/{row_name}"),
        }
    }

    /// Rebuild what `@` offers: the project's files, this machine's documents
    /// and — when a server library left some — the server's.
    ///
    /// Cached **per root** and **for a second**: the walk is thousands of stat
    /// calls on a big project, and the menu opens on every `@` of a sentence.
    /// The short life is what makes a file created a moment ago show up without
    /// restarting the TUI, which was the other half of the 12-11 complaint
    /// («el índice no se refresca»).
    pub(super) fn build_mention_index(&mut self) {
        use walkdir::WalkDir;
        // Walk the active session's project dir, NOT the process CWD: launching
        // the TUI from a parent folder (e.g. ~/proyectos) would otherwise index
        // every repo under it. Fall back to "." only when no project dir is known.
        let root = self
            .active_session()
            .and_then(|s| s.session.as_ref())
            .and_then(|entry| entry.project_dir.clone())
            .filter(|p| !p.trim().is_empty() && p != ".")
            .unwrap_or_else(|| ".".to_string());
        let fresh = self
            .mention_indexed_at
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(2));
        if self.mention_root.as_deref() == Some(root.as_str()) && fresh {
            return;
        }

        let mut hits: Vec<mentions::MentionHit> = Vec::new();
        let root_path = std::path::Path::new(&root);
        for entry in WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                // Depth 0 is the root itself. Judging it by the same rules
                // prunes the entire walk when the project lives in a hidden
                // folder — a dotfiles repo, anything under `~/.local/share` —
                // and `@` then offers nothing at all, with no hint why.
                if e.depth() == 0 {
                    return true;
                }
                let name = e.file_name().to_string_lossy();
                !name.starts_with('.')
                    && name != "target"
                    && name != "node_modules"
                    && name != "dist"
            })
        {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            let absolute = entry.path().to_path_buf();
            let label = absolute
                .strip_prefix(root_path)
                .unwrap_or(&absolute)
                .to_string_lossy()
                .replace('\\', "/");
            let image = is_image_path(&label);
            hits.push(mentions::MentionHit {
                label,
                path: Some(absolute),
                origin: mentions::MentionOrigin::Project,
                remote: None,
                image,
            });
        }
        hits.sort_by(|left, right| left.label.cmp(&right.label));

        // What this machine keeps for the agent: the notes it reads and the
        // plans and artifacts it can hand over. The workspace's memory folder
        // is derived from the project, the way the memory prompt derives it.
        let memory = crate::memory_dirs::MemoryDirs::for_workspace(root_path);
        let session_dir = self
            .active_session_id
            .clone()
            .map(|id| self.session_store_dir().join(id));
        hits.extend(mentions::blazer_documents(
            &blazer_core::blazer_dir(),
            &memory.workspace,
            session_dir.as_deref(),
        ));

        self.mention_hits = hits;
        self.mention_root = Some(root);
        self.mention_indexed_at = Some(std::time::Instant::now());
    }

    /// The text after the `@` the cursor is in, or empty when there is none.
    pub(super) fn get_mention_filter(&self) -> String {
        let input = self
            .active_session()
            .map_or(String::new(), |s| s.input.clone());
        let cursor = self.active_session().map_or(0, |s| s.input_cursor);
        mentions::mention_query(&input, cursor)
            .map(|(_, query)| query)
            .unwrap_or_default()
    }

    /// The hit at a position of the menu: this machine's first, then the
    /// server's. One list for the person, two stores here because one of them
    /// arrives over the network.
    pub(super) fn mention_at(&self, index: usize) -> Option<&mentions::MentionHit> {
        self.mention_hits
            .get(index)
            .or_else(|| index.checked_sub(self.mention_hits.len()).and_then(|i| self.server_mentions.get(i)))
    }

    /// The rows that match the filter, best first, as positions in
    /// [`App::mention_at`].
    pub(super) fn filtered_mentions(&self) -> Vec<usize> {
        let filter = self.get_mention_filter();
        mentions::rank_labels(
            self.mention_hits
                .iter()
                .map(|hit| hit.label.as_str())
                .chain(self.server_mentions.iter().map(|hit| hit.label.as_str())),
            &filter,
        )
    }

    /// Open the `@` menu: build the index and, in server mode, ask the server
    /// for its library in the background. The two arrive as one list.
    pub(super) fn open_mention_popup(&mut self) {
        // Only at the start of a word: an address typed in passing is not a
        // mention, and the menu stays shut.
        if !self
            .active_session()
            .map(|s| mentions::mention_query(&s.input, s.input_cursor).is_some())
            .unwrap_or(false)
        {
            self.mention_popup_selected = None;
            return;
        }
        self.build_mention_index();
        self.request_server_mentions();
        let mentions = self.filtered_mentions();
        self.mention_popup_selected = if mentions.is_empty() { None } else { Some(0) };
    }

    /// Ask the server for its library, off the event loop, narrowed to the
    /// project this folder is bound to.
    ///
    /// Nothing here opens a connection in direct mode: there is no server to
    /// ask, and a menu that hangs is worse than a menu without that section.
    pub(super) fn request_server_mentions(&mut self) {
        let Some(base) = self.mention_server_base() else {
            self.server_mentions.clear();
            return;
        };
        // Which project this conversation is in: the folder's `link.toml`, or
        // the TUI's old `sync_slug`. An empty answer is «no project», and the
        // server answers with the loose chats for it.
        let workspace = self
            .active_session()
            .and_then(|session| session.session.as_ref())
            .and_then(|entry| entry.project_dir.clone())
            .filter(|path| !path.trim().is_empty() && path != ".")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(Self::current_workspace_dir);
        let project = crate::folder_link::project_for(
            &blazer_core::blazer_workspaces_dir(),
            &workspace,
            self.connection_snapshot.sync_slug.as_deref(),
        )
        .unwrap_or_default();
        let token = self.server_api_token_snapshot();
        let lang = crate::tui::i18n::code(&self.lang).to_string();
        let inbox = self.mention_inbox.clone();
        tokio::spawn(async move {
            let result = crate::tui::mention_fetch::fetch_library(
                &base,
                token.as_deref(),
                &lang,
                &project,
            )
            .await;
            if let Ok(mut slot) = inbox.lock() {
                *slot = Some(result);
            }
        });
    }

    /// The server to ask, when this session is connected to one. Also the one
    /// that hands over a server-only attachment before it is opened
    /// (`app_open_with`, lote 152).
    pub(super) fn mention_server_base(&self) -> Option<String> {
        if self.resolved_connection_mode_snapshot() != "server" {
            return None;
        }
        let url = self.resolved_server_url_snapshot();
        if url.trim().is_empty() {
            None
        } else {
            Some(url)
        }
    }

    /// Pick up whatever the background fetches left: the server's library, and
    /// a picked server file that has just landed. Returns whether anything
    /// changed, so the loop knows to redraw.
    pub(super) fn poll_mention_inbox(&mut self) -> bool {
        // Taken out first, so the lock is not held while the app is edited.
        let library = self
            .mention_inbox
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let fetched = self
            .citation_inbox
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let mut changed = false;
        if let Some(result) = library {
            match result {
                Ok(hits) => {
                    self.server_mentions = hits;
                    if self.mention_popup_selected.is_some()
                        && self.filtered_mentions().is_empty()
                    {
                        self.mention_popup_selected = None;
                    }
                }
                Err(error) => {
                    // Said once, as a system line: the menu still works for
                    // everything on this machine.
                    let notice = format!("{}: {error}", tr!(self, "mention-server-failed"));
                    self.push_system_message(notice);
                }
            }
            changed = true;
        }
        if let Some(result) = fetched {
            match result {
                Ok(path) => {
                    let path = path.to_string_lossy().into_owned();
                    if is_image_path(&path) {
                        self.attach_image_at_cursor(path);
                    } else {
                        self.attach_citation_at_cursor(path);
                    }
                }
                Err(error) => {
                    let notice = format!("{}: {error}", tr!(self, "mention-server-failed"));
                    self.push_system_message(notice);
                }
            }
            changed = true;
        }
        changed
    }

    /// A chosen row becomes what `@` means: the thing itself, with its content.
    ///
    /// A picture rides as an image attachment of the turn; anything else is a
    /// citation, whose text the core puts in the message (`blazer_core::
    /// citations`). A server item is fetched first, into this session's
    /// assets — from then on it is a file on this machine like any other.
    pub(super) fn accept_mention(&mut self) {
        let listed = self.filtered_mentions();
        let selected = self.mention_popup_selected.unwrap_or(0);
        let Some(&index) = listed.get(selected) else {
            return;
        };
        let Some(hit) = self.mention_at(index).cloned() else {
            return;
        };
        if let Some(remote) = hit.remote.clone() {
            self.start_remote_mention(&remote);
            return;
        }
        let Some(path) = hit.path.clone() else {
            return;
        };
        // A citation is capped per message, like the web's: past the cap the
        // person is told rather than the extra file going quietly missing.
        if !hit.image
            && self
                .active_session()
                .map_or(0, |s| s.pending_citations.len())
                >= blazer_core::citations::MAX_CITATIONS
        {
            self.push_system_message(tr!(self, "mention-too-many"));
            return;
        }
        self.remove_mention_fragment();
        let path = path.to_string_lossy().into_owned();
        if hit.image {
            self.attach_image_at_cursor(path);
        } else {
            self.attach_citation_at_cursor(path);
        }
    }

    /// Fetch a server item in the background; the marker appears when it lands
    /// (`poll_mention_inbox`).
    fn start_remote_mention(&mut self, remote: &mentions::RemoteItem) {
        let Some(base) = self.mention_server_base() else {
            self.push_system_message(tr!(self, "mention-server-failed"));
            return;
        };
        let token = self.server_api_token_snapshot();
        let destination = self.mention_download_path(remote);
        let Some(destination) = destination else {
            self.push_system_message(tr!(self, "mention-server-failed"));
            return;
        };
        let inbox = self.citation_inbox.clone();
        let remote = remote.clone();
        tokio::spawn(async move {
            let result = crate::tui::mention_fetch::download(
                &base,
                token.as_deref(),
                &remote,
                &destination,
            )
            .await;
            if let Ok(mut slot) = inbox.lock() {
                *slot = Some(result);
            }
        });
        self.remove_mention_fragment();
    }

    /// Where a fetched item is written: this session's own assets, under the
    /// name the person knows. `None` when the session cannot say where.
    pub(super) fn mention_download_path(&self, remote: &mentions::RemoteItem) -> Option<std::path::PathBuf> {
        let session_id = self.active_session_id.clone()?;
        Some(
            self.session_store_dir()
                .join(session_id)
                .join("assets")
                .join("user")
                .join(crate::tui::mention_fetch::safe_name(&remote.name)),
        )
    }

    /// Take `@…` out of the line; the cursor stays where the person named it,
    /// which is where its marker belongs.
    pub(super) fn remove_mention_fragment(&mut self) {
        if let Some(s) = self.active_session_mut() {
            let before = &s.input[..s.input_cursor];
            let Some(at) = before.rfind('@') else {
                return;
            };
            let after = s.input[s.input_cursor..].to_string();
            s.input = format!("{}{}", &s.input[..at], after.trim_start());
            s.input_cursor = at;
        }
    }
}

#[cfg(test)]
mod family_menu_tests {
    use super::*;

    /// `/ses` is how a person asks for the session picker: it is the only one
    /// there. `/conv` used to come first — an order no other harness has,
    /// offered above the picker the person was reaching for (03-12).
    #[test]
    fn slash_ses_offers_the_session_picker_first() {
        for typed in ["/ses", "/sess", "/sessi", "/sessio", "/sessions"] {
            let mut app = App::default();
            app.active_session_mut().unwrap().input = typed.to_string();
            let rows = app.filtered_commands();
            let first = rows
                .first()
                .map(|index| COMMANDS[*index].name)
                .unwrap_or_default();
            assert_eq!(first, "sessions", "{typed} offered /{first} first");
        }
    }

    /// And no order keeps a name that starts with `ses` except the picker.
    #[test]
    fn nothing_but_the_picker_is_spelled_ses() {
        for spec in COMMANDS {
            for token in spec.tokens() {
                if token.starts_with("ses") {
                    assert_eq!(
                        token, "sessions",
                        "/{token} still answers to ses…: the picker must be alone"
                    );
                }
            }
        }
    }

    /// Typing the space after a family name turns the menu into that family's
    /// subcommands, written the family's way — this is what teaches
    /// `/model effort` without a manual.
    #[test]
    fn the_menu_offers_the_family_subcommands_while_the_family_is_typed() {
        let mut app = App::default();
        app.active_session_mut().unwrap().input = "/model ".to_string();

        let rows = app.filtered_commands();
        let names: Vec<&str> = rows.iter().map(|index| COMMANDS[*index].name).collect();
        assert_eq!(
            names,
            vec![
                "model",
                "models",
                "effort",
                "context",
                "maxoutput",
                "toolmode",
                "generation"
            ]
        );
        assert_eq!(app.command_menu_spelling("effort"), "/model effort");

        app.active_session_mut().unwrap().input = "/model co".to_string();
        let rows = app.filtered_commands();
        let names: Vec<&str> = rows.iter().map(|index| COMMANDS[*index].name).collect();
        assert_eq!(names, vec!["context"]);
    }

    /// The session has no family, so the menu does not offer one: not a row
    /// called `/conv`, not a spelling of it, and nothing to pick under `/` or
    /// `/co` that leads there (03-12).
    #[test]
    fn the_slash_menu_offers_no_session_family() {
        let mut app = App::default();
        for typed in ["/", "/c", "/co", "/con", "/conv", "/conv "] {
            app.active_session_mut().unwrap().input = typed.to_string();
            let rows = app.filtered_commands();
            for index in rows {
                let spec = &COMMANDS[index];
                assert_ne!(spec.name, "conv", "{typed} offers /conv");
                for token in spec.tokens() {
                    assert_ne!(token, "conv", "{typed} offers /conv as a spelling");
                }
            }
        }
        // And the session orders are still there, each by its own name.
        for typed in [
            "/new", "/fork", "/take", "/rewind", "/compact", "/clear", "/sessions",
        ] {
            app.active_session_mut().unwrap().input = typed.to_string();
            let rows = app.filtered_commands();
            let names: Vec<&str> = rows.iter().map(|index| COMMANDS[*index].name).collect();
            assert!(
                names.contains(&typed.trim_start_matches('/')),
                "{typed} does not reach its own row: {names:?}"
            );
        }
        // `/rename` is a key in the picker now, so the menu does not offer it
        // while it is being typed either (03-12).
        for typed in ["/", "/re", "/ren", "/rn", "/rename"] {
            app.active_session_mut().unwrap().input = typed.to_string();
            for index in app.filtered_commands() {
                let spec = &COMMANDS[index];
                assert_ne!(spec.name, "rename", "{typed} offers /rename");
                for token in spec.tokens() {
                    assert_ne!(token, "rename", "{typed} offers /rename as a spelling");
                }
            }
        }
    }

    /// 17-11: «/server on no hace nada», nor `/provider opencode-go`.
    /// The family menu opened on `on`, matched no subcommand and still kept
    /// row 0 selected, so Enter ran that missing row — nothing — and cleared
    /// the box. A menu with nothing in it selects nothing, and Enter sends the
    /// line as written.
    #[test]
    fn a_menu_with_no_match_selects_nothing_so_enter_sends_the_line() {
        let mut app = App::default();
        for line in ["/server on", "/provider opencode-go", "/nadaqueexista"] {
            app.active_session_mut().unwrap().input = line.to_string();
            app.refresh_command_menu();
            assert_eq!(
                app.command_menu_selected, None,
                "nothing matches «{line}», so nothing is selected"
            );
        }

        app.active_session_mut().unwrap().input = "/server ".to_string();
        app.refresh_command_menu();
        assert_eq!(app.command_menu_selected, Some(0), "the subcommands are offered");
    }

    /// 03-12: Esc with the slash menu open wiped the whole line, arguments
    /// included — «/model effort» was gone with one press. Esc closes the menu;
    /// what is written stays, and the menu stays closed until the text changes
    /// (typing again is asking for suggestions again).
    #[test]
    fn escape_closes_the_menu_and_keeps_the_line() {
        let mut app = App::default();
        app.active_session_mut().unwrap().input = "/model effort".to_string();
        app.active_session_mut().unwrap().input_cursor = "/model effort".len();
        app.refresh_command_menu();
        assert!(
            app.command_menu_selected.is_some(),
            "the menu is open over the line"
        );

        app.close_command_menu();

        assert_eq!(app.command_menu_selected, None, "the menu is closed");
        assert_eq!(
            app.active_session().unwrap().input,
            "/model effort",
            "Esc must keep the line, arguments included"
        );
        assert_eq!(app.active_session().unwrap().input_cursor, 13);

        app.refresh_command_menu();
        assert_eq!(
            app.command_menu_selected, None,
            "and it stays closed while the text is the same"
        );

        app.active_session_mut().unwrap().input = "/model effor".to_string();
        app.refresh_command_menu();
        assert!(
            app.command_menu_selected.is_some(),
            "typing again asks for suggestions again"
        );
    }

    /// Outside a family nothing changes: `/ne` still completes to `/new`.
    #[test]
    fn the_menu_still_filters_rows_by_prefix() {
        let mut app = App::default();
        app.active_session_mut().unwrap().input = "/ne".to_string();

        let rows = app.filtered_commands();
        let names: Vec<&str> = rows.iter().map(|index| COMMANDS[*index].name).collect();
        assert!(names.contains(&"new"), "{names:?}");
        assert_eq!(app.command_menu_spelling("new"), "/new");
    }

    /// `/compact` is a row of its own, offered by the name the other harnesses
    /// use, and its subcommands hang from it the same way `/conv`'s do.
    #[test]
    fn compacting_is_offered_by_its_own_name_and_teaches_its_subcommands() {
        let mut app = App::default();
        app.active_session_mut().unwrap().input = "/co".to_string();
        let rows = app.filtered_commands();
        let names: Vec<&str> = rows.iter().map(|index| COMMANDS[*index].name).collect();
        assert!(names.contains(&"compact"), "{names:?}");

        app.active_session_mut().unwrap().input = "/compact ".to_string();
        let rows = app.filtered_commands();
        let names: Vec<&str> = rows.iter().map(|index| COMMANDS[*index].name).collect();
        assert_eq!(names, vec!["compact"], "the subcommands it holds");
        assert_eq!(app.command_menu_spelling("compact"), "/compact undo");
    }
}

#[cfg(test)]
mod mention_index_tests {
    use super::*;
    use blazer_core::SessionIndexEntry;

    fn session_entry(project_dir: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: "s".to_string(),
            title: None,
            preview: None,
            project_dir: Some(project_dir.to_string()),
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: String::new(),
            last_updated: String::new(),
        }
    }

    /// The index is App-global but is walked from the *active* session's
    /// project dir and was cached forever, so opening a second session on
    /// another project offered the first project's files — and nothing new
    /// ever appeared until the TUI was restarted.
    #[test]
    fn the_index_follows_the_session_you_are_in() {
        let first = tempfile::tempdir().expect("tempdir");
        let second = tempfile::tempdir().expect("tempdir");
        std::fs::write(first.path().join("only-in-first.txt"), "x").expect("write");
        std::fs::write(second.path().join("only-in-second.txt"), "x").expect("write");

        let mut app = App::default();
        let first_dir = first.path().display().to_string();
        if let Some(s) = app.active_session_mut() {
            s.session = Some(session_entry(&first_dir));
        }
        app.build_mention_index();
        assert!(
            app.mention_hits.iter().any(|h| h.label == "only-in-first.txt"),
            "{:?}",
            app.mention_hits.iter().map(|h| &h.label).collect::<Vec<_>>()
        );

        let second_dir = second.path().display().to_string();
        if let Some(s) = app.active_session_mut() {
            s.session = Some(session_entry(&second_dir));
        }
        app.build_mention_index();
        assert!(
            app.mention_hits.iter().any(|h| h.label == "only-in-second.txt"),
            "the index kept the previous project's files: {:?}",
            app.mention_hits.iter().map(|h| &h.label).collect::<Vec<_>>()
        );
        assert!(
            !app.mention_hits.iter().any(|h| h.label == "only-in-first.txt"),
            "{:?}",
            app.mention_hits.iter().map(|h| &h.label).collect::<Vec<_>>()
        );
    }

    /// Walking the same folder twice in a row must not re-walk it: the walk
    /// blocks the keystroke. But a second is the longest the index is trusted,
    /// because a file created a moment ago has to show up without a restart —
    /// the other half of the 12-11 complaint.
    #[test]
    fn the_index_is_cached_for_a_moment_and_then_refreshed() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("first.txt"), "x").expect("write");

        let mut app = App::default();
        let root = dir.path().display().to_string();
        if let Some(s) = app.active_session_mut() {
            s.session = Some(session_entry(&root));
        }
        app.build_mention_index();
        std::fs::write(dir.path().join("second.txt"), "x").expect("write");
        app.build_mention_index();

        let labels: Vec<&str> = app.mention_hits.iter().map(|h| h.label.as_str()).collect();
        assert!(
            !labels.contains(&"second.txt"),
            "the cache was skipped and the folder was walked again: {labels:?}"
        );

        // Once the cache is old, the same call sees the new file.
        app.mention_indexed_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
        app.build_mention_index();
        let labels: Vec<&str> = app.mention_hits.iter().map(|h| h.label.as_str()).collect();
        assert!(labels.contains(&"second.txt"), "{labels:?}");
    }

    /// The point of the whole lot: what the person cited reaches the model with
    /// its text, not as a path it may or may not open.
    #[test]
    fn a_cited_file_leaves_a_marker_and_travels_with_its_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("informe.md"), "# Informe\n\nTodo bien.\n").expect("write");
        let mut app = App::default();
        let root = dir.path().display().to_string();
        if let Some(s) = app.active_session_mut() {
            s.session = Some(session_entry(&root));
            s.input = "revisa @inf".to_string();
            s.input_cursor = s.input.len();
        }

        app.open_mention_popup();
        assert!(app.mention_popup_selected.is_some(), "the menu opened");
        app.accept_mention();

        let session = app.active_session().expect("a session");
        assert_eq!(session.input, "revisa [File 1]", "{}", session.input);
        assert_eq!(session.pending_citations.len(), 1);
        assert!(session
            .pending_citations[0]
            .path
            .ends_with("informe.md"));
        let note = blazer_core::citations::citation_note(&session.pending_citations);
        assert!(note.contains("# Informe"), "{note}");
        assert!(note.contains("Todo bien."), "{note}");
    }

    /// A picture is not a citation: it rides as an image of the turn, which is
    /// the one thing a model can actually look at.
    #[test]
    fn a_cited_picture_becomes_an_image_attachment() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("foto.png"), b"png").expect("write");
        let mut app = App::default();
        let root = dir.path().display().to_string();
        if let Some(s) = app.active_session_mut() {
            s.session = Some(session_entry(&root));
            s.input = "@foto".to_string();
            s.input_cursor = s.input.len();
        }

        app.open_mention_popup();
        app.accept_mention();

        let session = app.active_session().expect("a session");
        assert_eq!(session.pending_citations.len(), 0, "a picture is not text");
        assert_eq!(session.pending_images.len(), 1);
        assert!(session.input.contains("[Image 1]"), "{}", session.input);
    }

    /// The machine's own notes are offered next to the project's files, and say
    /// where they come from.
    #[test]
    fn a_note_under_blazer_is_offered_and_labelled() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("tempdir");
        if let Some(s) = App::default().active_session() {
            let _ = s;
        }
        let mut app = App::default();
        let root = dir.path().display().to_string();
        if let Some(s) = app.active_session_mut() {
            s.session = Some(session_entry(&root));
            s.input = "@".to_string();
            s.input_cursor = 1;
        }
        // A note in the global memory the agent reads.
        let memory = blazer_core::blazer_dir().join("memory");
        std::fs::create_dir_all(&memory).expect("memory dir");
        std::fs::write(memory.join("gustos.md"), "café\n").expect("write");

        app.open_mention_popup();
        let labels: Vec<&str> = app.mention_hits.iter().map(|h| h.label.as_str()).collect();
        let note = app
            .mention_hits
            .iter()
            .find(|h| h.label == "gustos.md")
            .unwrap_or_else(|| panic!("the note is offered: {labels:?}"));
        assert_eq!(note.origin, mentions::MentionOrigin::Blazer);
    }

    /// `@` in the middle of an address is not a mention, so the menu stays shut
    /// and the address stays as typed.
    #[test]
    fn an_at_inside_an_address_opens_nothing() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            s.input = "escribe a user@example.com".to_string();
            s.input_cursor = s.input.len();
        }
        app.open_mention_popup();
        assert_eq!(app.get_mention_filter(), "");
        assert!(app.mention_popup_selected.is_none(), "the menu stays shut");
        let session = app.active_session().expect("a session");
        assert_eq!(session.input, "escribe a user@example.com", "as typed");
    }
}
