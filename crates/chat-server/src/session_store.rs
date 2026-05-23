use anyhow::{Context, Result};
use blazer_common::protocol::{ChatMessage, Session};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;
use tracing::debug;

/// JSONL-based session persistence.
///
/// Layout on disk:
/// ```text
/// sessions_dir/
///   index.jsonl          <- one Session per line
///   {session_id}.jsonl   <- one ChatMessage per line
/// ```
pub struct SessionStore {
    sessions_dir: PathBuf,
    index: RwLock<HashMap<String, Session>>,
}

impl SessionStore {
    pub async fn new(sessions_dir: &Path) -> Result<Self> {
        tokio::fs::create_dir_all(sessions_dir)
            .await
            .with_context(|| format!("Failed to create sessions dir: {:?}", sessions_dir))?;

        let mut index = HashMap::new();
        let index_path = sessions_dir.join("index.jsonl");

        if index_path.exists() {
            let text = tokio::fs::read_to_string(&index_path).await?;
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Session>(line) {
                    Ok(session) => {
                        index.insert(session.id.clone(), session);
                    }
                    Err(e) => {
                        tracing::warn!("Skipping corrupt index line: {}", e);
                    }
                }
            }
            debug!("Loaded {} sessions from index", index.len());
        }

        Ok(Self {
            sessions_dir: sessions_dir.to_path_buf(),
            index: RwLock::new(index),
        })
    }

    // -------------------------------------------------------------------------
    // Session CRUD
    // -------------------------------------------------------------------------

    pub async fn list_sessions(&self) -> Vec<Session> {
        let index = self.index.read().await;
        let mut sessions: Vec<Session> = index.values().cloned().collect();
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        sessions
    }

    pub async fn create_session(&self, name: String) -> Result<Session> {
        let session = Session::new(name, "chat".into(), "chat".into());
        {
            let mut index = self.index.write().await;
            index.insert(session.id.clone(), session.clone());
        }

        // Create empty JSONL file
        let msg_path = self.session_path(&session.id);
        tokio::fs::write(&msg_path, "").await?;

        self.persist_index().await?;
        Ok(session)
    }

    pub async fn get_session(&self, id: &str) -> Option<Session> {
        let index = self.index.read().await;
        index.get(id).cloned()
    }

    pub async fn delete_session(&self, id: &str) -> Result<bool> {
        let existed = {
            let mut index = self.index.write().await;
            index.remove(id).is_some()
        };

        if existed {
            let msg_path = self.session_path(id);
            let _ = tokio::fs::remove_file(&msg_path).await;
            self.persist_index().await?;
        }

        Ok(existed)
    }

    // -------------------------------------------------------------------------
    // Messages
    // -------------------------------------------------------------------------

    pub async fn get_messages(&self, session_id: &str) -> Result<Vec<ChatMessage>> {
        let path = self.session_path(session_id);
        if !path.exists() {
            return Ok(Vec::new());
        }

        let text = tokio::fs::read_to_string(&path).await?;
        let mut messages = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<ChatMessage>(line) {
                Ok(msg) => messages.push(msg),
                Err(e) => {
                    tracing::warn!("Skipping corrupt message line: {}", e);
                }
            }
        }
        Ok(messages)
    }

    pub async fn append_message(&self, session_id: &str, message: &ChatMessage) -> Result<()> {
        let path = self.session_path(session_id);
        let mut line = serde_json::to_string(message)?;
        line.push('\n');

        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await?;
        file.write_all(line.as_bytes()).await?;

        // Update session metadata
        {
            let mut index = self.index.write().await;
            if let Some(session) = index.get_mut(session_id) {
                session.message_count += 1;
                session.updated_at = chrono::Utc::now();
            }
        }

        // Persist index periodically (every write for simplicity)
        self.persist_index().await?;

        Ok(())
    }

    // -------------------------------------------------------------------------
    // Internal
    // -------------------------------------------------------------------------

    fn session_path(&self, session_id: &str) -> PathBuf {
        self.sessions_dir.join(format!("{}.jsonl", session_id))
    }

    async fn persist_index(&self) -> Result<()> {
        let index = self.index.read().await;
        let mut content = String::new();
        for session in index.values() {
            content.push_str(&serde_json::to_string(session)?);
            content.push('\n');
        }
        let path = self.sessions_dir.join("index.jsonl");
        tokio::fs::write(&path, content).await?;
        Ok(())
    }
}
