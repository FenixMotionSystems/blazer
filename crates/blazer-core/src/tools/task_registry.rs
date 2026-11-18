use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Running,
    Completed(i32),
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackgroundTask {
    pub id: String,
    pub command: String,
    pub status: TaskStatus,
    /// Live streaming log for the background process. Today this still lives
    /// under `~/.blazer/tmp/`. A follow-up will migrate this into the per-session
    /// `~/.blazer/sessions/<session_id>/tool_outputs/` scheme — see
    /// `crate::tool_output_log` — once `session_id` is plumbed down to the
    /// background tool executor. The synchronous tool result string (which
    /// references this log path) is already persisted to the new location by
    /// `agent.rs`.
    pub log_path: PathBuf,
    pub pid: Option<u32>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

pub struct TaskRegistry {
    tasks: Mutex<HashMap<String, BackgroundTask>>,
    /// Who hears about each task when it ends. The registry is global, so this
    /// is what tells one agent's tasks from another's.
    watchers: Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<String>>>,
    /// Who started each task, kept apart from `watchers` because that one is
    /// dropped when the task ends and "whose task is this" outlives the
    /// notification: another session must not read a finished log either.
    owners: Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<String>>>,
}

impl TaskRegistry {
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(HashMap::new()),
            watchers: Mutex::new(HashMap::new()),
            owners: Mutex::new(HashMap::new()),
        }
    }

    /// Registers a task that will report to `watcher` when it ends.
    pub fn insert_watched(
        &self,
        task: BackgroundTask,
        watcher: Option<&tokio::sync::mpsc::UnboundedSender<String>>,
    ) {
        if let Some(watcher) = watcher {
            self.watchers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(task.id.clone(), watcher.clone());
            self.owners
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(task.id.clone(), watcher.clone());
        }
        self.insert(task);
    }

    /// Whether task `id` belongs to the agent behind `channel`. One process runs
    /// several sessions, so a task id guessed or taken from another report must
    /// not open that session's log. A task whose owner was never recorded (a job
    /// started outside any agent) is nobody's in particular and stays visible.
    pub fn is_owned_by(
        &self,
        id: &str,
        channel: Option<&tokio::sync::mpsc::UnboundedSender<String>>,
    ) -> bool {
        let owners = self.owners.lock().unwrap_or_else(|e| e.into_inner());
        match (owners.get(id), channel) {
            (Some(owner), Some(asker)) => owner.same_channel(asker),
            _ => true,
        }
    }

    /// Is a task that reports to this channel still running? An agent waits for
    /// its own tasks, never for another session's.
    pub fn has_running_for(&self, channel: &tokio::sync::mpsc::UnboundedSender<String>) -> bool {
        let watchers = self.watchers.lock().unwrap_or_else(|e| e.into_inner());
        let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        watchers.iter().any(|(id, watcher)| {
            watcher.same_channel(channel)
                && tasks
                    .get(id)
                    .is_some_and(|task| matches!(task.status, TaskStatus::Running))
        })
    }

    pub fn insert(&self, task: BackgroundTask) {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(task.id.clone(), task);
    }

    pub fn get(&self, id: &str) -> Option<BackgroundTask> {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn update_status(&self, id: &str, status: TaskStatus, completed_at: Option<DateTime<Utc>>) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = tasks.get_mut(id) {
            task.status = status;
            task.completed_at = completed_at;
        }
    }

    pub fn list(&self) -> Vec<BackgroundTask> {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    pub fn evict_completed(&self, max_age_secs: u64) {
        let cutoff = chrono::Utc::now() - chrono::Duration::seconds(max_age_secs as i64);
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks.retain(|_, task| match task.completed_at {
            Some(t) => t > cutoff,
            None => true,
        });
    }

    pub fn update_status_with_notification(
        &self,
        id: &str,
        status: TaskStatus,
        completed_at: Option<DateTime<Utc>>,
        injection_tx: Option<&tokio::sync::mpsc::UnboundedSender<String>>,
    ) {
        let task_info = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(task) = tasks.get_mut(id) {
                task.status = status.clone();
                task.completed_at = completed_at;
                Some((task.command.clone(), task.log_path.clone()))
            } else {
                None
            }
        }; // lock released here
        self.watchers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);

        if let (Some((command, log_path)), Some(tx)) = (task_info, injection_tx) {
            let lines = std::fs::read_to_string(&log_path)
                .map(|c| c.lines().count())
                .unwrap_or(0);
            let msg = format!(
                "[Sistema] Tarea en background '{}' completada (status: {:?}).\n{} líneas disponibles en {}.\nUsa ReadTaskOutput(\"{}\") o Bash con read_after para inspeccionar el resultado.",
                command,
                status,
                lines,
                log_path.display(),
                id
            );
            let _ = tx.send(msg);
        }
    }
}

static GLOBAL_REGISTRY: OnceLock<TaskRegistry> = OnceLock::new();

pub fn global_registry() -> &'static TaskRegistry {
    GLOBAL_REGISTRY.get_or_init(TaskRegistry::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_registry_insert_get() {
        let reg = TaskRegistry::new();
        let task = BackgroundTask {
            id: "t1".to_string(),
            command: "sleep 1".to_string(),
            status: TaskStatus::Running,
            log_path: PathBuf::from("/tmp/t1.log"),
            pid: Some(12345),
            started_at: Utc::now(),
            completed_at: None,
        };
        reg.insert(task.clone());
        let got = reg.get("t1").unwrap();
        assert_eq!(got.command, "sleep 1");
        assert!(reg.get("nonexistent").is_none());
    }

    #[test]
    fn task_registry_update_status() {
        let reg = TaskRegistry::new();
        reg.insert(BackgroundTask {
            id: "t2".to_string(),
            command: "echo hi".to_string(),
            status: TaskStatus::Running,
            log_path: PathBuf::from("/tmp/t2.log"),
            pid: None,
            started_at: Utc::now(),
            completed_at: None,
        });
        reg.update_status("t2", TaskStatus::Completed(0), Some(Utc::now()));
        let task = reg.get("t2").unwrap();
        assert!(matches!(task.status, TaskStatus::Completed(0)));
        assert!(task.completed_at.is_some());
    }

    #[test]
    fn task_status_serializes() {
        let s = TaskStatus::Completed(0);
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, r#"{"completed":0}"#);
        let s2 = TaskStatus::Failed("oops".to_string());
        let json2 = serde_json::to_string(&s2).unwrap();
        assert!(json2.contains("failed"));
    }

    #[tokio::test]
    async fn completion_callback_fires() {
        use tokio::sync::mpsc;
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let reg = TaskRegistry::new();
        reg.insert(BackgroundTask {
            id: "t3".to_string(),
            command: "echo test".to_string(),
            status: TaskStatus::Running,
            log_path: PathBuf::from("/tmp/t3.log"),
            pid: None,
            started_at: Utc::now(),
            completed_at: None,
        });
        reg.update_status_with_notification(
            "t3",
            TaskStatus::Completed(0),
            Some(Utc::now()),
            Some(&tx),
        );
        let msg = rx.try_recv().unwrap();
        assert!(
            msg.contains("t3") || msg.contains("completed") || msg.contains("Background"),
            "notification: {msg}"
        );
    }
}
