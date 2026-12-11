//! `blazer agents …` and `blazer reply`: the controls over the headless host.

use anyhow::{anyhow, Result};
use serde_json::Value;

use crate::agents_proto::{AgentSummary, Request, Response, StopEvent, StopKind, TraceRecord};
use crate::cli::{AgentsCommand, ReplyOptions};
use crate::host::{self, RuntimePaths};

pub async fn run_cli(command: AgentsCommand) -> Result<i32> {
    let paths = RuntimePaths::default_runtime();
    match command {
        AgentsCommand::Serve { daemon } => {
            let host = std::sync::Arc::new(
                host::Host::new(host::DEFAULT_MAX_CONCURRENT)
                    // Per-provider ceilings: what the machine puts by hand,
                    // `BLAZER_AGENT_PROVIDER_LIMITS` (the environment wins) over
                    // `[agent_limits]` in the client config, and, for a local
                    // provider nobody capped, the slots its `/props` announces
                    // (see `Host::learn_local_ceiling`).
                    .with_provider_limits(host::provider_limits_for_daemon())
                    .with_state_dir(paths.dir.clone()),
            );
            if !daemon {
                eprintln!("anfitrión de agentes escuchando en {}", paths.dir.display());
            }
            let shutdown = tokio_util::sync::CancellationToken::new();
            let token = shutdown.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                token.cancel();
            });
            host::serve(paths, host, shutdown, true).await?;
            Ok(0)
        }
        AgentsCommand::List => {
            let response = host::request(&paths, &Request::List).await?;
            match response {
                Response::Agents {
                    agents,
                    max_concurrent,
                    ..
                } => {
                    print_list(&agents, max_concurrent);
                    Ok(0)
                }
                Response::Error { message, .. } => Err(anyhow!(message)),
                other => Err(anyhow!("respuesta inesperada: {other:?}")),
            }
        }
        AgentsCommand::Show { name } => {
            let response = host::request(&paths, &Request::Show { name, since: None }).await?;
            match response {
                Response::Agent { agent, events } => {
                    print_agent(&agent);
                    for record in events {
                        println!("{}", human_trace(&record));
                    }
                    Ok(0)
                }
                Response::Error { message, .. } => Err(anyhow!(message)),
                other => Err(anyhow!("respuesta inesperada: {other:?}")),
            }
        }
        AgentsCommand::Watch {
            names,
            jsonl,
            events,
            once,
        } => {
            let mut stream = host::stream_request(
                &paths,
                &Request::Watch {
                    names: names.clone(),
                    events,
                    ack: true,
                    states: false,
                },
            )
            .await?;
            while let Some(response) = host::next_response(&mut *stream).await? {
                match response {
                    Response::Event { event } => {
                        let line = if jsonl {
                            serde_json::to_string(&event)?
                        } else {
                            human_stop(&event)
                        };
                        // Nobody reads us any more (`| head` closed the pipe):
                        // leave quietly, and leave the stop queued for whoever
                        // asks next instead of counting it as seen.
                        if !print_line(&line) {
                            return Ok(0);
                        }
                        host::send_line(
                            &mut *stream,
                            &paths,
                            &Request::AckStop {
                                name: event.agent.clone(),
                                seq: event.seq,
                            },
                        )
                        .await?;
                        if once {
                            return Ok(0);
                        }
                    }
                    Response::Trace { record } => {
                        let line = if jsonl {
                            serde_json::to_string(&record)?
                        } else {
                            human_trace(&record)
                        };
                        if !print_line(&line) {
                            return Ok(0);
                        }
                    }
                    Response::Error { message, .. } => eprintln!("{message}"),
                    _ => {}
                }
            }
            Ok(0)
        }
        AgentsCommand::Send { name, message } => {
            one_ack(&paths, Request::Send { name, message }).await
        }
        AgentsCommand::Stop { name } => one_ack(&paths, Request::Stop { name }).await,
        AgentsCommand::Rename { name, new_name } => {
            match host::request(&paths, &Request::Rename { name, new_name }).await? {
                Response::Renamed { name } => {
                    println!("el agente ahora se llama «{name}»");
                    Ok(0)
                }
                Response::Error { message, .. } => Err(anyhow!(message)),
                other => Err(anyhow!("respuesta inesperada: {other:?}")),
            }
        }
    }
}

pub async fn reply_cli(options: ReplyOptions) -> Result<i32> {
    let paths = RuntimePaths::default_runtime();
    one_ack(
        &paths,
        Request::Reply {
            name: options.name,
            id: options.id,
            decision: options.decision,
            reason: options.reason,
            answer: options.answer,
        },
    )
    .await
}

