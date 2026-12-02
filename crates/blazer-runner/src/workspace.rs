use anyhow::{Context, Result};
use blazer_common::sandbox::WorkspaceManifest;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Ephemeral,
    Persistent,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceMeta {
    pub id: String,
    pub name: Option<String>,
    pub kind: Kind,
    /// Opaque scope token. The runner stores and returns it without interpreting
    /// its meaning; authorization belongs to the caller that owns the scope.
    #[serde(default)]
    pub owner_scope: Option<String>,
    /// Optional template this workspace was seeded from (see `profiles`).
    #[serde(default)]
    pub profile: Option<String>,
    pub created_at: String,
    pub last_used_at: String,
}

/// Has an ephemeral workspace been idle past its TTL? Persistent workspaces never
/// expire by time. Returns false for persistent kinds or unparseable timestamps
/// (fail-safe: never reap on a parse error).
pub fn is_idle_expired(
    meta: &WorkspaceMeta,
    now: chrono::DateTime<chrono::Utc>,
    ttl_secs: i64,
) -> bool {
    if meta.kind != Kind::Ephemeral {
        return false;
    }
    match chrono::DateTime::parse_from_rfc3339(&meta.last_used_at) {
        Ok(last) => (now - last.with_timezone(&chrono::Utc)).num_seconds() > ttl_secs,
        Err(_) => false,
    }
}

