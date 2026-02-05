// Session management - SQLite-based session storage (skeleton)
#![allow(dead_code)]

use anyhow::Result;
use codex_common::Session;
use std::path::PathBuf;

pub struct SessionManager {
    // db: sqlx::SqlitePool,
    current_workspace: Option<PathBuf>,
}

impl SessionManager {
    pub async fn new(_db_path: PathBuf) -> Result<Self> {
        // TODO: Initialize SQLite database
        // let pool = sqlx::SqlitePool::connect(&format!("sqlite:{}", db_path.display())).await?;
        // TODO: Run migrations
        
        Ok(Self {
            current_workspace: None,
        })
    }

    pub async fn create_session(
        &mut self,
        name: String,
        mode: String,
        workspace: PathBuf,
    ) -> Result<Session> {
        // TODO: Insert into database
        Ok(Session::new(name, mode, workspace.display().to_string()))
    }

    pub async fn list_for_workspace(&self, _workspace: &PathBuf) -> Result<Vec<Session>> {
        // TODO: Query database
        Ok(Vec::new())
    }

    pub async fn load_session(&mut self, _id: &str) -> Result<Session> {
        // TODO: Query database
        unimplemented!()
    }

    pub async fn delete_session(&mut self, _id: &str) -> Result<()> {
        // TODO: Delete from database
        Ok(())
    }
}