/// Write one line to stdout and flush it. False when nobody reads stdout any
/// more: `println!` panicked there with «Broken pipe» (15-11).
fn print_line(line: &str) -> bool {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").is_ok() && out.flush().is_ok()
}

async fn one_ack(paths: &RuntimePaths, request: Request) -> Result<i32> {
    match host::request(paths, &request).await? {
        Response::Ack | Response::Ok => Ok(0),
        Response::Error { message, .. } => Err(anyhow!(message)),
        other => Err(anyhow!("respuesta inesperada: {other:?}")),
    }
}

pub fn print_list(agents: &[AgentSummary], max_concurrent: usize) {
    if agents.is_empty() {
        println!("No hay agentes.");
        return;
    }
    println!(
        "{:<18} {:<20} {:<10} {:<10} {:<24} {}",
        "NOMBRE", "ESTADO", "MODELO", "GASTO", "CARPETA", "AHORA"
    );
    for agent in agents {
        let cost = agent
            .cost_usd
            .map(|cost| format!("${cost:.4}"))
            .unwrap_or_else(|| "-".into());
        let model = agent.model.as_deref().unwrap_or("-");
        let current = agent
            .current
            .as_deref()
            .or_else(|| agent.pending.as_ref().map(|pending| pending.kind.as_str()))
            .unwrap_or("");
        println!(
            "{:<18} {:<20} {:<10} {:<10} {:<24} {}",
            agent.name,
            state_label(&agent.status, agent.queued),
            model,
            cost,
            truncate(&agent.cwd, 24),
            truncate(current, 40),
        );
        if let Some(report) = &agent.report {
            if !report.changed_files.is_empty() {
                println!(
                    "{:<18} ficheros: {}",
                    "",
                    report.changed_files.join(", ")
                );
            }
        }
        for child in &agent.children {
            println!(
                "{:<18}   └ {:<16} {:<12} {:<10} {}",
                "",
                child.name,
                child.agent_type,
                child.status,
                truncate(child.objective.as_str(), 48),
            );
        }
    }
    if agents.iter().any(|agent| agent.queued) {
        println!(
            "\n(se ejecutan {} a la vez; los demás esperan en cola)",
            max_concurrent
        );
    }
}

pub fn print_agent(agent: &AgentSummary) {
    println!("nombre:    {}", agent.name);
    println!("sesión:    {}", agent.session_id);
    println!("estado:    {}", state_label(&agent.status, agent.queued));
    println!("origen:    {}", agent.origin);
    println!("modelo:    {}", agent.model.as_deref().unwrap_or("-"));
    println!("proveedor: {}", agent.provider.as_deref().unwrap_or("-"));
    println!("carpeta:   {}", agent.cwd);
    println!("modo:      {}", agent.mode);
    println!("empezó:    {}", agent.started_at);
    println!("contexto:  {} tokens", agent.context_tokens);
    if let Some(current) = &agent.current {
        println!("ahora:     {current}");
    }
    if let Some(pending) = &agent.pending {
        println!("pendiente: {} {}", pending.kind, pending.id);
        if let Some(question) = &pending.question {
            println!("pregunta:  {question}");
        }
        if let Some(tool) = &pending.tool {
            println!("herramienta: {tool}");
        }
    }
    if let Some(cost) = agent.cost_usd {
        println!("gasto:     ${cost:.4}");
    }
    if !agent.children.is_empty() {
        println!("\nhijos:");
        for child in &agent.children {
            println!(
                "  {} · {} · {} · {}{}",
                child.name,
                child.agent_type,
                child.status,
                child.objective,
                child
                    .current
                    .as_deref()
                    .map(|current| format!(" ({current})"))
                    .unwrap_or_default()
            );
        }
    }
    if let Some(report) = &agent.report {
        if !report.response.is_empty() {
            println!("\nrespuesta:\n{}", report.response);
        }
        if !report.changed_files.is_empty() {
            println!("\nficheros cambiados: {}", report.changed_files.join(", "));
        }
        if let Some(diff) = &report.diff_stat {
            println!("\ndiff:\n{diff}");
        }
        if !report.outside_paths.is_empty() {
            println!("\nfuera de la carpeta: {}", report.outside_paths.join(", "));
        }
        if !report.permissions.is_empty() {
            println!("\npermisos:");
            for note in &report.permissions {
                println!(
                    "  {} {} → {}{}",
                    note.id,
                    note.tool,
                    note.decision,
                    note.reason
                        .as_deref()
                        .map(|reason| format!(" ({reason})"))
                        .unwrap_or_default()
                );
            }
        }
        if !report.questions.is_empty() {
            println!("\npreguntas:");
            for note in &report.questions {
                println!(
                    "  {} {} → {}{}",
                    note.id,
                    note.question,
                    if note.answered {
                        "contestada"
                    } else {
                        "sin nadie que contestara"
                    },
                    note.answer
                        .as_deref()
                        .map(|answer| format!(" ({answer})"))
                        .unwrap_or_default()
                );
            }
        }
    }
}

