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

    /// Build the file index by walking the session's project dir.
    /// Falls back to "." when no project dir is known.
    ///
    /// Cached **per root**, not once and forever: the index is App-global while
    /// the root comes from the active session, so a cache keyed on "is it
    /// empty?" served the first project's files to every session opened after
    /// it.
    pub(super) fn build_file_index(&mut self) {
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
        if self.file_index_root.as_deref() == Some(root.as_str()) {
            return;
        }
        let mut files: Vec<String> = Vec::new();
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
            if let Ok(entry) = entry {
                if entry.file_type().is_file() {
                    let path = entry.path().display().to_string();
                    let path = path
                        .trim_start_matches(&format!("{root}/"))
                        .trim_start_matches(".\\")
                        .trim_start_matches("./")
                        .to_string();
                    files.push(path);
                }
            }
        }
        files.sort();
        self.file_index = files;
        self.file_index_root = Some(root);
    }

    /// Text after the last '@' up to cursor (the mention filter)
    pub(super) fn get_mention_filter(&self) -> String {
        let input = self
            .active_session()
            .map_or(String::new(), |s| s.input.clone());
        let cursor = self.active_session().map_or(0, |s| s.input_cursor);
        let before = &input[..cursor];
        if let Some(at_pos) = before.rfind('@') {
            before[at_pos + 1..].to_string()
        } else {
            String::new()
        }
    }

    /// Filtered file indices matching the current mention filter
    pub(super) fn filtered_mentions(&self) -> Vec<usize> {
        let filter = self.get_mention_filter().to_lowercase();
        self.file_index
            .iter()
            .enumerate()
            .filter(|(_, f)| filter.is_empty() || f.to_lowercase().contains(&filter))
            .map(|(i, _)| i)
            .take(8)
            .collect()
    }

    /// Insert selected mention into input, replacing @<filter> with @<path>
    pub(super) fn accept_mention(&mut self) {
        let mentions = self.filtered_mentions();
        let selected = self.mention_popup_selected.unwrap_or(0);
        if let Some(&file_idx) = mentions.get(selected) {
            let file_path = self.file_index[file_idx].clone();
            if is_image_path(&file_path) {
                // Remove the @... fragment from the input; the cursor is then
                // sitting exactly where the person named the file, which is
                // where its marker belongs.
                if let Some(s) = self.active_session_mut() {
                    let before = &s.input[..s.input_cursor];
                    if let Some(at_pos) = before.rfind('@') {
                        let after = s.input[s.input_cursor..].to_string();
                        s.input = format!("{}{}", &s.input[..at_pos], after.trim_start());
                        s.input_cursor = at_pos;
                    }
                }
                let root = self
                    .file_index_root
                    .clone()
                    .unwrap_or_else(|| ".".to_string());
                self.attach_image_at_cursor(mention_absolute_path(&root, &file_path));
            } else {
                if let Some(s) = self.active_session_mut() {
                    let before = &s.input[..s.input_cursor];
                    if let Some(at_pos) = before.rfind('@') {
                        let new_input = format!(
                            "{}{}{}",
                            &s.input[..at_pos + 1],
                            file_path,
                            &s.input[s.input_cursor..]
                        );
                        s.input_cursor = at_pos + 1 + file_path.len();
                        s.input = new_input;
                    }
                }
            }
        }
    }
}

/// Where a `@` hit actually lives on disk.
///
/// The index stores paths relative to the folder it was walked from, which is
/// the session's project dir — **not** the process's working directory, which
/// is wherever the TUI happened to be launched from. Resolving against the
/// latter is how `@photo.png` ended up attaching a path that doesn't exist.
pub(super) fn mention_absolute_path(root: &str, hit: &str) -> String {
    let hit_path = std::path::Path::new(hit);
    if hit_path.is_absolute() {
        return hit.to_string();
    }
    let root_path = std::path::Path::new(root);
    let base = if root_path.is_absolute() {
        root_path.to_path_buf()
    } else if root == "." {
        std::env::current_dir().unwrap_or_default()
    } else {
        std::env::current_dir().unwrap_or_default().join(root_path)
    };
    base.join(hit_path).to_string_lossy().into_owned()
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
        app.build_file_index();
        assert!(
            app.file_index.iter().any(|f| f == "only-in-first.txt"),
            "{:?}",
            app.file_index
        );

        let second_dir = second.path().display().to_string();
        if let Some(s) = app.active_session_mut() {
            s.session = Some(session_entry(&second_dir));
        }
        app.build_file_index();
        assert!(
            app.file_index.iter().any(|f| f == "only-in-second.txt"),
            "the index kept the previous project's files: {:?}",
            app.file_index
        );
        assert!(
            !app.file_index.iter().any(|f| f == "only-in-first.txt"),
            "{:?}",
            app.file_index
        );
    }

    /// Walking the same folder twice in a row must not re-walk it: that is the
    /// whole point of the cache, and the walk blocks the keystroke.
    #[test]
    fn staying_in_the_same_project_does_not_re_walk_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("first.txt"), "x").expect("write");

        let mut app = App::default();
        let root = dir.path().display().to_string();
        if let Some(s) = app.active_session_mut() {
            s.session = Some(session_entry(&root));
        }
        app.build_file_index();
        std::fs::write(dir.path().join("second.txt"), "x").expect("write");
        app.build_file_index();

        assert_eq!(
            app.file_index.len(),
            1,
            "the cache was skipped and the folder was walked again: {:?}",
            app.file_index
        );
    }

    #[test]
    fn a_hit_resolves_against_the_folder_it_was_indexed_from() {
        assert_eq!(
            mention_absolute_path("/home/j/proyectos/blazer", "assets/logo.png"),
            "/home/j/proyectos/blazer/assets/logo.png"
        );
    }

    #[test]
    fn an_absolute_hit_is_left_alone() {
        assert_eq!(
            mention_absolute_path("/home/j/proyectos/blazer", "/tmp/shot.png"),
            "/tmp/shot.png"
        );
    }
}
