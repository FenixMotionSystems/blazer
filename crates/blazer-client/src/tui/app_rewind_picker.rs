//! `/rewind`: go back to a message.
//!
//! This is what `/revert` did, with the point chosen the way a person thinks
//! about going back — by the message, not by a file snapshot. The chosen
//! message and everything after it are removed from the conversation; the files
//! come back only when asked, and only to the newest snapshot taken at or
//! before that message (`SnapshotManager` keeps one per edit).

use super::*;
use blazer_core::{Snapshot, SnapshotManager};
use std::path::Path;

/// One line of the picker: a message of this conversation.
#[derive(Clone)]
pub struct RewindEntry {
    /// Position in `session.messages`; what the rewind cuts at.
    pub index: usize,
    pub role: MessageRole,
    pub text: String,
}

/// What the person asked to undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewindScope {
    Conversation,
    ConversationAndFiles,
    /// The files back to that message, the conversation untouched: what the
    /// old `/revert` snapshot screen was for.
    FilesOnly,
}

impl RewindScope {
    /// The choices in the order the question lists them.
    pub const ALL: [RewindScope; 3] = [
        RewindScope::Conversation,
        RewindScope::ConversationAndFiles,
        RewindScope::FilesOnly,
    ];

    pub fn from_index(index: usize) -> Self {
        Self::ALL[index.min(Self::ALL.len() - 1)]
    }
}

/// The picker: the messages, and then the scope question.
#[derive(Clone)]
pub struct RewindPickerModal {
    pub entries: Vec<RewindEntry>,
    pub selected: usize,
    /// `Some(index in the transcript)` while the scope question is open.
    pub confirming: Option<usize>,
    /// Index into [`RewindScope::ALL`]: 0 = only the conversation, 1 = the
    /// conversation and the files, 2 = only the files.
    pub scope: usize,
}

impl RewindPickerModal {
    /// Test-only: the product reads the entry through `confirming_entry`.
    #[cfg(test)]
    pub fn chosen(&self) -> Option<&RewindEntry> {
        self.entries.get(self.selected)
    }

    /// The message the question is about, once one is chosen.
    pub fn confirming_entry(&self) -> Option<&RewindEntry> {
        let index = self.confirming?;
        self.entries.iter().find(|entry| entry.index == index)
    }

    pub fn scope(&self) -> RewindScope {
        RewindScope::from_index(self.scope)
    }
}

