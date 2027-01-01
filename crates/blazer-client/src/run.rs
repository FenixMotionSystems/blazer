//! `blazer run`: one agent, headless, with the answer on stdout.
//!
//! This module is only the CLI face. The agent itself lives in the host, so
//! closing the terminal that ran this command does not stop it.

use blazer_common::lang::pick;
use blazer_common::tx;
use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{anyhow, Result};
use serde_json::Value;

use crate::agents_proto::{Request, Response, StopEvent, StopKind};
use crate::cli::RunOptions;
use crate::host::{self, RuntimePaths};

/// Run one agent and return the process exit code.
///
/// 0 means the turn finished; 1 means it ended some other way (`budget`,
/// `error`, `stopped`, `crashed`). The distinction matters to scripts, so a
/// finished report goes to stdout and every failure goes to stderr.
pub async fn run_cli(options: RunOptions) -> Result<i32> {
    let cwd = match options.cwd.as_deref() {
        Some(path) => {
            let path = PathBuf::from(path);
            path.canonicalize()
                .map_err(|error| anyhow!("{}", tx!("invalid folder \"{}\": {error}", "carpeta inválida «{}»: {error}", path.display())))?
        }
        None => std::env::current_dir()?,
    };
    let max_cost = options
        .max_cost
        .as_deref()
        .map(|value| {
            value
                .parse::<f64>()
                .map_err(|_| anyhow!("{}", tx!("--max-cost is not a number: \"{value}\"", "--max-cost no es un número: «{value}»")))
        })
        .transpose()?;
    let max_steps = options
        .max_steps
        .as_deref()
        .map(|value| {
            value
                .parse::<usize>()
                .map_err(|_| anyhow!("{}", tx!("--max-steps is not a whole number: \"{value}\"", "--max-steps no es un número entero: «{value}»")))
        })
        .transpose()?;

    let request = Request::Start {
        prompt: options.prompt.clone(),
        cwd: cwd.to_string_lossy().to_string(),
        model: options.model.clone(),
        provider: options.provider.clone(),
        mode: options.mode.clone(),
        profile: options.profile.clone(),
        connection: options.connection.clone(),
        // `blazer run` says nothing about it: the profile, then the connection
        // in `client.toml`, decide.
        effort: None,
        name: options.name.clone(),
        max_cost,
        max_steps,
        origin: "cli".into(),
        wait_replies: options.wait_replies,
        coauthor: !options.no_coauthor,
        tools: options.tools.clone(),
        worktree: options.worktree.clone(),
    };
    let paths = RuntimePaths::default_runtime();
    let started = host::request(&paths, &request).await?;
    let (name, session_id) = match started {
        Response::Started {
            name,
            session_id,
            queued,
            worktree,
            notice,
        } => {
            eprintln!(
                "{}", tx!("agent {name} · session {session_id}{}", "agente {name} · sesión {session_id}{}",
                if queued { pick(" · queued", " · en cola") } else { "" }
            ));
            // Encargo 272: the answer says where the agent works when it was
            // given a worktree of its own, and warns when another live session
            // shares its folder. Nothing is deleted afterwards: the path stays
            // so it is not forgotten.
            if let Some(worktree) = worktree {
                eprintln!(
                    "{}", tx!("worktree {} · branch {}{}", "worktree {} · rama {}{}",
                    worktree.path,
                    worktree.branch,
                    if worktree.origin_dirty {
                        pick(" · the origin had unsaved changes: they do not travel to the worktree", " · el origen tenía cambios sin guardar: no viajan al worktree")
                    } else {
                        ""
                    }
                ));
            }
            if let Some(notice) = notice {
                eprintln!("{}", tx!("notice: {notice}", "aviso: {notice}"));
            }
            (name, session_id)
        }
        Response::Error { message, .. } => return Err(anyhow!(message)),
        other => return Err(anyhow!("{}", tx!("unexpected answer from the agents host: {other:?}", "respuesta inesperada del anfitrión: {other:?}"))),
    };
    let _ = session_id;

    let watch = Request::Watch {
        names: vec![name.clone()],
        events: options.output == "jsonl",
        ack: false,
        states: false,
    };
    let mut stream = host::stream_request(&paths, &watch).await?;
    let interactive = std::io::stdin().is_terminal();

    while let Some(response) = host::next_response(&mut *stream).await? {
        match response {
            Response::Event { event } if event.agent == name => {
                if options.output == "jsonl" {
                    println!("{}", serde_json::to_string(&event)?);
                }
                if let Some(code) =
                    maybe_answer(
                        &paths,
                        &name,
                        &event,
                        options.wait_replies,
                        interactive,
                        options.output == "text",
                    )
                    .await?
                {
                    return Ok(code);
                }
            }
            Response::Trace { record } if options.output == "jsonl" && record.agent == name => {
                println!("{}", serde_json::to_string(&record)?);
            }
            Response::Error { message, .. } => {
                eprintln!("{message}");
                return Ok(1);
            }
            _ => {}
        }
    }
    Err(anyhow!("{}", tx!("the agents host closed the connection before the agent stopped", "el anfitrión cerró la conexión antes de que el agente parase")))
}

