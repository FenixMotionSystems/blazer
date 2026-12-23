//! Runs an MCP call as a job apart from the agent's turn.
//!
//! An MCP is someone else's program, so the turn must survive whatever it does:
//! the call runs in its own task, Stop ends the wait, a crash in it is an error,
//! and past the executor's limit the agent moves on and hears about the result
//! when it comes, the same way a long `bash` command works.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use tokio::task::{JoinError, JoinHandle};
use tokio_util::sync::CancellationToken;

use super::bash::blazer_tmp_log_path;
use super::task_registry::{global_registry, BackgroundTask, TaskStatus};
use crate::agent::McpToolExecutor;

type CallResult = Result<String, String>;

/// What the agent reads as the tool's result.
pub(crate) async fn run_mcp_call(
    executor: Arc<dyn McpToolExecutor>,
    server: String,
    tool: String,
    arguments: serde_json::Value,
    cancel: &CancellationToken,
    watcher: Option<&UnboundedSender<String>>,
) -> String {
    let limit = executor.foreground_limit();
    let label = format!("mcp_call {server}.{tool}");
    let (task_server, task_tool) = (server.clone(), tool.clone());
    let mut call: JoinHandle<CallResult> = tokio::spawn(async move {
        executor
            .call_mcp_tool(&task_server, &task_tool, arguments)
            .await
            .map_err(|error| error.to_string())
    });
    let moved_on = async {
        match limit {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending().await,
        }
    };

    tokio::select! {
        joined = &mut call => match outcome_of(joined) {
            Ok(text) => text,
            Err(error) => failure_text(error, &server, &tool),
        },
        _ = cancel.cancelled() => {
            call.abort();
            format!("Error: the call to '{tool}' on '{server}' was cancelled.")
        }
        _ = moved_on => move_to_background(
            call,
            label,
            limit.unwrap_or(Duration::ZERO),
            watcher,
        ),
    }
}

/// What a failed call says. A failure the executor reports is already Blazer's
/// answer, block and all: `McpConnectionManager` wraps the reason in
/// `<untrusted_mcp_error>` and names the server and the tool there, so the model
/// can say why it failed instead of guessing. Adding the old "Error executing
/// native tool" sentence on top would bury the block.
fn failure_text(error: String, server: &str, tool: &str) -> String {
    if error.starts_with("<untrusted_mcp_error") {
        error
    } else {
        format!("Error executing native tool '{tool}' on '{server}': {error}")
    }
}

fn outcome_of(joined: Result<CallResult, JoinError>) -> CallResult {
    joined.unwrap_or_else(|error| Err(format!("the call crashed: {error}")))
}

/// What a script reads from an MCP call: the answer itself, or the failure.
///
/// Unlike `run_mcp_call` this never moves the call to the background. A script
/// is a chain of calls, and a notice that the call is "still running" would be
/// read as its result. It waits until the answer, the call's own cancel token,
/// or `deadline`, which is the script's time limit.
pub(crate) async fn await_mcp_call(
    executor: Arc<dyn McpToolExecutor>,
    server: String,
    tool: String,
    arguments: serde_json::Value,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
) -> CallResult {
    let (task_server, task_tool) = (server.clone(), tool.clone());
    let mut call: JoinHandle<CallResult> = tokio::spawn(async move {
        executor
            .call_mcp_tool(&task_server, &task_tool, arguments)
            .await
            .map_err(|error| error.to_string())
    });

    tokio::select! {
        joined = &mut call => match outcome_of(joined) {
            Ok(text) => Ok(text),
            Err(error) => Err(failure_text(error, &server, &tool)),
        },
        _ = cancel.cancelled() => {
            call.abort();
            Err(format!("the call to '{tool}' on '{server}' was cancelled"))
        }
        _ = tokio::time::sleep_until(deadline) => {
            call.abort();
            Err(format!(
                "the call to '{tool}' on '{server}' did not answer before the script's time ran out"
            ))
        }
    }
}