/// The messages the picker offers, newest first.
///
/// Only what was said: a tool result or a system notice is not a point anyone
/// remembers, and an assistant turn with no text (tools only) is not a place to
/// aim at either.
pub fn rewind_entries(messages: &[ChatMessage]) -> Vec<RewindEntry> {
    messages
        .iter()
        .enumerate()
        .filter(|(_, message)| match message.role {
            MessageRole::User | MessageRole::Assistant => !message.content.trim().is_empty(),
            MessageRole::System => false,
        })
        .map(|(index, message)| RewindEntry {
            index,
            role: message.role.clone(),
            text: message.content.clone(),
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

/// The snapshot the files must go back to for a message at `cutoff`: the newest
/// one taken at or before it. `None` when every snapshot is later — there is no
/// point that early to restore to.
pub fn snapshot_for_rewind(snapshots: &[Snapshot], cutoff: u64) -> Option<&Snapshot> {
    snapshots
        .iter()
        .filter(|snapshot| snapshot.timestamp <= cutoff)
        .max_by_key(|snapshot| snapshot.timestamp)
}

impl App {
    /// The workspace root the shadow repo lives in, as the rest of the TUI
    /// resolves it.
    fn workspace_root_for_snapshots() -> std::path::PathBuf {
        let cwd = std::env::current_dir().ok();
        cwd.as_deref()
            .and_then(|p| blazer_core::find_project_root(Some(p)).or_else(|| Some(p.to_path_buf())))
            .unwrap_or_else(|| std::path::PathBuf::from("."))
    }

    /// The disk id of the focused session, which is what the snapshots record.
    pub(super) fn rewind_session_id(&self) -> Option<String> {
        let session = self.active_session()?;
        Some(
            session
                .session
                .as_ref()
                .map(|entry| entry.id.clone())
                .unwrap_or_else(|| session.id.clone()),
        )
    }

    pub(super) fn open_rewind_picker(&mut self) -> Result<(), String> {
        let entries = self
            .active_session()
            .map(|session| rewind_entries(&session.messages))
            .unwrap_or_default();
        if entries.is_empty() {
            return Err(i18n::t_simple(&self.lang, "rewind-nothing").to_string());
        }
        self.modal = Some(AppModal::RewindPicker(RewindPickerModal {
            entries,
            selected: 0,
            confirming: None,
            scope: 0,
        }));
        self.modal_scroll = 0;
        Ok(())
    }

    pub(super) fn move_rewind_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::RewindPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.confirming.is_some() {
            // The second step is the list of choices, not the messages.
            let last = RewindScope::ALL.len() as isize - 1;
            modal.scope = (modal.scope as isize + delta).clamp(0, last) as usize;
            return true;
        }
        let last = modal.entries.len().saturating_sub(1);
        let next = (modal.selected as isize + delta).clamp(0, last as isize);
        modal.selected = next as usize;
        true
    }

    /// Enter: first chooses the message, then the scope. Returns false when no
    /// picker is open (the key goes on to whatever else wants it).
    pub(super) fn confirm_rewind_picker(&mut self) -> bool {
        let Some(AppModal::RewindPicker(modal)) = self.modal.as_ref() else {
            return false;
        };
        if modal.confirming.is_none() {
            let Some(entry) = modal.entries.get(modal.selected) else {
                return true;
            };
            let index = entry.index;
            if let Some(AppModal::RewindPicker(modal)) = self.modal.as_mut() {
                modal.confirming = Some(index);
                modal.scope = 0;
                // The question is a list of its own: its window starts on the
                // first answer.
                self.modal_scroll = 0;
            }
            return true;
        }

        let (index, scope) = match self.modal.as_ref() {
            Some(AppModal::RewindPicker(modal)) => {
                (modal.confirming.unwrap_or_default(), modal.scope())
            }
            _ => return true,
        };

        self.modal = None;
        self.modal_rendered_area = None;
        self.modal_scroll = 0;

        let workspace = Self::workspace_root_for_snapshots();
        let message = self.rewind_to_message_in(index, scope, &workspace);
        self.push_system_message(message);
        self.save_history();
        true
    }

    /// Cut the conversation at `index` and, when asked, put the files back to
    /// the newest snapshot taken at or before that message. Returns what to
    /// tell the person. The workspace is a parameter so a test can point it at
    /// a temporary shadow repo instead of the project's.
    pub(super) fn rewind_to_message_in(
        &mut self,
        index: usize,
        scope: RewindScope,
        workspace: &Path,
    ) -> String {
        let (cut, cutoff, session_id) = match self.active_session() {
            Some(session) => {
                let cut = index.min(session.messages.len());
                let cutoff = session
                    .messages
                    .get(cut.saturating_sub(1))
                    .map(|message| message.timestamp.timestamp().max(0) as u64)
                    .unwrap_or(0);
                (cut, cutoff, self.rewind_session_id())
            }
            None => return i18n::t_simple(&self.lang, "no-active-session").to_string(),
        };

        if scope == RewindScope::FilesOnly {
            return self.restore_files_for_rewind(workspace, cutoff, session_id.as_deref());
        }

        let mut message = i18n::t(
            &self.lang,
            "rewind-cut",
            &[("count", &(self.active_session().map_or(0, |s| s.messages.len()) - cut))],
        )
        .to_string();

        if scope == RewindScope::ConversationAndFiles {
            message.push('\n');
            message.push_str(&self.restore_files_for_rewind(workspace, cutoff, session_id.as_deref()));
        }

        if let Some(session) = self.active_session_mut() {
            session.messages.truncate(cut);
            session.scroll_offset = usize::MAX;
        }
        message
    }

    /// The file half. Never fatal: a conversation cut with a warning about the
    /// files is better than refusing to go back at all.
    fn restore_files_for_rewind(
        &self,
        workspace: &Path,
        cutoff: u64,
        session_id: Option<&str>,
    ) -> String {
        let manager = match SnapshotManager::new(workspace) {
            Ok(manager) => manager,
            Err(error) => {
                return i18n::t(&self.lang, "rewind-files-failed", &[("error", &error.to_string())])
                    .to_string()
            }
        };
        let snapshots = match manager.list(500) {
            Ok(snapshots) => snapshots,
            Err(error) => {
                return i18n::t(&self.lang, "rewind-files-failed", &[("error", &error.to_string())])
                    .to_string()
            }
        };
        let mine: Vec<Snapshot> = snapshots
            .into_iter()
            .filter(|snapshot| {
                session_id.is_none_or(|id| snapshot.session_id == id || id.is_empty())
            })
            .collect();
        if mine.is_empty() {
            return i18n::t_simple(&self.lang, "rewind-files-none").to_string();
        }
        let Some(snapshot) = snapshot_for_rewind(&mine, cutoff) else {
            return i18n::t_simple(&self.lang, "rewind-files-too-early").to_string();
        };
        match manager.rollback_to(&snapshot.id) {
            Ok(()) => i18n::t(
                &self.lang,
                "rewind-files-restored",
                &[("file", &snapshot.file_path)],
            )
            .to_string(),
            Err(error) => {
                i18n::t(&self.lang, "rewind-files-failed", &[("error", &error.to_string())])
                    .to_string()
            }
        }
    }

    pub(super) fn cancel_rewind_picker(&mut self) -> bool {
        let Some(AppModal::RewindPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.confirming.is_some() {
            modal.confirming = None;
            modal.scope = 0;
        } else {
            self.modal = None;
            self.modal_rendered_area = None;
            self.modal_scroll = 0;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn message(role: MessageRole, text: &str, at: i64) -> ChatMessage {
        ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role,
            content: text.to_string(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: Utc.timestamp_opt(at, 0).unwrap().into(),
        }
    }

    fn app_with(messages: Vec<ChatMessage>) -> App {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        if let Some(session) = app.active_session_mut() {
            session.messages = messages;
        }
        app
    }

    fn texts(app: &App) -> Vec<String> {
        app.active_session()
            .unwrap()
            .messages
            .iter()
            .map(|message| message.content.clone())
            .collect()
    }

    #[test]
    fn the_picker_offers_what_was_said_newest_first() {
        let app = app_with(vec![
            message(MessageRole::System, "bienvenido", 0),
            message(MessageRole::User, "uno", 1),
            message(MessageRole::Assistant, "dos", 2),
            message(MessageRole::User, "tres", 3),
        ]);
        let entries = rewind_entries(&app.active_session().unwrap().messages);
        let labels: Vec<&str> = entries.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(labels, vec!["tres", "dos", "uno"]);
        assert_eq!(entries[0].index, 3, "the index is where the cut lands");
    }

    /// Choosing a message removes it and everything after it, and leaves the
    /// files alone unless the files were asked for.
    #[test]
    fn rewinding_cuts_the_conversation_and_only_then_the_files() {
        let workspace = tempfile::tempdir().unwrap();
        let mut app = app_with(vec![
            message(MessageRole::User, "uno", 10),
            message(MessageRole::Assistant, "dos", 20),
            message(MessageRole::User, "tres", 30),
        ]);

        let answer = app.rewind_to_message_in(2, RewindScope::Conversation, workspace.path());
        assert_eq!(texts(&app), vec!["uno", "dos"]);
        assert!(!answer.trim().is_empty());
    }

    /// The file half restores the newest snapshot at or before the message —
    /// nothing later.
    #[test]
    fn the_snapshot_is_the_newest_one_at_or_before_the_message() {
        let snapshots = vec![
            Snapshot {
                id: "a".into(),
                session_id: "s".into(),
                tool: "edit_file".into(),
                file_path: "uno.txt".into(),
                description: String::new(),
                timestamp: 100,
            },
            Snapshot {
                id: "b".into(),
                session_id: "s".into(),
                tool: "edit_file".into(),
                file_path: "dos.txt".into(),
                description: String::new(),
                timestamp: 200,
            },
            Snapshot {
                id: "c".into(),
                session_id: "s".into(),
                tool: "edit_file".into(),
                file_path: "tres.txt".into(),
                description: String::new(),
                timestamp: 300,
            },
        ];
        assert_eq!(snapshot_for_rewind(&snapshots, 250).map(|s| s.id.as_str()), Some("b"));
        assert_eq!(snapshot_for_rewind(&snapshots, 200).map(|s| s.id.as_str()), Some("b"));
        assert_eq!(snapshot_for_rewind(&snapshots, 99).map(|s| s.id.as_str()), None);
    }

    /// End to end against a real shadow repo: the file comes back when the
    /// files are asked for, and stays as it is when they are not.
    ///
    /// The shadow repo really commits, so the test needs a HOME of its own with
    /// an identity in it: another test moving HOME is exactly what made this
    /// fail under the full suite.
    #[test]
    fn the_files_come_back_only_when_asked() {
        let home = crate::tui::test_env::HomeGuard::new();
        std::fs::write(
            home.path().join(".gitconfig"),
            "[user]\n\tname = Test\n\temail = test@example.com\n",
        )
        .unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let manager = SnapshotManager::new(workspace.path()).unwrap();
        let file = workspace.path().join("nota.txt");
        std::fs::write(&file, "primera").unwrap();
        manager
            .take_snapshot("s1", "write_file", "nota.txt", "escribir nota")
            .unwrap();
        std::fs::write(&file, "segunda").unwrap();

        // A message from the future of the snapshot: it is the cutoff.
        let later = Utc::now().timestamp() + 10;
        let messages = vec![
            message(MessageRole::User, "uno", later - 20),
            message(MessageRole::User, "dos", later),
        ];

        let mut keeping = app_with(messages.clone());
        keeping.rewind_to_message_in(2, RewindScope::Conversation, workspace.path());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "segunda");

        let mut restoring = app_with(messages);
        if let Some(session) = restoring.active_session_mut() {
            session.session = Some(blazer_core::SessionIndexEntry {
                id: "s1".to_string(),
                title: None,
                preview: None,
                project_dir: None,
                agent_slug: None,
                model: None,
                provider_id: None,
                parent_session_id: None,
                origin: None,
                created_at: String::new(),
                last_updated: String::new(),
            });
        }
        let answer = restoring.rewind_to_message_in(2, RewindScope::ConversationAndFiles, workspace.path());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "primera",
            "{answer}"
        );
        assert_eq!(texts(&restoring), vec!["uno", "dos"]);

        // Only the files: what the old `/revert` screen did. The edit goes
        // back and the whole conversation stays.
        std::fs::write(&file, "segunda").unwrap();
        let mut files_only = app_with(vec![
            message(MessageRole::User, "uno", later - 20),
            message(MessageRole::User, "dos", later),
            message(MessageRole::Assistant, "tres", later),
        ]);
        if let Some(session) = files_only.active_session_mut() {
            session.session = restoring.active_session().and_then(|s| s.session.clone());
        }
        let answer = files_only.rewind_to_message_in(2, RewindScope::FilesOnly, workspace.path());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "primera", "{answer}");
        assert_eq!(texts(&files_only), vec!["uno", "dos", "tres"], "the conversation stays");
    }

    /// No snapshot that early: the conversation is cut, and the person is told
    /// the files were left as they are.
    #[test]
    fn a_rewind_without_a_snapshot_still_cuts_and_says_so() {
        let home = crate::tui::test_env::HomeGuard::new();
        std::fs::write(
            home.path().join(".gitconfig"),
            "[user]\n\tname = Test\n\temail = test@example.com\n",
        )
        .unwrap();
        let workspace = tempfile::tempdir().unwrap();
        SnapshotManager::new(workspace.path()).unwrap();
        let mut app = app_with(vec![
            message(MessageRole::User, "uno", Utc::now().timestamp()),
            message(MessageRole::Assistant, "dos", Utc::now().timestamp()),
        ]);

        let answer = app.rewind_to_message_in(
            1,
            RewindScope::ConversationAndFiles,
            workspace.path(),
        );
        assert_eq!(texts(&app), vec!["uno"]);
        assert!(answer.contains("archivo"), "{answer}");
    }

    /// The two steps of the modal: pick the message, then the scope.
    #[test]
    fn the_picker_asks_for_the_scope_after_the_message() {
        let mut app = app_with(vec![
            message(MessageRole::User, "uno", 1),
            message(MessageRole::Assistant, "dos", 2),
        ]);
        app.open_rewind_picker().unwrap();
        assert!(app.confirm_rewind_picker(), "the first Enter chooses");
        match app.modal.as_ref() {
            Some(AppModal::RewindPicker(modal)) => {
                assert!(modal.confirming.is_some());
                assert_eq!(modal.scope, 0);
            }
            _ => panic!("the picker stays open for the second question"),
        }
        app.move_rewind_picker_selection(1);
        match app.modal.as_ref() {
            Some(AppModal::RewindPicker(modal)) => assert_eq!(modal.scope, 1),
            _ => panic!("the picker is still open"),
        }
        // Three choices: the third is only the files, and it stops there.
        app.move_rewind_picker_selection(1);
        app.move_rewind_picker_selection(1);
        match app.modal.as_ref() {
            Some(AppModal::RewindPicker(modal)) => {
                assert_eq!(modal.scope, 2);
                assert_eq!(modal.scope(), RewindScope::FilesOnly);
            }
            _ => panic!("the picker is still open"),
        }
        app.move_rewind_picker_selection(-1);
        assert!(app.cancel_rewind_picker());
        assert!(matches!(app.modal, Some(AppModal::RewindPicker(_))), "Esc goes back to the list");
        assert!(app.cancel_rewind_picker());
        assert!(app.modal.is_none(), "Esc again closes");
    }
}