pub fn human_stop(event: &StopEvent) -> String {
    let detail = match &event.body {
        StopKind::Finished { report } => {
            let files = if report.changed_files.is_empty() {
                String::new()
            } else {
                format!(" · {}", report.changed_files.join(", "))
            };
            format!("{}{}", short(&report.response, 160), files)
        }
        StopKind::Permission {
            tool,
            args,
            answerable,
            ..
        } => format!(
            "{tool}: {}{}",
            summarize(args),
            if *answerable {
                ""
            } else {
                " (denegado: no había nadie)"
            }
        ),
        StopKind::Question {
            question,
            answerable,
            ..
        } => format!(
            "{question}{}",
            if *answerable {
                ""
            } else {
                " (sin nadie: decide el agente)"
            }
        ),
        StopKind::ContextFull {
            context_tokens,
            max_context_tokens,
        } => format!("contexto lleno ({context_tokens}/{max_context_tokens})"),
        StopKind::Budget { reason, .. } => reason.clone(),
        StopKind::Error { message } => message.clone(),
        StopKind::Stopped => "parado".into(),
        StopKind::Crashed { message } => format!("muerto sin cerrar: {message}"),
    };
    format!("[{}] {:<8} {}", event.agent, kind_name(&event.body), detail)
}

pub fn human_trace(record: &TraceRecord) -> String {
    match &record.tool {
        Some(tool) => format!(
            "[{:<18}] {:<12} {} · {}",
            record.agent,
            record.kind,
            tool,
            truncate(&record.text, 120)
        ),
        None => format!(
            "[{:<18}] {:<12} {}",
            record.agent,
            record.kind,
            truncate(&record.text, 160)
        ),
    }
}

fn kind_name(kind: &StopKind) -> &'static str {
    match kind {
        StopKind::Finished { .. } => "finished",
        StopKind::Permission { .. } => "permission",
        StopKind::Question { .. } => "question",
        StopKind::ContextFull { .. } => "context_full",
        StopKind::Budget { .. } => "budget",
        StopKind::Error { .. } => "error",
        StopKind::Stopped => "stopped",
        StopKind::Crashed { .. } => "crashed",
    }
}

fn state_label(status: &str, queued: bool) -> String {
    if queued {
        "en cola".into()
    } else {
        match status {
            "running" => "trabajando".into(),
            "waiting_permission" => "permiso".into(),
            "waiting_question" => "pregunta".into(),
            "finished" => "terminado".into(),
            "context_full" => "contexto".into(),
            "budget" => "tope".into(),
            "error" => "error".into(),
            "stopped" => "parado".into(),
            "crashed" => "caído".into(),
            other => other.into(),
        }
    }
}

fn summarize(args: &Value) -> String {
    for key in ["command", "path", "name", "question"] {
        if let Some(value) = args.get(key).and_then(Value::as_str) {
            return short(value, 120);
        }
    }
    short(&args.to_string(), 120)
}

fn short(text: &str, max: usize) -> String {
    let single = text.replace('\n', " ");
    if single.chars().count() <= max {
        single
    } else {
        format!("{}…", single.chars().take(max).collect::<String>())
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents_proto::RunReport;

    #[test]
    fn a_finished_line_names_the_agent_and_the_kind() {
        let event = StopEvent {
            seq: 1,
            agent: "agente-1".into(),
            ts: "t".into(),
            body: StopKind::Finished {
                report: RunReport {
                    response: "hecho".into(),
                    changed_files: vec!["a.rs".into()],
                    ..Default::default()
                },
            },
        };
        let line = human_stop(&event);
        assert!(line.contains("agente-1"));
        assert!(line.contains("finished"));
        assert!(line.contains("hecho"));
        assert!(line.contains("a.rs"));
    }

    #[test]
    fn origin_is_shown_by_show_but_never_invented() {
        let agent = AgentSummary {
            name: "agente-1".into(),
            session_id: "s".into(),
            status: "finished".into(),
            model: None,
            provider: None,
            cwd: "/tmp".into(),
            mode: "auto".into(),
            origin: "mcp".into(),
            started_at: "t".into(),
            updated_at: "t".into(),
            current: None,
            cost_usd: None,
            input_tokens: 0,
            output_tokens: 0,
            context_tokens: 0,
            context_window: None,
            profile: None,
            connection: None,
            queued: false,
            pending: None,
            report: None,
            children: Vec::new(),
            focused: false,
            ext: None,
            quota_remaining: None,
            quota_resets_at: None,
            title: None,
        };
        assert_eq!(agent.origin, "mcp");
    }
}
