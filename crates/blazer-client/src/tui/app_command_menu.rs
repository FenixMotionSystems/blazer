use super::*;

impl App {
    pub(super) fn filtered_commands(&self) -> Vec<usize> {
        let input = self
            .active_session()
            .map_or(String::new(), |s| s.input.clone());
        let Some(prefix) = slash_menu_query(&input) else {
            return vec![];
        };
        COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, (name, short, _))| {
                prefix.is_empty() || name.starts_with(prefix) || short.starts_with(prefix)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Build file index by walking the session's project dir (cached after first call).
    /// Falls back to "." when no project dir is known.
    pub(super) fn build_file_index(&mut self) {
        if !self.file_index.is_empty() {
            return;
        }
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
        let mut files: Vec<String> = Vec::new();
        for entry in WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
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
                let abs_path = if std::path::Path::new(&file_path).is_absolute() {
                    file_path.clone()
                } else {
                    std::env::current_dir()
                        .ok()
                        .map(|d| d.join(&file_path).to_string_lossy().into_owned())
                        .unwrap_or(file_path.clone())
                };
                self.attach_image_at_cursor(abs_path);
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