/// Recursively sum the byte size of a directory's regular files. Best-effort:
/// unreadable entries are skipped rather than aborting the whole walk.
pub fn dir_size_bytes(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            total += dir_size_bytes(&entry.path());
        } else if ft.is_file() {
            if let Ok(meta) = entry.metadata() {
                total += meta.len();
            }
        }
    }
    total
}

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    index_lock: Arc<Mutex<()>>,
    /// In-flight exec count per workspace id, so callers (the server) can show a
    /// live "executing command" status. Lives in memory: a restart clears it,
    /// which is correct (nothing is executing right after a restart).
    busy: Arc<Mutex<HashMap<String, u32>>>,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            index_lock: Arc::new(Mutex::new(())),
            busy: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Mark a workspace as running a command (increments its in-flight counter).
    pub fn mark_busy(&self, id: &str) {
        *self.busy.lock().unwrap().entry(id.to_string()).or_insert(0) += 1;
    }

    /// Mark one command as finished (decrements; removes at zero).
    pub fn mark_idle(&self, id: &str) {
        let mut guard = self.busy.lock().unwrap();
        if let Some(count) = guard.get_mut(id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                guard.remove(id);
            }
        }
    }

    /// Ids of workspaces currently running at least one command.
    pub fn busy_ids(&self) -> Vec<String> {
        self.busy.lock().unwrap().keys().cloned().collect()
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("index.json")
    }
    fn ws_dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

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

    /// Test-only shortcut of [`Store::create_with_scope`]: the HTTP API always
    /// passes a scope, so nothing else calls it.
    #[cfg(test)]
    pub fn create(
        &self,
        name: Option<String>,
        kind: Kind,
        profile: Option<String>,
    ) -> Result<WorkspaceMeta> {
        self.create_with_scope(name, kind, profile, None)
    }

    /// Create a workspace while carrying an opaque scope token.
    pub fn create_with_scope(
        &self,
        name: Option<String>,
        kind: Kind,
        profile: Option<String>,
        owner_scope: Option<String>,
    ) -> Result<WorkspaceMeta> {
        let id = uuid::Uuid::new_v4().to_string();
        let base = self.ws_dir(&id);
        for sub in [
            "repo",
            "scratch",
            "scratch/tmp",
            "artifacts",
            "logs",
            "attachments",
        ] {
            std::fs::create_dir_all(base.join(sub)).with_context(|| format!("mkdir {sub}"))?;
        }
        // Seed the workspace with its template's guidance so an agent (or a human
        // poking at the volume) sees what the workspace is for and how to use it.
        if let Some(p) = profile.as_deref() {
            if let Some(tpl) = crate::profiles::lookup(p) {
                let _ = std::fs::write(base.join("WORKSPACE.md"), tpl.guidance_markdown());
            }
        }
        let now = chrono::Utc::now().to_rfc3339();
        let meta = WorkspaceMeta {
            id,
            name,
            kind,
            owner_scope,
            profile,
            created_at: now.clone(),
            last_used_at: now,
        };
        self.upsert_index(&meta)?;
        Ok(meta)
    }

    /// Delete every ephemeral workspace that is idle past `ttl_secs`, plus (when
    /// `max_mb` is set) any ephemeral workspace whose on-disk size exceeds the cap.
    /// Persistent workspaces are never touched. Returns the ids reaped.
    pub fn reap(&self, ttl_secs: i64, max_mb: Option<u64>) -> Result<Vec<String>> {
        let now = chrono::Utc::now();
        let mut reaped = Vec::new();
        for meta in self.list()? {
            if meta.kind != Kind::Ephemeral {
                continue;
            }
            let expired = is_idle_expired(&meta, now, ttl_secs);
            let oversized = match max_mb {
                Some(cap) => {
                    dir_size_bytes(&self.ws_dir(&meta.id)) > cap.saturating_mul(1024 * 1024)
                }
                None => false,
            };
            if expired || oversized {
                if self.delete(&meta.id).is_ok() {
                    reaped.push(meta.id);
                }
            }
        }
        Ok(reaped)
    }

    pub fn list(&self) -> Result<Vec<WorkspaceMeta>> {
        let _g = self.index_lock.lock().unwrap();
        let p = self.index_path();
        if !p.exists() {
            return Ok(vec![]);
        }
        Ok(serde_json::from_str(&std::fs::read_to_string(p)?).unwrap_or_default())
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        Self::ensure_valid_id(id)?;
        let _g = self.index_lock.lock().unwrap();
        let dir = self.ws_dir(id);
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        let p = self.index_path();
        if p.exists() {
            let mut all: Vec<WorkspaceMeta> =
                serde_json::from_str(&std::fs::read_to_string(&p)?).unwrap_or_default();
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

    /// Cluster ephemeral workspaces that look alike (same profile) so the caller
    /// can suggest consolidating them into one kept workspace instead of letting
    /// near-duplicates pile up and get reaped over and over. Returns clusters of at
    /// least `min_cluster` members, each as `(profile, [ids])`, largest first.
    pub fn consolidation_suggestions(
        &self,
        min_cluster: usize,
    ) -> Result<Vec<(String, Vec<String>)>> {
        let min = min_cluster.max(2);
        let mut by_profile: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for meta in self.list()? {
            if meta.kind != Kind::Ephemeral {
                continue;
            }
            if let Some(profile) = meta.profile.clone() {
                by_profile.entry(profile).or_default().push(meta.id);
            }
        }
        let mut clusters: Vec<(String, Vec<String>)> = by_profile
            .into_iter()
            .filter(|(_, ids)| ids.len() >= min)
            .collect();
        clusters.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
        Ok(clusters)
    }

    /// Read the workspace's living skill document (`WORKSPACE.md`) if present.
    /// This is the "how to use this workspace, what's here, known issues" doc the
    /// agent maintains; the server injects it into host capabilities on re-entry.
    pub fn read_doc(&self, id: &str) -> Result<Option<String>> {
        Self::ensure_valid_id(id)?;
        match std::fs::read_to_string(self.ws_dir(id).join("WORKSPACE.md")) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Change the workspace's profile in place: update `meta.profile` and re-seed
    /// WORKSPACE.md with the new profile's guidance, **preserving** the agent's
    /// accumulated content (What's here / Known issues / Self-improvement log) by
    /// keeping everything after the new guidance's `---\n## What's here` marker
    /// from the previous file when present. No-op if already on `profile`.
    pub fn set_profile(&self, id: &str, profile: &str) -> Result<WorkspaceMeta> {
        Self::ensure_valid_id(id)?;
        let tpl = crate::profiles::lookup(profile)
            .ok_or_else(|| anyhow::anyhow!("unknown profile '{profile}'"))?;
        let mut metas = self.list()?;
        let m = metas
            .iter_mut()
            .find(|m| m.id == id)
            .ok_or_else(|| anyhow::anyhow!("workspace {id} not found"))?;
        if m.profile.as_deref() == Some(profile) {
            return Ok(m.clone());
        }
        // Preserve agent-maintained body: split previous WORKSPACE.md at the
        // "## What's here" section and keep that tail (plus everything after).
        let ws = self.ws_dir(id);
        let doc_path = ws.join("WORKSPACE.md");
        let previous = std::fs::read_to_string(&doc_path).unwrap_or_default();
        let new_guidance = tpl.guidance_markdown();
        let combined = if let Some(pos) = previous.find("## What's here") {
            // Keep from "## What's here" onward, appended to the new guidance
            // (which already ends with a self-improvement section — strip the
            // trailing empty sections from new_guidance to avoid duplication).
            let mut base = new_guidance;
            // Drop the trailing "## What's here ... ## Self-improvement log ... (empty)"
            // block from new_guidance so we don't duplicate it with the preserved tail.
            if let Some(cut) = base.find("## What's here") {
                base.truncate(cut);
            }
            format!("{}{}", base, &previous[pos..])
        } else {
            new_guidance
        };
        std::fs::write(&doc_path, combined)
            .with_context(|| format!("writing workspace guide {}", doc_path.display()))?;
        m.profile = Some(profile.to_string());
        m.last_used_at = chrono::Utc::now().to_rfc3339();
        let updated = m.clone();
        self.upsert_index(&updated)?;
        Ok(updated)
    }

    /// Promote an ephemeral workspace to persistent: it stops being garbage-
    /// collected and (optionally) gets a friendly name. This is the mechanic
    /// behind "this throwaway workspace turned out useful — keep it".
    ///
    /// Test-only shortcut of [`Store::promote_with_scope`]: the HTTP API always
    /// passes a scope, so nothing else calls it.
    #[cfg(test)]
    pub fn promote(&self, id: &str, name: Option<String>) -> Result<WorkspaceMeta> {
        self.promote_with_scope(id, name, None)
    }

    /// Promote a workspace and optionally attach an opaque scope. The runner
    /// deliberately does not validate or interpret this value.
    pub fn promote_with_scope(
        &self,
        id: &str,
        name: Option<String>,
        owner_scope: Option<String>,
    ) -> Result<WorkspaceMeta> {
        Self::ensure_valid_id(id)?;
        let mut metas = self.list()?;
        let m = metas
            .iter_mut()
            .find(|m| m.id == id)
            .ok_or_else(|| anyhow::anyhow!("workspace {id} not found"))?;
        m.kind = Kind::Persistent;
        if let Some(name) = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
            m.name = Some(name);
        }
        if owner_scope.is_some() {
            m.owner_scope = owner_scope;
        }
        m.last_used_at = chrono::Utc::now().to_rfc3339();
        let updated = m.clone();
        self.upsert_index(&updated)?;
        Ok(updated)
    }

    fn upsert_index(&self, meta: &WorkspaceMeta) -> Result<()> {
        let _g = self.index_lock.lock().unwrap();
        let p = self.index_path();
        let mut all: Vec<WorkspaceMeta> = if p.exists() {
            serde_json::from_str(&std::fs::read_to_string(&p)?).unwrap_or_default()
        } else {
            vec![]
        };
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
        if !base.is_dir() {
            anyhow::bail!("workspace {id} not found");
        }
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
        let ws = store
            .create(Some("demo".into()), Kind::Persistent, None)
            .unwrap();
        assert!(dir.path().join(&ws.id).join("repo").is_dir());
        assert!(dir.path().join(&ws.id).join("scratch").is_dir());
        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name.as_deref(), Some("demo"));
    }

    #[test]
    fn create_with_profile_seeds_guidance_file() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let ws = store
            .create(None, Kind::Ephemeral, Some("docs".into()))
            .unwrap();
        assert_eq!(ws.profile.as_deref(), Some("docs"));
        assert!(dir.path().join(&ws.id).join("WORKSPACE.md").is_file());
    }

    #[test]
    fn set_profile_reseeds_guidance_and_preserves_agent_notes() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let ws = store
            .create(None, Kind::Ephemeral, Some("repo_analysis".into()))
            .unwrap();
        let guide_path = dir.path().join(&ws.id).join("WORKSPACE.md");
        let mut previous = std::fs::read_to_string(&guide_path).unwrap();
        let marker = previous.find("## What's here").expect("seeded body marker");
        previous.push_str("\n\nAgent-maintained note: keep this after re-profiling.\n");
        let preserved = previous[marker..].to_string();
        std::fs::write(&guide_path, &previous).unwrap();

        let updated = store.set_profile(&ws.id, "docs").unwrap();
        assert_eq!(updated.profile.as_deref(), Some("docs"));
        let current = std::fs::read_to_string(&guide_path).unwrap();
        assert!(current.contains("md2pdf in.md ../artifacts/out.pdf"));
        assert!(!current.contains("Clone a repository"));
        assert!(current.ends_with(&preserved));

        // Reapplying the same profile is a no-op and cannot duplicate notes.
        store.set_profile(&ws.id, "docs").unwrap();
        assert_eq!(std::fs::read_to_string(&guide_path).unwrap(), current);
    }

    #[test]
    fn promotion_can_attach_an_opaque_scope_and_old_metadata_stays_legacy() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let ws = store.create(None, Kind::Ephemeral, None).unwrap();

        let promoted = store
            .promote_with_scope(&ws.id, None, Some("opaque-scope-a".into()))
            .unwrap();
        assert_eq!(promoted.kind, Kind::Persistent);
        assert_eq!(promoted.owner_scope.as_deref(), Some("opaque-scope-a"));

        // Deserializing an index written before owner_scope existed is a
        // backwards-compatible read; the old entry remains explicitly
        // unscoped and therefore is not retroactively assigned.
        let legacy: WorkspaceMeta = serde_json::from_value(serde_json::json!({
            "id": ws.id,
            "name": null,
            "kind": "persistent",
            "profile": null,
            "created_at": "t",
            "last_used_at": "t"
        }))
        .unwrap();
        assert_eq!(legacy.owner_scope, None);
    }

    #[test]
    fn reap_evicts_idle_ephemeral_keeps_persistent_and_fresh() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        // An idle ephemeral workspace: backdate its last_used_at well past the TTL.
        let stale = store.create(None, Kind::Ephemeral, None).unwrap();
        // A persistent one that is equally idle — must survive.
        let persistent = store.create(None, Kind::Persistent, None).unwrap();
        // A fresh ephemeral one — must survive.
        let fresh = store.create(None, Kind::Ephemeral, None).unwrap();

        let old = (chrono::Utc::now() - chrono::Duration::hours(48)).to_rfc3339();
        for id in [&stale.id, &persistent.id] {
            let mut metas = store.list().unwrap();
            let m = metas.iter_mut().find(|m| &m.id == id).unwrap();
            m.last_used_at = old.clone();
            let clone = m.clone();
            store.upsert_index(&clone).unwrap();
        }

        // TTL = 24h.
        let reaped = store.reap(24 * 3600, None).unwrap();
        assert_eq!(reaped, vec![stale.id.clone()]);
        let remaining: Vec<String> = store.list().unwrap().into_iter().map(|m| m.id).collect();
        assert!(remaining.contains(&persistent.id));
        assert!(remaining.contains(&fresh.id));
        assert!(!remaining.contains(&stale.id));
    }

    #[test]
    fn consolidation_groups_similar_ephemerals() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        for _ in 0..3 {
            store
                .create(None, Kind::Ephemeral, Some("python".into()))
                .unwrap();
        }
        store
            .create(None, Kind::Ephemeral, Some("docs".into()))
            .unwrap();
        // Persistent ones must never be suggested for consolidation.
        store
            .create(None, Kind::Persistent, Some("python".into()))
            .unwrap();

        let clusters = store.consolidation_suggestions(2).unwrap();
        assert_eq!(
            clusters.len(),
            1,
            "only the 3 ephemeral python ones cluster"
        );
        assert_eq!(clusters[0].0, "python");
        assert_eq!(clusters[0].1.len(), 3);
        // With a higher threshold nothing qualifies.
        assert!(store.consolidation_suggestions(4).unwrap().is_empty());
    }

    #[test]
    fn read_doc_returns_seeded_skill_then_none_without_profile() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let with = store
            .create(None, Kind::Ephemeral, Some("docs".into()))
            .unwrap();
        let doc = store.read_doc(&with.id).unwrap().expect("seeded doc");
        assert!(doc.contains("Self-improvement log"));
        let without = store.create(None, Kind::Ephemeral, None).unwrap();
        assert!(store.read_doc(&without.id).unwrap().is_none());
    }

    #[test]
    fn promote_makes_ephemeral_persistent_and_survives_reap() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let ws = store.create(None, Kind::Ephemeral, None).unwrap();
        // Backdate it well past any TTL.
        {
            let mut metas = store.list().unwrap();
            let m = metas.iter_mut().find(|m| m.id == ws.id).unwrap();
            m.last_used_at = (chrono::Utc::now() - chrono::Duration::hours(48)).to_rfc3339();
            let clone = m.clone();
            store.upsert_index(&clone).unwrap();
        }
        let promoted = store.promote(&ws.id, Some("keeper".into())).unwrap();
        assert_eq!(promoted.kind, Kind::Persistent);
        assert_eq!(promoted.name.as_deref(), Some("keeper"));
        // Now a reap with a tiny TTL must NOT evict it (it's persistent).
        let reaped = store.reap(1, None).unwrap();
        assert!(!reaped.contains(&ws.id));
        assert!(store.list().unwrap().iter().any(|m| m.id == ws.id));
    }

    #[test]
    fn idle_expiry_only_applies_to_ephemeral() {
        let now = chrono::Utc::now();
        let old = (now - chrono::Duration::hours(48)).to_rfc3339();
        let ephemeral = WorkspaceMeta {
            id: "a".into(),
            name: None,
            kind: Kind::Ephemeral,
            owner_scope: None,
            profile: None,
            created_at: old.clone(),
            last_used_at: old.clone(),
        };
        let persistent = WorkspaceMeta {
            kind: Kind::Persistent,
            ..ephemeral.clone()
        };
        assert!(is_idle_expired(&ephemeral, now, 24 * 3600));
        assert!(!is_idle_expired(&persistent, now, 24 * 3600));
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
        let ws = store.create(None, Kind::Ephemeral, None).unwrap();
        assert!(store.manifest(&ws.id).is_ok());
        assert!(store.delete(&ws.id).is_ok());
    }

    #[test]
    fn put_file_writes_into_attachments() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let meta = store.create(None, Kind::Ephemeral, None).unwrap();
        let manifest = store.manifest(&meta.id).unwrap();

        crate::api::write_attachment(&manifest, "tmc9660.pdf", b"%PDF-1.4 test").unwrap();

        let written = manifest.attachments_dir.join("tmc9660.pdf");
        assert!(written.exists());
        assert_eq!(std::fs::read(&written).unwrap(), b"%PDF-1.4 test");
    }

    #[test]
    fn busy_counter_tracks_in_flight_execs() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        assert!(store.busy_ids().is_empty());

        // Two overlapping execs on the same workspace, one on another.
        store.mark_busy("ws-a");
        store.mark_busy("ws-a");
        store.mark_busy("ws-b");
        let mut ids = store.busy_ids();
        ids.sort();
        assert_eq!(ids, vec!["ws-a".to_string(), "ws-b".to_string()]);

        // One of ws-a's two finishes → still busy; the other clears it.
        store.mark_idle("ws-a");
        assert!(store.busy_ids().contains(&"ws-a".to_string()));
        store.mark_idle("ws-a");
        store.mark_idle("ws-b");
        assert!(store.busy_ids().is_empty());

        // Decrement past zero is safe (no underflow).
        store.mark_idle("ws-a");
        assert!(store.busy_ids().is_empty());
    }

    #[test]
    fn manifest_points_at_workspace_subdirs() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let ws = store.create(None, Kind::Ephemeral, None).unwrap();
        let m = store.manifest(&ws.id).unwrap();
        assert_eq!(m.scratch_dir, dir.path().join(&ws.id).join("scratch"));
        assert!(m.is_web_surface());
    }

    #[test]
    fn delete_file_refuses_traversal_and_deletes_within() {
        let dir = tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf());
        let ws = store.create(None, Kind::Ephemeral, None).unwrap();
        let manifest = store.manifest(&ws.id).unwrap();
        let inside = manifest.workspace_root.join("artifacts/x.txt");
        std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
        std::fs::write(&inside, b"x").unwrap();
        // traversal rejected
        assert!(crate::api::delete_workspace_file(&manifest, "../../etc/passwd").is_err());
        // within deleted
        assert!(crate::api::delete_workspace_file(&manifest, "artifacts/x.txt").is_ok());
        assert!(!inside.exists());
    }
}
