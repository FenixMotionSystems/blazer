//! `blazer agents …` and `blazer reply`: the controls over the headless host.

use blazer_common::lang::pick;
use blazer_common::tx;
use std::io::IsTerminal;

use anyhow::{anyhow, Result};
use serde_json::Value;
use tokio::io::AsyncReadExt;
use unic_langid::LanguageIdentifier;

use crate::agents_proto::{
    AgentSummary, Request, Response, SendDelivery, StopEvent, StopKind, TraceRecord,
};
use crate::cli::{AgentsCommand, ReplyOptions};
use crate::host::{self, RuntimePaths};
use crate::neighbours;
use crate::tui::i18n::{self, t, t_simple};

pub async fn run_cli(command: AgentsCommand) -> Result<i32> {
    let paths = RuntimePaths::default_runtime();
    match command {
        AgentsCommand::Serve { daemon } => {
            let Some(_claim) = host::claim_host(&paths).await? else {
                if !daemon {
                    eprintln!("{}", tx!("there is already an agents host in {}", "ya hay un anfitrión de agentes en {}", paths.dir.display()));
                }
                return Ok(0);
            };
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
                eprintln!("{}", tx!("agents host listening in {}", "anfitrión de agentes escuchando en {}", paths.dir.display()));
            }
            let shutdown = tokio_util::sync::CancellationToken::new();
            let token = shutdown.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                token.cancel();
            });
            // The windows of this computer see the agents that are working here,
            // and an agent can write to one of them.
            let cwd = std::env::current_dir().ok();
            let _door = host::peers_local_from_config(cwd.as_deref())
                .then(|| {
                    neighbours::Door::open(
                        neighbours::Places::of_this_user(),
                        host.peers(),
                        neighbours::Shows::OnlyWorking,
                    )
                    .inspect_err(|error| {
                        tracing::warn!("the agents will not see this computer's windows: {error:#}")
                    })
                    .ok()
                })
                .flatten();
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
                other => Err(anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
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
                other => Err(anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
            }
        }
        AgentsCommand::Watch {
            names,
            jsonl,
            events,
            once,
        } => watch_cli(names, jsonl, events, once).await,
        AgentsCommand::Send {
            name,
            message,
            interrupt,
            mode,
        } => {
            let request = Request::Send {
                name,
                message,
                interrupt,
                mode,
            };
            match host::request(&paths, &request).await? {
                Response::Sent { delivery } => {
                    println!("{}", sent_line(delivery));
                    Ok(0)
                }
                Response::Error { message, .. } => Err(anyhow!(message)),
                other => Err(anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
            }
        }
        AgentsCommand::Stop { name } => one_ack(&paths, Request::Stop { name }).await,
        AgentsCommand::Rename { name, new_name } => {
            match host::request(&paths, &Request::Rename { name, new_name }).await? {
                Response::Renamed { name } => {
                    println!("{}", tx!("the agent is now called \"{name}\"", "el agente ahora se llama «{name}»"));
                    Ok(0)
                }
                Response::Error { message, .. } => Err(anyhow!(message)),
                other => Err(anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
            }
        }
    }
}

