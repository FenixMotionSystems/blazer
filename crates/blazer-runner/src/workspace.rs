use anyhow::{Context, Result};
use blazer_common::sandbox::WorkspaceManifest;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind { Ephemeral, Persistent }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceMeta {
    pub id: String,
    pub name: Option<String>,
    pub kind: Kind,
    pub created_at: String,
    pub last_used_at: String,
}

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    index_lock: Arc<Mutex<()>>,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self { root, index_lock: Arc::new(Mutex::new(())) }
    }

    fn index_path(&self) -> PathBuf { self.root.join("index.json") }
    fn ws_dir(&self, id: &str) -> PathBuf { self.root.join(id) }

    /// Workspace ids are server-generated UUIDs. Reject anything else so a crafted
    /// id (e.g. "../../etc") can never escape the workspaces root into an arbitrary
    /// host path for a rw bind (exec) or a `remove_dir_all` (delete).
    fn ensure_valid_id(id: &str) -> Result<()> {
        if uuid::Uuid::parse_str(id).is_ok() {
            Ok(())
        } else {
            anyhow::bail!("invalid workspace id")
        }
    }

    pub fn create(&self, name: Option<String>, kind: Kind) -> Result<WorkspaceMeta> {
        let id = uuid::Uuid::new_v4().to_string();
        let base = self.ws_dir(&id);
        for sub in ["repo", "scratch", "scratch/tmp", "artifacts", "logs", "attachments"] {
            std::fs::create_dir_all(base.join(sub)).with_context(|| format!("mkdir {sub}"))?;
        }
        let now = chrono::Utc::now().to_rfc3339();
        let meta = WorkspaceMeta { id, name, kind, created_at: now.clone(), last_used_at: now };
        self.upsert_index(&meta)?;
        Ok(meta)
    }

    pub fn list(&self) -> Result<Vec<WorkspaceMeta>> {
        let _g = self.index_lock.lock().unwrap();
        let p = self.index_path();
        if !p.exists() { return Ok(vec![]); }
        Ok(serde_json::from_str(&std::fs::read_to_string(p)?).unwrap_or_default())
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        Self::ensure_valid_id(id)?;
        let _g = self.index_lock.lock().unwrap();
        let dir = self.ws_dir(id);
        if dir.exists() { std::fs::remove_dir_all(&dir)?; }
        let p = self.index_path();
        if p.exists() {
            let mut all: Vec<WorkspaceMeta> = serde_json::from_str(&std::fs::read_to_string(&p)?).unwrap_or_default();
            all.retain(|m| m.id != id);
            std::fs::write(&p, serde_json::to_string_pretty(&all)?)?;
        }
        Ok(())
    }

    pub fn touch(&self, id: &str) -> Result<()> {
        let mut metas = self.list()?;
        if let Some(m) = metas.iter_mut().find(|m| m.id == id) {
            m.last_used_at = chrono::Utc::now().to_rfc3339();
            let clone = m.clone();
            self.upsert_index(&clone)?;
        }
        Ok(())
    }

    fn upsert_index(&self, meta: &WorkspaceMeta) -> Result<()> {
        let _g = self.index_lock.lock().unwrap();
        let p = self.index_path();
        let mut all: Vec<WorkspaceMeta> = if p.exists() {
            serde_json::from_str(&std::fs::read_to_string(&p)?).unwrap_or_default()
        } else { vec![] };
        match all.iter_mut().find(|m| m.id == meta.id) {
            Some(existing) => *existing = meta.clone(),
            None => all.push(meta.clone()),
        }
        std::fs::write(&p, serde_json::to_string_pretty(&all)?)?;
        Ok(())
    }

    /// Build the bwrap manifest for this workspace (web surface = bwrap on).
    pub fn manifest(&self, id: &str) -> Result<WorkspaceManifest> {
        Self::ensure_valid_id(id)?;
        let base = self.ws_dir(id);
        if !base.is_dir() { anyhow::bail!("workspace {id} not found"); }
        Ok(WorkspaceManifest {
            surface: Some("web".into()),
            workspace_root: base.clone(),
            repo_dir: Some(base.join("repo")),
            attachments_dir: base.join("attachments"),
            artifacts_dir: base.join("artifacts"),
            scratch_dir: base.join("scratch"),
            logs_dir: base.join("logs"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn create_makes_dirs_and_index_entry() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let ws = store.create(Some("demo".into()), Kind::Persistent).unwrap();
        assert!(dir.path().join(&ws.id).join("repo").is_dir());
        assert!(dir.path().join(&ws.id).join("scratch").is_dir());
        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name.as_deref(), Some("demo"));
    }

    #[test]
    fn rejects_path_traversal_workspace_id() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        // A crafted id must never escape the workspaces root.
        assert!(store.manifest("../../etc").is_err());
        assert!(store.delete("../../etc/../foo").is_err());
        assert!(store.manifest("not-a-uuid").is_err());
        // Legit uuid ids still resolve.
        let ws = store.create(None, Kind::Ephemeral).unwrap();
        assert!(store.manifest(&ws.id).is_ok());
        assert!(store.delete(&ws.id).is_ok());
    }

    #[test]
    fn manifest_points_at_workspace_subdirs() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let ws = store.create(None, Kind::Ephemeral).unwrap();
        let m = store.manifest(&ws.id).unwrap();
        assert_eq!(m.scratch_dir, dir.path().join(&ws.id).join("scratch"));
        assert!(m.is_web_surface());
    }
}