/// Handle one stop. Returns `Some(exit_code)` when the run is over.
async fn maybe_answer(
    paths: &RuntimePaths,
    name: &str,
    event: &StopEvent,
    wait_replies: bool,
    interactive: bool,
    print_answer: bool,
) -> Result<Option<i32>> {
    match &event.body {
        StopKind::Finished { report } => {
            // The final answer only reaches stdout in text mode; a JSONL
            // stream with a bare sentence appended is not JSONL any more.
            if print_answer {
                print!("{}", report.response);
                if !report.response.ends_with('\n') {
                    println!();
                }
            }
            Ok(Some(0))
        }
        StopKind::Permission {
            id,
            tool,
            args,
            risk_warning,
            answerable,
        } => {
            if *answerable && wait_replies && interactive {
                eprintln!("{}", tx!("[permission] {tool}: {}", "[permiso] {tool}: {}", summarize(args)));
                if let Some(warning) = risk_warning {
                    eprintln!("  {warning}");
                }
                eprintln!("  id: {id}");
                eprint!("{}", tx!("Answer allow | deny [reason] | answer <text>: ", "Responde allow | deny [motivo] | answer <texto>: "));
                let decision = read_decision().await?;
                let reply = Request::Reply {
                    name: name.to_string(),
                    id: id.clone(),
                    decision: decision.0,
                    reason: decision.1,
                    answer: decision.2,
                };
                if let Response::Error { message, .. } = host::request(paths, &reply).await? {
                    eprintln!("{message}");
                }
            }
            Ok(None)
        }
        StopKind::Question {
            id,
            question,
            options,
            answerable,
            ..
        } => {
            if *answerable && wait_replies && interactive {
                eprintln!("{}", tx!("[question] {question}", "[pregunta] {question}"));
                if !options.is_empty() {
                    eprintln!("{}", tx!("  options: {}", "  opciones: {}", options.join(" | ")));
                }
                eprintln!("  id: {id}");
                eprint!("{}", tx!("Type your answer: ", "Responde con el texto de la respuesta: "));
                let decision = read_decision().await?;
                let answer = decision
                    .2
                    .or_else(|| decision.1)
                    .unwrap_or_else(|| tx!("you decide", "decide tú"));
                let reply = Request::Reply {
                    name: name.to_string(),
                    id: id.clone(),
                    decision: "answer".into(),
                    reason: None,
                    answer: Some(answer),
                };
                if let Response::Error { message, .. } = host::request(paths, &reply).await? {
                    eprintln!("{message}");
                }
            }
            Ok(None)
        }
        StopKind::Budget { reason, .. } => {
            eprintln!("{reason}");
            Ok(Some(1))
        }
        StopKind::ContextFull { .. } => {
            eprintln!("{}", tx!("the agent stopped with its context full; go on with `blazer agents send`", "el agente se paró con el contexto lleno; sigue con `blazer agents send`"));
            Ok(Some(1))
        }
        StopKind::Error { message } => {
            eprintln!("{message}");
            Ok(Some(1))
        }
        StopKind::Stopped => {
            eprintln!("{}", tx!("the agent stopped", "el agente se paró"));
            Ok(Some(1))
        }
        StopKind::Crashed { message } => {
            eprintln!("{}", tx!("the agent died without closing: {message}", "el agente murió sin cerrar: {message}"));
            Ok(Some(1))
        }
    }
}

async fn read_decision() -> Result<(String, Option<String>, Option<String>)> {
    use tokio::io::AsyncBufReadExt;
    let mut line = String::new();
    let read = tokio::io::BufReader::new(tokio::io::stdin())
        .read_line(&mut line)
        .await?;
    if read == 0 {
        return Ok((
            "deny".into(),
            Some(tx!("there was no answer on standard input", "no hubo respuesta en la entrada estándar")),
            None,
        ));
    }
    Ok(parse_decision(&line))
}

fn parse_decision(line: &str) -> (String, Option<String>, Option<String>) {
    let line = line.trim();
    let lower = line.to_lowercase();
    match lower.as_str() {
        "" => ("deny".into(), Some(tx!("empty answer", "respuesta vacía")), None),
        "allow" | "y" | "yes" | "sí" | "si" | "a" => ("allow".into(), None, None),
        "deny" | "n" | "no" | "d" => ("deny".into(), None, None),
        _ => {
            if let Some(reason) = line
                .strip_prefix("deny ")
                .or_else(|| line.strip_prefix("deny:"))
            {
                ("deny".into(), Some(reason.trim().to_string()), None)
            } else if let Some(answer) = line
                .strip_prefix("answer ")
                .or_else(|| line.strip_prefix("answer:"))
            {
                ("answer".into(), None, Some(answer.trim().to_string()))
            } else {
                // Bare text answers a question; for a permission the host
                // will turn it into a refusal with this as the reason.
                ("answer".into(), None, Some(line.to_string()))
            }
        }
    }
}

fn summarize(args: &Value) -> String {
    for key in ["command", "path", "name", "question"] {
        if let Some(value) = args.get(key).and_then(Value::as_str) {
            return value.to_string();
        }
    }
    args.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_answers_are_read_as_answers_and_permission_words_as_decisions() {
        assert_eq!(parse_decision("allow").0, "allow");
        assert_eq!(parse_decision("sí").0, "allow");
        assert_eq!(parse_decision("deny").0, "deny");
        assert_eq!(
            parse_decision("deny porque toca la red").1.as_deref(),
            Some("porque toca la red")
        );
        assert_eq!(
            parse_decision("answer usa el otro fichero").2.as_deref(),
            Some("usa el otro fichero")
        );
    }

    #[test]
    fn a_finished_report_prints_only_the_answer_in_text_mode() {
        let report = crate::agents_proto::RunReport {
            worktree: None,
            response: "respuesta".into(),
            ..Default::default()
        };
        let event = StopEvent {
            seq: 1,
            agent: "agente-1".into(),
            ts: "t".into(),
            body: StopKind::Finished { report },
        };
        let encoded = serde_json::to_string(&event).unwrap();
        assert!(encoded.contains("\"kind\":\"finished\""));
        assert!(encoded.contains("\"response\":\"respuesta\""));
    }
}
