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
    pub log_path: PathBuf,
    pub pid: Option<u32>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

pub struct TaskRegistry {
    tasks: Mutex<HashMap<String, BackgroundTask>>,
}

impl TaskRegistry {
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(HashMap::new()),
        }
    }

    pub fn insert(&self, task: BackgroundTask) {
        self.tasks.lock().unwrap().insert(task.id.clone(), task);
    }

    pub fn get(&self, id: &str) -> Option<BackgroundTask> {
        self.tasks.lock().unwrap().get(id).cloned()
    }

    pub fn update_status(&self, id: &str, status: TaskStatus, completed_at: Option<DateTime<Utc>>) {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(task) = tasks.get_mut(id) {
            task.status = status;
            task.completed_at = completed_at;
        }
    }

    pub fn list(&self) -> Vec<BackgroundTask> {
        self.tasks.lock().unwrap().values().cloned().collect()
    }

    pub fn update_status_with_notification(
        &self,
        id: &str,
        status: TaskStatus,
        completed_at: Option<DateTime<Utc>>,
        injection_tx: Option<&tokio::sync::mpsc::UnboundedSender<String>>,
    ) {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(task) = tasks.get_mut(id) {
            task.status = status.clone();
            task.completed_at = completed_at;
            if let Some(tx) = injection_tx {
                let lines = std::fs::read_to_string(&task.log_path)
                    .map(|c| c.lines().count())
                    .unwrap_or(0);
                let msg = format!(
                    "[Sistema] Tarea en background '{}' completada (status: {:?}).\n{} líneas disponibles en {}.\nUsa ReadTaskOutput(\"{}\") o Bash con read_after para inspeccionar el resultado.",
                    task.command,
                    status,
                    lines,
                    task.log_path.display(),
                    id
                );
                let _ = tx.send(msg);
            }
        }
    }
}

static GLOBAL_REGISTRY: OnceLock<TaskRegistry> = OnceLock::new();

pub fn global_registry() -> &'static TaskRegistry {
    GLOBAL_REGISTRY.get_or_init(TaskRegistry::new)
}