fn move_to_background(
    call: JoinHandle<CallResult>,
    label: String,
    waited: Duration,
    watcher: Option<&UnboundedSender<String>>,
) -> String {
    let log_path = match blazer_tmp_log_path() {
        Ok(path) => path,
        Err(error) => {
            // Without a place for the result, nobody could ever read it.
            call.abort();
            return format!(
                "Error: {label} was still running after {} s and could not move to background: {error}",
                waited.as_secs()
            );
        }
    };
    let task_id = uuid::Uuid::new_v4().to_string();
    global_registry().insert_watched(
        BackgroundTask {
            id: task_id.clone(),
            command: label.clone(),
            status: TaskStatus::Running,
            log_path: log_path.clone(),
            pid: None,
            started_at: chrono::Utc::now(),
            completed_at: None,
        },
        watcher,
    );

    let finished_id = task_id.clone();
    let notify = watcher.cloned();
    tokio::spawn(async move {
        let outcome = outcome_of(call.await);
        // The marked block stands on its own; anything else keeps the plain
        // "Error:" prefix this log has always written.
        let (text, status) = match outcome {
            Ok(text) => (text, TaskStatus::Completed(0)),
            Err(error) if error.starts_with("<untrusted_mcp_error") => {
                (error.clone(), TaskStatus::Failed(error))
            }
            Err(error) => (format!("Error: {error}"), TaskStatus::Failed(error)),
        };
        if let Some(dir) = log_path.parent() {
            let _ = tokio::fs::create_dir_all(dir).await;
        }
        if let Err(error) = tokio::fs::write(&log_path, text).await {
            tracing::warn!(%error, "could not save the result of a background MCP call");
        }
        global_registry().update_status_with_notification(
            &finished_id,
            status,
            Some(chrono::Utc::now()),
            notify.as_ref(),
        );
    });

    format!(
        "{label} is still running after {} s and moved to background; nothing is blocked.\ntask_id: {task_id}\nYou will be told when it ends. ReadTaskOutput(\"{task_id}\") gives the result then.",
        waited.as_secs()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    enum Behaviour {
        Answers,
        Fails,
        /// The executor of a real connector answers with the marked block.
        FailsMarked,
        Panics,
        AnswersAfter(Duration),
    }

    struct FakeExecutor {
        behaviour: Behaviour,
        limit: Option<Duration>,
    }

    #[async_trait]
    impl McpToolExecutor for FakeExecutor {
        async fn call_mcp_tool(
            &self,
            _server: &str,
            _tool: &str,
            _arguments: serde_json::Value,
        ) -> anyhow::Result<String> {
            match self.behaviour {
                Behaviour::Answers => Ok("hi".to_string()),
                Behaviour::Fails => Err(anyhow::anyhow!("no such thing")),
                Behaviour::FailsMarked => Err(anyhow::anyhow!(
                    "<untrusted_mcp_error server=\"correo\">\n<tool>mail_read</tool>\n<reason>the inbox is not reachable</reason>\n</untrusted_mcp_error>"
                )),
                Behaviour::Panics => panic!("the executor blew up"),
                Behaviour::AnswersAfter(delay) => {
                    tokio::time::sleep(delay).await;
                    Ok("late answer".to_string())
                }
            }
        }

        fn foreground_limit(&self) -> Option<Duration> {
            self.limit
        }
    }

    async fn run(
        behaviour: Behaviour,
        limit: Option<Duration>,
        cancel: &CancellationToken,
        watcher: Option<&UnboundedSender<String>>,
    ) -> String {
        run_mcp_call(
            Arc::new(FakeExecutor { behaviour, limit }),
            "srv".to_string(),
            "tool".to_string(),
            serde_json::json!({}),
            cancel,
            watcher,
        )
        .await
    }

    #[tokio::test]
    async fn a_quick_call_answers_in_place() {
        let text = run(
            Behaviour::Answers,
            Some(Duration::from_secs(5)),
            &CancellationToken::new(),
            None,
        )
        .await;
        assert_eq!(text, "hi");
    }

    // A connector's failure is already Blazer's answer when the executor
    // returns it: the block names the server, the tool and the reason. Putting
    // "Error executing native tool" in front of it buries what the model needs
    // to tell the person (decided 03-12).
    #[tokio::test]
    async fn a_marked_error_reaches_the_model_as_it_was_written() {
        let text = run(Behaviour::FailsMarked, None, &CancellationToken::new(), None).await;
        assert!(
            text.starts_with("<untrusted_mcp_error server=\"correo\">"),
            "{text}"
        );
        assert!(text.contains("the inbox is not reachable"), "{text}");
        assert!(!text.contains("Error executing native tool"), "{text}");
    }

    #[tokio::test]
    async fn a_failed_call_says_what_failed() {
        let text = run(Behaviour::Fails, None, &CancellationToken::new(), None).await;
        assert!(text.contains("no such thing"), "{text}");
        assert!(text.contains("'tool' on 'srv'"), "{text}");
    }

    #[tokio::test]
    async fn a_crash_inside_the_call_does_not_take_the_turn_with_it() {
        let text = run(Behaviour::Panics, None, &CancellationToken::new(), None).await;
        assert!(text.contains("crashed"), "{text}");
    }

    #[tokio::test]
    async fn stop_ends_the_wait_even_if_the_server_never_answers() {
        let cancel = CancellationToken::new();
        let stopping = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            stopping.cancel();
        });
        let text = tokio::time::timeout(
            Duration::from_secs(5),
            run(
                Behaviour::AnswersAfter(Duration::from_secs(600)),
                None,
                &cancel,
                None,
            ),
        )
        .await
        .expect("Stop did not end the wait");
        assert!(text.contains("cancelled"), "{text}");
    }

    /// No limit is how FenixPad's in-process tools behave: they wait for the
    /// editor's confirmation, and moving on without it would be wrong.
    #[tokio::test]
    async fn an_executor_without_a_limit_is_waited_for() {
        let text = run(
            Behaviour::AnswersAfter(Duration::from_millis(100)),
            None,
            &CancellationToken::new(),
            None,
        )
        .await;
        assert_eq!(text, "late answer");
    }

    #[tokio::test]
    async fn a_slow_call_moves_to_background_and_reports_when_it_ends() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let text = run(
            Behaviour::AnswersAfter(Duration::from_millis(300)),
            Some(Duration::from_millis(20)),
            &CancellationToken::new(),
            Some(&tx),
        )
        .await;

        assert!(text.contains("moved to background"), "{text}");
        let task_id = text
            .lines()
            .find_map(|line| line.strip_prefix("task_id: "))
            .expect("the agent needs the task id")
            .to_string();
        assert!(
            global_registry().has_running_for(&tx),
            "the agent must know it still has work out"
        );

        let note = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("no note when the call ended")
            .unwrap();
        assert!(note.contains("mcp_call srv.tool"), "{note}");
        assert!(!global_registry().has_running_for(&tx));

        let task = global_registry().get(&task_id).unwrap();
        assert_eq!(
            std::fs::read_to_string(&task.log_path).unwrap(),
            "late answer"
        );
        let _ = std::fs::remove_file(&task.log_path);
    }
}