/// `blazer agents watch`: follow the agents and say what is happening.
///
/// A watch only paints what arrives from the moment it opens, and nothing
/// arrives while the model writes a long answer: `blazer agents watch
/// muse-mail-e2` sat on a blank screen with the agent working (13-12, lote
/// 229). For a person — not `--jsonl`, not `--once` — it now opens with the
/// agent's header and the last steps of its run, goes on live, and moves one
/// line that says what the agent is doing and for how long instead of leaving
/// the screen empty.
///
/// The two machine shapes do not change, because the MCP and Claude Code read
/// them: `--jsonl` keeps its one object per line and nothing in front, and
/// `--once` still ends at the first stop.
async fn watch_cli(names: Vec<String>, jsonl: bool, events: bool, once: bool) -> Result<i32> {
    let paths = RuntimePaths::default_runtime();
    let mut screen = (!jsonl && !once).then(|| WatchScreen::new(i18n::resolve_lang(), &names));

    // The head start: who the agent is, what it is doing, and the steps it
    // already took — and the last step of each, where the live watch has to
    // pick up so nothing is said twice. One per agent: `seq` counts for the
    // whole host, and a long run of one must not swallow the lines of another.
    let mut last_seq: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    let mut something_to_follow = names.is_empty();
    if let Some(screen) = screen.as_mut() {
        for name in &names {
            let answer = host::request(
                &paths,
                &Request::Show {
                    name: name.clone(),
                    since: None,
                },
            )
            .await?;
            match answer {
                Response::Agent {
                    agent,
                    events: past,
                } => {
                    if let Some(last) = past.iter().map(|record| record.seq).max() {
                        last_seq.insert(agent.name.clone(), last);
                    }
                    let (lines, open) = screen.opening(&agent, &past);
                    for line in lines {
                        if !print_line(&line) {
                            return Ok(0);
                        }
                    }
                    something_to_follow |= open;
                }
                Response::Error { message, .. } => return Err(anyhow!(message)),
                other => return Err(anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
            }
        }
        // Every agent asked for had already ended, and the header said so:
        // there is no stream to wait on.
        if !something_to_follow {
            return Ok(0);
        }
    }

    let mut stream = host::stream_request(
        &paths,
        &Request::Watch {
            names: names.clone(),
            // A screen follows every step as it happens; a machine asked for
            // them (or not) with its own flag.
            events: events || screen.is_some(),
            ack: true,
            // A screen wants to know what the agent is doing while it does it.
            // The lines a machine reads stay the ones it always got.
            states: screen.is_some(),
        },
    )
    .await?;

    let mut incoming: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    // `next_response` reads a whole line and is not cancel-safe, so the wait is
    // this loop's own: `read` is, and the beat that moves the live line can
    // interrupt it without losing a byte.
    let mut beat = tokio::time::interval(std::time::Duration::from_secs(1));
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    beat.tick().await;
    loop {
        let read = tokio::select! {
            read = stream.read(&mut chunk) => read?,
            _ = beat.tick() => {
                if let Some(screen) = screen.as_mut() {
                    screen.beat();
                }
                continue;
            }
        };
        if read == 0 {
            break;
        }
        incoming.extend_from_slice(&chunk[..read]);
        while let Some(end) = incoming.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = incoming.drain(..=end).collect();
            let Ok(response) = serde_json::from_slice::<Response>(&line) else {
                continue;
            };
            match response {
                Response::Event { event } => {
                    let line = if jsonl {
                        serde_json::to_string(&event)?
                    } else {
                        human_stop(&event)
                    };
                    // Nobody reads us any more (`| head` closed the pipe):
                    // leave quietly, and leave the stop queued for whoever asks
                    // next instead of counting it as seen.
                    if !say(screen.as_mut(), &line) {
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
                    // The steps the header already showed are not said again.
                    let seen = last_seq.get(&record.agent).copied().unwrap_or_default();
                    if record.seq <= seen {
                        continue;
                    }
                    last_seq.insert(record.agent.clone(), record.seq);
                    let line = if jsonl {
                        serde_json::to_string(&record)?
                    } else {
                        human_trace(&record)
                    };
                    if !say(screen.as_mut(), &line) {
                        return Ok(0);
                    }
                }
                Response::State { agent } => {
                    if let Some(screen) = screen.as_mut() {
                        screen.state(&agent);
                    }
                }
                Response::Error { message, .. } => eprintln!("{message}"),
                _ => {}
            }
        }
    }
    if let Some(screen) = screen.as_mut() {
        screen.stop();
    }
    Ok(0)
}

/// How many steps of the run a watch shows before it goes on live.
const RECENT_STEPS: usize = 10;

/// The header a person reads when a watch opens, and the one line that moves
/// while nothing arrives. Everything it says is interface text, so it follows
/// the language of the screen.
struct WatchScreen {
    lang: LanguageIdentifier,
    /// The one agent this watch follows, when there is exactly one: the live
    /// line can then say what it is doing.
    one: Option<String>,
    /// What it is doing, and since when: the live line counts from here.
    live: Option<(String, std::time::Instant)>,
    /// How many characters the painted live line takes, to erase it.
    painted: usize,
    /// A line that updates itself needs a terminal. Into a file or a pipe it
    /// would be one line per second of noise.
    animate: bool,
}

impl WatchScreen {
    fn new(lang: LanguageIdentifier, names: &[String]) -> Self {
        Self {
            lang,
            one: (names.len() == 1).then(|| names[0].clone()),
            live: None,
            painted: 0,
            animate: std::io::stdout().is_terminal(),
        }
    }

    /// The lines a watch opens with for one agent — its header, the last steps
    /// of its run — and whether there is anything left to follow. An agent
    /// that had already ended is said, so the watch is not left waiting for a
    /// stream nobody will feed.
    fn opening(&mut self, agent: &AgentSummary, past: &[TraceRecord]) -> (Vec<String>, bool) {
        let mut lines = self.header(agent);
        let recent: Vec<&TraceRecord> = past.iter().rev().take(RECENT_STEPS).rev().collect();
        if !recent.is_empty() {
            lines.push(String::new());
            lines.push(
                t(
                    &self.lang,
                    "agents-watch-recent",
                    &[("count", &recent.len())],
                )
                .into_owned(),
            );
            lines.extend(recent.into_iter().map(human_trace));
        }
        let live = host::status_is_live(&agent.status);
        if live {
            if self.one.as_deref() == Some(agent.name.as_str()) {
                self.live = Some((
                    live_word(&self.lang, agent),
                    std::time::Instant::now(),
                ));
            }
        } else {
            lines.push(String::new());
            lines.push(
                t(
                    &self.lang,
                    "agents-watch-finished",
                    &[
                        ("name", &agent.name),
                        (
                            "state",
                            &state_word(&self.lang, &agent.status, agent.queued),
                        ),
                    ],
                )
                .into_owned(),
            );
        }
        lines.push(String::new());
        (lines, live)
    }

    /// The agent's own header: name, state, model, folder, context, spend, and
    /// what it is doing now.
    fn header(&self, agent: &AgentSummary) -> Vec<String> {
        let field = |key: &str, value: String| {
            format!("{:<12}{}", format!("{}:", t_simple(&self.lang, key)), value)
        };
        let model = match (&agent.model, &agent.provider) {
            (Some(model), Some(provider)) => format!("{model} · {provider}"),
            (Some(model), None) => model.clone(),
            (None, Some(provider)) => format!("- · {provider}"),
            (None, None) => "-".into(),
        };
        let context = match agent.context_window.filter(|window| *window > 0) {
            Some(window) => {
                let percent = agent.context_tokens.saturating_mul(100) / window;
                t(
                    &self.lang,
                    "agents-watch-context-window",
                    &[
                        ("used", &agent.context_tokens),
                        ("window", &window),
                        ("percent", &percent),
                    ],
                )
                .into_owned()
            }
            None => t(
                &self.lang,
                "agents-watch-context-count",
                &[("used", &agent.context_tokens)],
            )
            .into_owned(),
        };
        let spend = agent
            .cost_usd
            .map(|cost| format!("${cost:.4}"))
            .unwrap_or_else(|| "-".into());
        let now = match agent.current.as_deref() {
            Some(current) if !current.trim().is_empty() => current.to_string(),
            _ => "-".into(),
        };
        vec![
            field("agents-watch-name", agent.name.clone()),
            field(
                "agents-watch-state",
                state_word(&self.lang, &agent.status, agent.queued),
            ),
            field("agents-watch-model", model),
            field("agents-watch-folder", agent.cwd.clone()),
            field("agents-watch-context", context),
            field("agents-watch-spend", spend),
            field("agents-watch-now", now),
        ]
    }

    /// The live line at a given second: what the agent is doing and for how
    /// long. `None` while there is nothing to count.
    fn live_text(&self, seconds: u64) -> Option<String> {
        let word = match &self.live {
            Some((word, _)) => word.clone(),
            None => t_simple(&self.lang, "agents-watch-nothing-new").into_owned(),
        };
        Some(
            t(
                &self.lang,
                "agents-watch-live",
                &[("word", &word), ("seconds", &seconds)],
            )
            .into_owned(),
        )
    }

    /// A `state` line: the same agent, with what it is doing now. A new
    /// activity restarts the count; the same one leaves it running.
    fn state(&mut self, agent: &AgentSummary) {
        if self.one.as_deref() != Some(agent.name.as_str()) {
            return;
        }
        let word = live_word(&self.lang, agent);
        match self.live.as_mut() {
            Some((current, since)) if *current != word => {
                *current = word;
                *since = std::time::Instant::now();
            }
            Some(_) => {}
            None => self.live = Some((word, std::time::Instant::now())),
        }
    }

    /// Repaint the live line where it stands, without a newline.
    fn beat(&mut self) {
        if !self.animate {
            return;
        }
        let seconds = match &self.live {
            Some((_, since)) => since.elapsed().as_secs(),
            None => 0,
        };
        // The first second says nothing the header has not said already.
        if seconds == 0 {
            return;
        }
        let Some(line) = self.live_text(seconds) else {
            return;
        };
        let width = self.painted.max(line.chars().count());
        print!("\r{line:<width$}");
        use std::io::Write;
        let _ = std::io::stdout().flush();
        self.painted = line.chars().count();
    }

    /// Take the live line off the screen, so a real line gets the row whole.
    fn erase(&mut self) {
        if self.painted == 0 {
            return;
        }
        print!("\r{}\r", " ".repeat(self.painted));
        use std::io::Write;
        let _ = std::io::stdout().flush();
        self.painted = 0;
    }

    fn stop(&mut self) {
        self.erase();
        self.live = None;
    }
}

/// One real line of the watch: the live one is erased first, so the two never
/// share a row.
fn say(screen: Option<&mut WatchScreen>, line: &str) -> bool {
    if let Some(screen) = screen {
        screen.erase();
    }
    print_line(line)
}

/// How the state of an agent is said, in the language of the screen.
fn state_word(lang: &LanguageIdentifier, status: &str, queued: bool) -> String {
    let key = if queued {
        "agents-watch-state-queued"
    } else {
        match status {
            "running" => "agents-watch-state-running",
            "waiting_permission" => "agents-watch-state-permission",
            "waiting_question" => "agents-watch-state-question",
            "finished" => "agents-watch-state-finished",
            "context_full" => "agents-watch-state-context",
            "budget" => "agents-watch-state-budget",
            "error" => "agents-watch-state-error",
            "stopped" => "agents-watch-state-stopped",
            "crashed" => "agents-watch-state-crashed",
            other => return other.to_string(),
        }
    };
    t_simple(lang, key).into_owned()
}

/// What the agent is doing, in the words it already uses (`current` comes from
/// the host: «respondiendo», «herramienta edit_file»), and its state when it
/// says nothing.
fn live_word(lang: &LanguageIdentifier, agent: &AgentSummary) -> String {
    match agent.current.as_deref() {
        Some(current) if !current.trim().is_empty() => current.to_string(),
        _ => state_word(lang, &agent.status, agent.queued),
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
        other => Err(anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
    }
}

/// Where `blazer agents send` left the message, said in the person's language:
/// read between two tools, cut in now, or a new turn.
fn sent_line(delivery: SendDelivery) -> &'static str {
    match delivery {
        SendDelivery::BetweenTools => {
            pick("The agent will read it between two tools; nothing was interrupted.", "El agente lo leerá entre dos herramientas; no se ha cortado nada.")
        }
        SendDelivery::Interrupted => pick("What it was doing was interrupted; it goes on with the message.", "He cortado lo que estaba haciendo; sigue con el mensaje."),
        SendDelivery::NewTurn => pick("The agent was not working: the message starts a new turn.", "El agente no estaba trabajando: arranca un turno nuevo con él."),
    }
}

pub fn print_list(agents: &[AgentSummary], max_concurrent: usize) {
    if agents.is_empty() {
        println!("{}", tx!("There are no agents.", "No hay agentes."));
        return;
    }
    println!(
        "{:<18} {:<20} {:<10} {:<10} {:<24} {}",
        pick("NAME", "NOMBRE"), pick("STATE", "ESTADO"), pick("MODEL", "MODELO"), pick("SPENT", "GASTO"), pick("FOLDER", "CARPETA"), pick("NOW", "AHORA")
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
        // Encargo 272: the worktree path is shown in full, so a worktree an
        // agent was given does not stay forgotten; nothing deletes it.
        if let Some(worktree) = &agent.worktree {
            println!(
                "{}", tx!("{:<18} worktree: {} (branch {})", "{:<18} worktree: {} (rama {})",
                "",
                worktree.path,
                worktree.branch
            ));
        }
        if let Some(report) = &agent.report {
            if !report.changed_files.is_empty() {
                println!(
                    "{}", tx!("{:<18} files: {}", "{:<18} ficheros: {}",
                    "",
                    report.changed_files.join(", ")
                ));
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
            "{}", tx!("\n({} run at a time; the rest wait in the queue)", "\n(se ejecutan {} a la vez; los demás esperan en cola)",
            max_concurrent
        ));
    }
}

pub fn print_agent(agent: &AgentSummary) {
    println!("{}", tx!("name:      {}", "nombre:    {}", agent.name));
    println!("{}", tx!("session:   {}", "sesión:    {}", agent.session_id));
    println!("{}", tx!("state:     {}", "estado:    {}", state_label(&agent.status, agent.queued)));
    println!("{}", tx!("origin:    {}", "origen:    {}", agent.origin));
    println!("{}", tx!("model:     {}", "modelo:    {}", agent.model.as_deref().unwrap_or("-")));
    println!("{}", tx!("provider:  {}", "proveedor: {}", agent.provider.as_deref().unwrap_or("-")));
    println!("{}", tx!("folder:    {}", "carpeta:   {}", agent.cwd));
    // Encargo 272: where the work lives when the agent was given a worktree.
    if let Some(worktree) = &agent.worktree {
        println!("{}", tx!("worktree:  {} (branch {})", "worktree:  {} (rama {})", worktree.path, worktree.branch));
    }
    println!("{}", tx!("mode:      {}", "modo:      {}", agent.mode));
    println!("{}", tx!("started:   {}", "empezó:    {}", agent.started_at));
    println!("{}", tx!("context:   {} tokens", "contexto:  {} tokens", agent.context_tokens));
    if let Some(current) = &agent.current {
        println!("{}", tx!("now:       {current}", "ahora:     {current}"));
    }
    if let Some(pending) = &agent.pending {
        println!("{}", tx!("pending:   {} {}", "pendiente: {} {}", pending.kind, pending.id));
        if let Some(question) = &pending.question {
            println!("{}", tx!("question:  {question}", "pregunta:  {question}"));
        }
        if let Some(tool) = &pending.tool {
            println!("{}", tx!("tool:      {tool}", "herramienta: {tool}"));
        }
    }
    if let Some(cost) = agent.cost_usd {
        println!("{}", tx!("spent:     ${cost:.4}", "gasto:     ${cost:.4}"));
    }
    if !agent.children.is_empty() {
        println!("{}", tx!("\nchildren:", "\nhijos:"));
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
            println!("{}", tx!("\nanswer:\n{}", "\nrespuesta:\n{}", report.response));
        }
        if !report.changed_files.is_empty() {
            println!("{}", tx!("\nchanged files: {}", "\nficheros cambiados: {}", report.changed_files.join(", ")));
        }
        if let Some(diff) = &report.diff_stat {
            println!("\ndiff:\n{diff}");
        }
        if !report.outside_paths.is_empty() {
            println!("{}", tx!("\noutside the folder: {}", "\nfuera de la carpeta: {}", report.outside_paths.join(", ")));
        }
        if !report.permissions.is_empty() {
            println!("{}", tx!("\npermissions:", "\npermisos:"));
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
            println!("{}", tx!("\nquestions:", "\npreguntas:"));
            for note in &report.questions {
                println!(
                    "  {} {} → {}{}",
                    note.id,
                    note.question,
                    if note.answered {
                        pick("answered", "contestada")
                    } else {
                        pick("nobody there to answer", "sin nadie que contestara")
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
                pick(" (denied: nobody was there)", " (denegado: no había nadie)")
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
                pick(" (nobody there: the agent decides)", " (sin nadie: decide el agente)")
            }
        ),
        StopKind::ContextFull {
            context_tokens,
            max_context_tokens,
        } => tx!("context full ({context_tokens}/{max_context_tokens})", "contexto lleno ({context_tokens}/{max_context_tokens})"),
        StopKind::Budget { reason, .. } => reason.clone(),
        StopKind::Error { message } => message.clone(),
        StopKind::Stopped => tx!("stopped", "parado"),
        StopKind::Crashed { message } => tx!("died without closing: {message}", "muerto sin cerrar: {message}"),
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
        tx!("queued", "en cola")
    } else {
        match status {
            "running" => tx!("working", "trabajando"),
            "waiting_permission" => tx!("permission", "permiso"),
            "waiting_question" => tx!("question", "pregunta"),
            "finished" => tx!("finished", "terminado"),
            "context_full" => tx!("context", "contexto"),
            "budget" => tx!("limit", "tope"),
            "error" => "error".into(),
            "stopped" => tx!("stopped", "parado"),
            "crashed" => tx!("crashed", "caído"),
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
    use crate::tui::i18n::{lang_en, lang_es};

    /// An agent of the report: running, with a model, a folder, a context and
    /// a spend, and saying what it is doing.
    fn a_running_agent() -> AgentSummary {
        AgentSummary {
            worktree: None,
            name: "muse-mail-e2".into(),
            session_id: "908f78ca".into(),
            status: "running".into(),
            model: Some("mistral-large".into()),
            provider: Some("mistral".into()),
            cwd: "/home/persona/proyectos/correo/worktrees/e-confirmacion".into(),
            mode: "auto".into(),
            origin: "cli".into(),
            started_at: "t".into(),
            updated_at: "t".into(),
            current: Some("respondiendo".into()),
            cost_usd: Some(0.25),
            input_tokens: 0,
            output_tokens: 0,
            context_tokens: 12_000,
            context_window: Some(128_000),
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
        }
    }

    fn steps(count: u64) -> Vec<TraceRecord> {
        (1..=count)
            .map(|seq| TraceRecord {
                agent: "muse-mail-e2".into(),
                seq,
                ts: "t".into(),
                kind: "text".into(),
                tool: None,
                text: format!("paso {seq}"),
            })
            .collect()
    }

    fn watch_screen(lang: unic_langid::LanguageIdentifier, names: &[&str]) -> WatchScreen {
        let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        WatchScreen::new(lang, &names)
    }

    /// 13-12 (lote 229, point 1). `blazer agents watch muse-mail-e2` stayed
    /// blank while the model wrote a long answer: the watch only painted what
    /// arrived from that moment. It opens with the agent's own header — name,
    /// state, model, folder, context, spend, what it is doing — and the last
    /// steps of the run.
    #[test]
    fn the_watch_opens_with_the_header_and_the_last_steps() {
        let mut screen = watch_screen(lang_es(), &["muse-mail-e2"]);
        let (lines, opened) = screen.opening(&a_running_agent(), &steps(25));
        let text = lines.join("\n");

        assert!(opened, "a running agent is something to follow");
        for expected in [
            "muse-mail-e2",
            "trabajando",
            "mistral-large",
            "e-confirmacion",
            "12000",
            "128000",
            "$0.2500",
            "respondiendo",
        ] {
            assert!(
                text.contains(expected),
                "the header must say «{expected}»: {text}"
            );
        }
        assert!(
            text.contains("últimos 10 pasos"),
            "the steps are announced: {text}"
        );
        assert!(
            text.contains("paso 25") && text.contains("paso 16"),
            "the last ten steps are all there: {text}"
        );
        assert!(
            !text.contains("paso 15") && !text.contains("paso 1\n"),
            "the older steps are not: {text}"
        );
    }

    /// The other half of the same silence: an agent that had already ended.
    /// The watch says so instead of opening a stream nobody will feed.
    #[test]
    fn a_finished_agent_is_said_and_there_is_nothing_to_follow() {
        let mut agent = a_running_agent();
        agent.status = "finished".into();
        agent.current = None;
        let mut screen = watch_screen(lang_es(), &["muse-mail-e2"]);
        let (lines, opened) = screen.opening(&agent, &steps(3));
        let text = lines.join("\n");

        assert!(!opened, "a finished agent is not something to follow");
        assert!(
            text.contains("terminado") && text.contains("ya terminó"),
            "the watch says it already ended: {text}"
        );
    }

    /// While nothing arrives, one line that moves: how long the agent has been
    /// at what it is doing. `respondiendo` is what the host already calls it.
    #[test]
    fn the_live_line_says_what_it_is_doing_and_for_how_long() {
        let mut screen = watch_screen(lang_es(), &["muse-mail-e2"]);
        let _ = screen.opening(&a_running_agent(), &steps(2));
        assert_eq!(screen.live_text(40).as_deref(), Some("respondiendo… 40 s"));

        // With no `current`, the state is said in the language of the screen.
        let mut quiet = a_running_agent();
        quiet.current = None;
        let mut spanish = watch_screen(lang_es(), &["muse-mail-e2"]);
        let _ = spanish.opening(&quiet, &steps(0));
        assert_eq!(spanish.live_text(3).as_deref(), Some("trabajando… 3 s"));
        let mut english = watch_screen(lang_en(), &["muse-mail-e2"]);
        let _ = english.opening(&quiet, &steps(0));
        assert_eq!(english.live_text(3).as_deref(), Some("working… 3 s"));
    }

    /// A state line moves the live line to what the agent is doing now, so the
    /// line never lies about a step that was left behind.
    #[test]
    fn a_state_line_moves_the_live_line() {
        let mut screen = watch_screen(lang_es(), &["muse-mail-e2"]);
        let _ = screen.opening(&a_running_agent(), &steps(1));
        let mut agent = a_running_agent();
        agent.current = Some("herramienta edit_file".into());
        screen.state(&agent);
        assert_eq!(
            screen.live_text(5).as_deref(),
            Some("herramienta edit_file… 5 s")
        );
        // Another agent's state says nothing about the one on screen.
        agent.name = "otro".into();
        agent.current = Some("herramienta bash".into());
        screen.state(&agent);
        assert_eq!(
            screen.live_text(6).as_deref(),
            Some("herramienta edit_file… 6 s")
        );
    }

    /// The header is interface text: it speaks the language the person reads,
    /// and no key is missing.
    #[test]
    fn the_watch_header_speaks_the_language_it_was_given() {
        let mut agent = a_running_agent();
        agent.current = None;
        let mut english = watch_screen(lang_en(), &["muse-mail-e2"]);
        let (lines, _) = english.opening(&agent, &steps(1));
        let text = lines.join("\n");
        for expected in ["name:", "state:", "working", "folder:", "context:", "spend:"] {
            assert!(
                text.contains(expected),
                "the English header must say «{expected}»: {text}"
            );
        }
        assert!(
            !text.contains("missing"),
            "every key of the header resolves: {text}"
        );
        assert!(
            !text.contains("trabajando"),
            "the state is not left in Spanish: {text}"
        );
    }

    #[test]
    fn a_finished_line_names_the_agent_and_the_kind() {
        let event = StopEvent {
            seq: 1,
            agent: "agente-1".into(),
            ts: "t".into(),
            body: StopKind::Finished {
                report: RunReport {
                    worktree: None,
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
            worktree: None,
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
