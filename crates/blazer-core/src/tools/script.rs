//! Code mode: a script that calls the tools (`run_script`, 08-12).
//!
//! The design is `intern/diseno/2026-12-08-code-mode.md`. The snippet the model
//! writes runs in QuickJS, inside this process, with no files, no network and no
//! processes of its own: every Blazer tool is installed in the script's global
//! scope as an async function with the tool's own name and the tool's own
//! arguments, and every call comes back out here as a [`ScriptRequest`]. The
//! agent loop answers each one through the same path a call made by the model
//! goes through — guardrails, the person's rules, the `auto` classifier, the
//! permission question — so a script can reach nothing the model could not, and
//! a call the person never allowed comes back as a rejected promise the snippet
//! sees as a JavaScript `Error`.
//!
//! Why a thread of its own: the engine's futures and its runtime are not `Send`
//! (QuickJS locks the runtime around every callback), while the agent's future
//! must be. One script, one thread, and the two halves talk over channels.
//!
//! This module knows nothing about permissions: it starts a script, hands out
//! the calls it makes, and formats what comes back. The agent decides.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::prelude::*;
use rquickjs::{AsyncContext, AsyncRuntime, Function, Promise, Value};
use tokio::sync::{mpsc, oneshot};

/// The most tool calls one script may make. The design's number.
pub const MAX_CALLS: usize = 200;

/// How long one script may run. The design's ten minutes.
pub const TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How much memory the engine may take before it gives up instead of the
/// machine. A script is a chain of tool calls, not a build.
const MEMORY_LIMIT: usize = 128 * 1024 * 1024;

/// The stack a snippet gets. Generous for recursion, small enough that a
/// runaway one comes back as an error.
const STACK_SIZE: usize = 4 * 1024 * 1024;

/// The name the eval'd source is filed under: it is what the stack of an error
/// says, and what the model reads in `error:`.
const SCRIPT_NAME: &str = "<run_script>";

/// How the snippet is retried when it has a `return` outside a function: the
/// prefix shares the first line with the snippet, so the line an error reports
/// is still the line the model wrote.
const WRAPPED_PREFIX: &str = "(async () => { ";
const WRAPPED_SUFFIX: &str = "\n})()";

/// How often the clock is looked at while a snippet waits for a promise. The
/// interrupt handler only runs between statements, and a promise that never
/// settles has no next statement.
const CLOCK_TICK: Duration = Duration::from_millis(100);

/// What the model reads when a limit stopped a snippet that was waiting. The
/// caller knows the exact reason and writes it over this sentence.
const CUT_WHILE_WAITING: &str = "the script was stopped while it waited for a promise";

/// One tool call a script asked for, and the way to answer it.
pub struct ScriptRequest {
    /// The tool, by the name the snippet called.
    pub name: String,
    /// Its arguments, as the snippet passed them.
    pub arguments: serde_json::Value,
    reply: oneshot::Sender<Result<String, String>>,
}

impl ScriptRequest {
    /// Answer the call: the text the tool produced, or the sentence the
    /// snippet will read out of the `Error` it gets.
    ///
    /// Answering a call nobody is waiting for any more (the script ended, the
    /// cap cut it) does nothing.
    pub fn answer(self, outcome: Result<String, String>) {
        let _ = self.reply.send(outcome);
    }
}

/// What one script produced. Every field is optional because a script that
/// throws still has a `stdout` and a list of what it did before it threw.
#[derive(Debug, Default)]
pub struct Outcome {
    /// The value of the last expression: text as it is, anything else as JSON.
    pub result: Option<String>,
    /// What `console.log` wrote, one entry per call.
    pub stdout: Vec<String>,
    /// The tools it called, in order, one entry per call.
    pub tools_used: Vec<String>,
    /// The line and the message, when the script threw.
    pub error: Option<String>,
}

impl Outcome {
    /// The result the model reads, in the design's format. Capped later by the
    /// same code that caps any other tool result.
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("result: ");
        out.push_str(self.result.as_deref().unwrap_or("(no value)"));
        out.push('\n');
        out.push_str("stdout: ");
        if self.stdout.is_empty() {
            out.push_str("(nothing)");
        } else {
            out.push_str(&self.stdout.join("\n"));
        }
        out.push('\n');
        out.push_str("tools_used: ");
        if self.tools_used.is_empty() {
            out.push_str("[]");
        } else {
            let mut unique: Vec<&str> = Vec::new();
            for name in &self.tools_used {
                if !unique.contains(&name.as_str()) {
                    unique.push(name.as_str());
                }
            }
            out.push('[');
            out.push_str(&unique.join(", "));
            out.push(']');
            if unique.len() != self.tools_used.len() {
                out.push_str(&format!(" ({} calls)", self.tools_used.len()));
            }
        }
        if let Some(error) = &self.error {
            out.push('\n');
            out.push_str("error: ");
            out.push_str(error);
        }
        out
    }
}

/// Limits for one run. `Limits::default()` is the design's pair.
#[derive(Clone, Debug)]
pub struct Limits {
    pub calls: usize,
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            calls: MAX_CALLS,
            timeout: TIMEOUT,
        }
    }
}

/// Start a script: the task that runs it, and the channel its calls arrive on.
///
/// The caller answers every [`ScriptRequest`] and waits for the task. Nothing
/// here waits for a call by itself, so a caller that stops answering stops the
/// script (its calls are rejected) instead of hanging it.
pub fn start(
    code: String,
    tools: Vec<String>,
    limits: Limits,
    stop: tokio_util::sync::CancellationToken,
) -> (
    tokio::task::JoinHandle<Outcome>,
    mpsc::Receiver<ScriptRequest>,
) {
    let (tx, rx) = mpsc::channel::<ScriptRequest>(4);
    let task = tokio::task::spawn_blocking(move || run_blocking(code, tools, limits, tx, stop));
    (task, rx)
}

/// Everything the engine needs while it runs.
struct Engine {
    calls_made: AtomicUsize,
    cap: usize,
    /// The script asked for more calls than the cap allows: the interrupt
    /// handler cuts it on the next statement it can.
    over_the_cap: AtomicBool,
    /// The clock ran out, same door.
    late: AtomicBool,
    /// The caller is gone or the turn was cancelled: stop.
    cancelled: AtomicBool,
    /// The turn's own stop, as a token: a script that never awaits still has to
    /// end when the person stops the turn, and its thread is not reachable any
    /// other way (see `should_interrupt`).
    stop: tokio_util::sync::CancellationToken,
    deadline: Instant,
    timeout: Duration,
    stdout: std::sync::Mutex<Vec<String>>,
    tools_used: std::sync::Mutex<Vec<String>>,
}

impl Engine {
    fn should_interrupt(&self) -> bool {
        // The turn's stop comes first: it is the person's, and it must be read
        // as a stop and not as a script that ran too long.
        if self.stop.is_cancelled() {
            self.cancelled.store(true, Ordering::Relaxed);
            return true;
        }
        if self.cancelled.load(Ordering::Relaxed) {
            return true;
        }
        if self.over_the_cap.load(Ordering::Relaxed) {
            return true;
        }
        if Instant::now() >= self.deadline {
            self.late.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    /// Why the script was cut, when it was cut by a limit rather than by its
    /// own code.
    fn cut_reason(&self) -> Option<String> {
        if self.over_the_cap.load(Ordering::Relaxed) {
            return Some(format!(
                "the script made more than {} tool calls and was stopped",
                self.cap
            ));
        }
        if self.late.load(Ordering::Relaxed) {
            return Some(format!(
                "the script passed its {} seconds and was stopped",
                self.timeout.as_secs()
            ));
        }
        if self.cancelled.load(Ordering::Relaxed) {
            return Some("the script was stopped before it finished".to_string());
        }
        None
    }
}

fn run_blocking(
    code: String,
    tools: Vec<String>,
    limits: Limits,
    tx: mpsc::Sender<ScriptRequest>,
    stop: tokio_util::sync::CancellationToken,
) -> Outcome {
    let engine = Arc::new(Engine {
        calls_made: AtomicUsize::new(0),
        cap: limits.calls,
        over_the_cap: AtomicBool::new(false),
        late: AtomicBool::new(false),
        cancelled: AtomicBool::new(false),
        stop,
        deadline: Instant::now() + limits.timeout,
        timeout: limits.timeout,
        stdout: std::sync::Mutex::new(Vec::new()),
        tools_used: std::sync::Mutex::new(Vec::new()),
    });

    let rt = match AsyncRuntime::new() {
        Ok(rt) => rt,
        Err(error) => {
            return Outcome {
                error: Some(format!("the script engine did not start: {error:?}")),
                ..Outcome::default()
            }
        }
    };

    let interrupt_engine = engine.clone();
    let running_engine = engine.clone();
    let script = futures::executor::block_on(async move {
        running_engine_limits(&rt, interrupt_engine).await;
        let ctx = AsyncContext::full(&rt).await.ok()?;
        Some(run_inside(ctx, code, tools, running_engine, tx).await)
    });

    let mut outcome = script.unwrap_or_else(|| Outcome {
        error: Some("the script engine did not start".to_string()),
        ..Outcome::default()
    });
    // A script the clock or the call cap cut did not finish, so the value it
    // never reached is not its result: the reason is what the model reads.
    if let Some(reason) = engine.cut_reason() {
        outcome.error = Some(reason);
        outcome.result = None;
    }
    outcome.stdout = engine.stdout.lock().map(|s| s.clone()).unwrap_or_default();
    outcome.tools_used = engine.tools_used.lock().map(|s| s.clone()).unwrap_or_default();
    outcome
}

/// The engine's borders, set before anything runs.
async fn running_engine_limits(rt: &AsyncRuntime, interrupt: Arc<Engine>) {
    rt.set_memory_limit(MEMORY_LIMIT).await;
    rt.set_max_stack_size(STACK_SIZE).await;
    // The only door that closes on a snippet that never awaits: QuickJS checks
    // it between statements, so `while (true) {}` costs the clock it was given
    // and not the thread.
    rt.set_interrupt_handler(Some(Box::new(move || interrupt.should_interrupt())))
        .await;
}

/// The script itself, inside a context that is already built.
async fn run_inside(
    ctx: AsyncContext,
    code: String,
    tools: Vec<String>,
    engine: Arc<Engine>,
    tx: mpsc::Sender<ScriptRequest>,
) -> Outcome {
    let bridged = engine.clone();
    let bridge = move |name: String, args_json: String| {
        let engine = bridged.clone();
        let tx = tx.clone();
        async move { bridge_call(engine, tx, name, args_json).await }
    };
    let printer = engine.clone();
    let waiter = engine.clone();

    let script_name = SCRIPT_NAME.to_string();
    let install = install_source(&tools);

    let failure = ctx
        .async_with(async move |ctx| {
            // Nothing here fails with a Rust `Err`: a broken engine is a
            // sentence the model reads, so it travels on the same channel as a
            // thrown script.
            let globals = ctx.globals();
            let call = match Function::new(ctx.clone(), Async(bridge)) {
                Ok(call) => call,
                Err(error) => return Err(format!("the engine could not install the bridge: {error:?}")),
            };
            if let Err(error) = globals.set("__blazer_call", call) {
                return Err(format!("the engine could not install the bridge: {error:?}"));
            }
            let stdout = match Function::new(ctx.clone(), move |line: String| {
                if let Ok(mut lines) = printer.stdout.lock() {
                    lines.push(line);
                }
            }) {
                Ok(stdout) => stdout,
                Err(error) => {
                    return Err(format!("the engine could not install console.log: {error:?}"))
                }
            };
            if let Err(error) = globals.set("__blazer_stdout", stdout) {
                return Err(format!("the engine could not install console.log: {error:?}"));
            }
            if let Err(error) = ctx.eval::<(), _>(install) {
                return Err(format!("the engine could not install the tools: {error:?}"));
            }

            let evaluated: Value = match eval_snippet(&ctx, &script_name, &code, &waiter) {
                Ok(value) => value,
                // A syntax error, or the interrupt handler cutting a snippet
                // that never awaited: the sentence is already built, and the
                // reason travels as the snippet's error.
                Err(error) => return Err(error),
            };
            let Some(promise) = evaluated.into_promise() else {
                return Ok(String::new());
            };
            let settled = match wait(&waiter, promise).await {
                Settled::Value(value) => value,
                Settled::Threw => return Err(exception_text(&ctx)),
                Settled::Cut => return Err(CUT_WHILE_WAITING.to_string()),
            };
            let value = match await_promises(&waiter, completion_value(settled)).await {
                Settled::Value(value) => value,
                Settled::Threw => return Err(exception_text(&ctx)),
                Settled::Cut => return Err(CUT_WHILE_WAITING.to_string()),
            };
            Ok(completion_text(&ctx, value))
        })
        .await;

    let mut outcome = Outcome::default();
    match failure {
        Ok(Ok(text)) => outcome.result = Some(text),
        // The script threw: the line and the message.
        Ok(Err(error)) => outcome.error = Some(error),
        // A job that threw outside the script's own frame (an unhandled
        // rejection in a promise the script forgot): `async_with` cancels the
        // closure and answers with the job.
        Err(job) => outcome.error = Some(format!("the script engine stopped: {job}")),
    }
    outcome
}

/// The options every pass over the snippet gets: the name an error's line is
/// filed under, and top-level `await`.
fn eval_options(script_name: &str) -> EvalOptions {
    let mut options = EvalOptions::default();
    options.filename = Some(script_name.to_string());
    options.promise = true;
    options
}

/// The snippet, as the model wrote it.
///
/// One failure is retried, and only this one: `return` outside a function is
/// not JavaScript, the engine refuses the whole source because of it, and the
/// same source inside an async function is what the model meant. The compiler
/// finds a syntax error before a line of the snippet runs, so the retry cannot
/// run a snippet twice — and the count of tool calls is checked anyway,
/// because running a snippet twice would call its tools twice.
fn eval_snippet<'js>(
    ctx: &rquickjs::Ctx<'js>,
    script_name: &str,
    code: &str,
    engine: &Engine,
) -> Result<Value<'js>, String> {
    match ctx.eval_with_options(code.as_bytes().to_vec(), eval_options(script_name)) {
        Ok(value) => Ok(value),
        Err(_) => {
            let thrown = ctx.catch();
            if !is_top_level_return(&thrown) || engine.calls_made.load(Ordering::Relaxed) != 0 {
                return Err(render_exception(thrown));
            }
            let wrapped = format!("{WRAPPED_PREFIX}{code}{WRAPPED_SUFFIX}");
            match ctx.eval_with_options(wrapped.into_bytes(), eval_options(script_name)) {
                Ok(value) => Ok(value),
                Err(_) => Err(exception_text(ctx)),
            }
        }
    }
}

/// Whether the engine refused the source because of a `return` outside a
/// function: the `SyntaxError` the compiler raises, worded the way it words it.
/// Nothing here looks for the word in the snippet, where a string, a comment or
/// a function may hold one and mean nothing by it.
fn is_top_level_return(thrown: &Value<'_>) -> bool {
    let Ok(exception) = rquickjs::Exception::from_value(thrown.clone()) else {
        return false;
    };
    let syntax_error = exception
        .get::<_, Option<String>>("name")
        .ok()
        .flatten()
        .is_some_and(|name| name == "SyntaxError");
    syntax_error
        && exception
            .message()
            .is_some_and(|message| message.contains("return not in a function"))
}

/// How a wait ended: with a value, with the snippet's error waiting in the
/// context for `exception_text`, or cut by one of the snippet's limits.
enum Settled<'js> {
    Value(Value<'js>),
    Threw,
    Cut,
}

/// Wait for a promise, but never past the snippet's clock.
///
/// The interrupt handler only runs between statements, and a promise nobody
/// resolves leaves none: without this tick, a snippet like that would hold its
/// thread until the caller gave up, which is not the cut a snippet that never
/// ends gets.
async fn wait<'js>(engine: &Engine, promise: Promise<'js>) -> Settled<'js> {
    let mut settled = promise.into_future::<Value>();
    loop {
        tokio::select! {
            outcome = &mut settled => {
                return match outcome {
                    Ok(value) => Settled::Value(value),
                    Err(_) => Settled::Threw,
                };
            }
            _ = tokio::time::sleep(CLOCK_TICK) => {
                if engine.should_interrupt() {
                    return Settled::Cut;
                }
            }
        }
    }
}

/// Await the value the snippet finished with, when that value is a promise: a
/// model that writes `(async () => {…})()` as the last expression, without the
/// `await` in front, gets what the function returned — or what it threw —
/// instead of `{}`.
async fn await_promises<'js>(engine: &Engine, mut value: Value<'js>) -> Settled<'js> {
    while let Some(promise) = value.as_promise().cloned() {
        match wait(engine, promise).await {
            Settled::Value(next) => value = next,
            Settled::Threw => return Settled::Threw,
            Settled::Cut => return Settled::Cut,
        }
    }
    Settled::Value(value)
}

/// One call from the snippet to a tool, into the envelope the snippet parses.
async fn bridge_call(
    engine: Arc<Engine>,
    tx: mpsc::Sender<ScriptRequest>,
    name: String,
    args_json: String,
) -> String {
    let arguments: serde_json::Value = match serde_json::from_str(&args_json) {
        Ok(value @ serde_json::Value::Object(_)) => value,
        // A tool takes one object of its own arguments. Anything else is the
        // snippet's mistake, and it reads it as the call's error instead of
        // reaching the tool as "no arguments at all".
        Ok(other) => {
            return reject(format!(
                "`{name}` takes one object of its arguments, and it was called with {other}"
            ))
        }
        Err(error) => {
            return reject(format!(
                "`{name}` was called with arguments that are not a JSON object: {error}"
            ))
        }
    };

    let made = engine.calls_made.fetch_add(1, Ordering::Relaxed) + 1;
    if made > engine.cap {
        engine.over_the_cap.store(true, Ordering::Relaxed);
        return reject(format!(
            "the script already made {} tool calls, which is the limit; it stops here",
            engine.cap
        ));
    }
    if let Ok(mut used) = engine.tools_used.lock() {
        used.push(name.clone());
    }

    let (reply_tx, reply_rx) = oneshot::channel();
    let request = ScriptRequest {
        name: name.clone(),
        arguments,
        reply: reply_tx,
    };
    if tx.send(request).await.is_err() {
        engine.cancelled.store(true, Ordering::Relaxed);
        return reject(format!("`{name}` was not run: the script has nobody to run it"));
    }
    match reply_rx.await {
        Ok(Ok(value)) => serde_json::json!({ "ok": true, "value": value }).to_string(),
        Ok(Err(error)) => reject(error),
        Err(_) => {
            engine.cancelled.store(true, Ordering::Relaxed);
            reject(format!("`{name}` was not answered"))
        }
    }
}

fn reject(message: String) -> String {
    serde_json::json!({ "ok": false, "error": message }).to_string()
}

/// The tool a script named, when a script may call it at all.
///
/// `None` covers both a name that is no tool and one the design keeps out of a
/// script (`ask_user`, `switch_mode`, `propose_plan`, the sub-agents, the
/// swarm, `run_script` itself). The engine only installs the callable ones, and
/// this is the second door: `__blazer_call` is reachable from a snippet, so the
/// name has to be checked where the call is answered, not only where the
/// functions are installed.
pub fn callable_tool(name: &str) -> Option<blazer_common::tools::ToolType> {
    blazer_common::tools::ToolType::from_name(name)
        .filter(blazer_common::tools::ToolType::can_run_inside_a_script)
}

/// The snippet's global scope: the bridge, a `console` that lands in the
/// output, and one async function per tool.
fn install_source(tools: &[String]) -> String {
    let mut source = String::from(
        r#"
globalThis.console = {
  log: (...parts) => __blazer_stdout(parts.map(part => typeof part === "string" ? part : stringify(part)).join(" ")),
  info: (...parts) => __blazer_stdout(parts.map(part => typeof part === "string" ? part : stringify(part)).join(" ")),
  warn: (...parts) => __blazer_stdout(parts.map(part => typeof part === "string" ? part : stringify(part)).join(" ")),
  error: (...parts) => __blazer_stdout(parts.map(part => typeof part === "string" ? part : stringify(part)).join(" ")),
};
function stringify(value) {
  try { return JSON.stringify(value); } catch (error) { return String(value); }
}
globalThis.__blazer_invoke = async (name, args) => {
  const passed = args === undefined || args === null ? {} : args;
  const reply = JSON.parse(await __blazer_call(name, JSON.stringify(passed)));
  if (!reply.ok) throw new Error(reply.error);
  return reply.value;
};
"#,
    );
    for tool in tools {
        // The tool's own name, one object of its own arguments. A snippet that
        // calls a tool that is not here gets a ReferenceError, which is the
        // answer the design wants for the excluded ones.
        source.push_str(&format!(
            "globalThis.{tool} = async (args) => __blazer_invoke(\"{tool}\", args);\n"
        ));
    }
    source
}

/// The value an async eval settles with: with top-level `await`, QuickJS
/// wraps the completion value as `{ value: <the last expression> }`.
fn completion_value<'js>(resolved: Value<'js>) -> Value<'js> {
    resolved
        .as_object()
        .and_then(|object| object.get::<_, Value>("value").ok())
        .unwrap_or(resolved)
}

/// The value the script finished with: a string as it is, anything else as
/// JSON, and `null`/`undefined` as no value at all.
fn completion_text<'js>(ctx: &rquickjs::Ctx<'js>, value: Value<'js>) -> String {
    if value.is_undefined() || value.is_null() {
        return String::new();
    }
    if let Some(text) = value.as_string() {
        return text.to_string().unwrap_or_default();
    }
    match ctx.json_stringify(value) {
        Ok(Some(text)) => text.to_string().unwrap_or_default(),
        _ => String::new(),
    }
}

/// `error:` — the line the script broke on and the message, when JavaScript
/// gives us one. Something that is not an `Error` is printed as it is.
fn exception_text(ctx: &rquickjs::Ctx<'_>) -> String {
    render_exception(ctx.catch())
}

/// The same for an exception that has already been taken out of the context.
fn render_exception(thrown: Value<'_>) -> String {
    if let Ok(exception) = rquickjs::Exception::from_value(thrown.clone()) {
        let message = exception.message().unwrap_or_default();
        let where_it_happened = exception
            .stack()
            .unwrap_or_default()
            .lines()
            .find_map(|line| {
                let (_, rest) = line.split_once(&format!("{SCRIPT_NAME}:"))?;
                let line_number = rest.split(':').next()?;
                Some(line_number.trim().to_string())
            });
        return match where_it_happened {
            Some(line) if !line.is_empty() => format!("line {line}: {message}"),
            _ => message,
        };
    }
    if thrown.is_undefined() {
        return "the script threw".to_string();
    }
    format!("{thrown:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The agent's stand-in: answers each call from a table, in order, and
    /// records what it was asked. The engine has no opinion about who answers.
    async fn run_with(
        code: &str,
        tools: &[&str],
        limits: Limits,
        answer: impl Fn(&str, &serde_json::Value) -> Result<String, String>,
    ) -> Outcome {
        let (task, mut calls) = start(
            code.to_string(),
            tools.iter().map(|tool| tool.to_string()).collect(),
            limits,
            tokio_util::sync::CancellationToken::new(),
        );
        let mut task = task;
        loop {
            tokio::select! {
                biased;
                finished = &mut task => {
                    return finished.expect("the engine's thread finished");
                }
                Some(call) = calls.recv() => {
                    let answer = answer(&call.name, &call.arguments);
                    call.answer(answer);
                }
            }
        }
    }

    fn only(answer: impl Fn(&str, &serde_json::Value) -> Result<String, String>) -> impl Fn(&str, &serde_json::Value) -> Result<String, String> {
        answer
    }

    /// The point of the whole thing: a call the person (or a rule, or the
    /// guardrails) denied comes back as an `Error` the snippet can catch, and
    /// the script carries on with the next call. Nothing is thrown away.
    #[tokio::test]
    async fn a_denied_call_throws_and_the_script_carries_on() {
        let code = r#"
            let denied = "not denied";
            try {
                await bash({ command: "rm -rf /" });
            } catch (error) {
                denied = error.message;
            }
            const found = await grep({ pattern: "run_script", path: "src" });
            ({ denied, found });
        "#;
        let outcome = run_with(
            code,
            &["bash", "grep"],
            Limits::default(),
            only(|name, _| match name {
                "bash" => Err("Blocked by the person's permission rule `rm`".to_string()),
                _ => Ok("src/a.rs:1:run_script".to_string()),
            }),
        )
        .await;

        assert_eq!(outcome.error, None, "the script caught it and finished");
        let result = outcome.result.expect("the object it returned");
        assert!(
            result.contains("Blocked by the person's permission rule `rm`"),
            "the snippet reads the reason: {result}"
        );
        assert!(
            result.contains("src/a.rs:1:run_script"),
            "and the next call ran: {result}"
        );
        assert_eq!(outcome.tools_used, vec!["bash", "grep"]);
    }

    /// The cap is a hard stop, not a suggestion: a loop that catches every
    /// error would otherwise run until the clock.
    #[tokio::test]
    async fn the_call_cap_stops_a_runaway_script() {
        let code = r#"
            while (true) {
                try { await read_file({ path: "x" }); } catch (error) {}
            }
        "#;
        let limits = Limits {
            calls: 3,
            timeout: Duration::from_secs(30),
        };
        let outcome = run_with(code, &["read_file"], limits, only(|_, _| Ok(String::new()))).await;
        let error = outcome.error.expect("it says why it stopped");
        assert!(
            error.contains("more than 3 tool calls"),
            "the cap is what stopped it: {error}"
        );
        assert_eq!(
            outcome.tools_used.len(),
            3,
            "three calls were made and the fourth was refused"
        );
        assert_eq!(outcome.result, None, "a cut script has no result");
    }

    /// A tool the design keeps out of a script is not there: calling it is a
    /// `ReferenceError`, which is what a model reads as "not available".
    #[tokio::test]
    async fn an_excluded_tool_does_not_exist_inside_the_script() {
        let code = r#"
            const seen = typeof ask_user;
            let failure = "none";
            try { await ask_user({ question: "y ahora?" }); } catch (error) { failure = error.name; }
            ({ seen, failure });
        "#;
        let outcome = run_with(code, &["read_file"], Limits::default(), only(|_, _| Ok(String::new()))).await;
        let result = outcome.result.expect("the object it returned");
        assert!(result.contains("\"seen\":\"undefined\""), "{result}");
        assert!(result.contains("ReferenceError"), "{result}");
        assert!(outcome.tools_used.is_empty());

        // And the list is the same one the prompt teaches.
        assert!(callable_tool("read_file").is_some());
        assert!(callable_tool("ask_user").is_none());
        assert!(callable_tool("run_script").is_none());
        assert!(callable_tool("not_a_tool").is_none());
    }

    /// The format the design fixed: what the last expression was, what
    /// `console.log` wrote, what tools ran.
    #[tokio::test]
    async fn the_outcome_has_the_designs_shape() {
        let code = r#"
            console.log("hola", { a: 1 });
            console.log("segunda");
            const text = await read_file({ path: "Cargo.toml", limit: 3 });
            ({ lines: text.split("\n").length, said: "fine" });
        "#;
        let outcome = run_with(
            code,
            &["read_file"],
            Limits::default(),
            only(|_, _| Ok("a\nb\nc".to_string())),
        )
        .await;
        assert_eq!(outcome.error, None);
        let rendered = outcome.render();
        assert!(rendered.starts_with("result: {\"lines\":3,"), "{rendered}");
        assert!(
            rendered.contains("stdout: hola {\"a\":1}\nsegunda"),
            "console.log keeps its order and formats values: {rendered}"
        );
        assert!(rendered.contains("tools_used: [read_file]"), "{rendered}");
        assert!(!rendered.contains("error:"), "nothing failed: {rendered}");
    }

    /// A plain string is the result as it is, and a snippet with no calls and
    /// no value says so instead of printing an empty row.
    #[tokio::test]
    async fn a_string_result_is_not_wrapped_in_json() {
        let outcome = run_with(
            "'solo esto'",
            &["read_file"],
            Limits::default(),
            only(|_, _| Ok(String::new())),
        )
        .await;
        assert_eq!(outcome.result.as_deref(), Some("solo esto"));
        assert!(outcome.render().contains("result: solo esto"));
        assert!(outcome.render().contains("stdout: (nothing)"));
        assert!(outcome.render().contains("tools_used: []"));
    }

    /// An error carries the line it happened on: a model fixing a 60-line
    /// script needs to know where to look.
    #[tokio::test]
    async fn a_throw_reports_its_line_and_message() {
        let code = "const first = 1;\nnull.boom;\n";
        let outcome = run_with(code, &[], Limits::default(), only(|_, _| Ok(String::new()))).await;
        let error = outcome.error.expect("it threw");
        assert!(error.contains("line 2"), "the line it broke on: {error}");
        assert!(error.contains("boom"), "the message: {error}");
        assert_eq!(outcome.result, None);
    }

    /// A snippet that never awaits would hold the thread for ever; the clock
    /// cuts it, and the model reads why.
    #[tokio::test]
    async fn the_clock_cuts_a_snippet_that_never_awaits() {
        let limits = Limits {
            calls: 10,
            timeout: Duration::from_secs(1),
        };
        let outcome = run_with("while (true) {}", &[], limits, only(|_, _| Ok(String::new()))).await;
        let error = outcome.error.expect("it was stopped");
        assert!(error.contains("seconds"), "{error}");
    }

    /// Arguments reach the tool exactly as the snippet wrote them, and a tool
    /// called with something that is not an object is refused with a sentence
    /// the snippet reads.
    #[tokio::test]
    async fn arguments_arrive_as_the_snippet_wrote_them() {
        let seen: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let recorded = seen.clone();
        let code = r#"
            await read_file({ path: "src/main.rs", offset: 1375, limit: 46 });
            let bad = "no";
            try { await read_file("not an object"); } catch (error) { bad = error.message; }
            ({ bad });
        "#;
        let outcome = run_with(code, &["read_file"], Limits::default(), move |_, args| {
            recorded.lock().unwrap().push(args.to_string());
            Ok(String::new())
        })
        .await;
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "the second call never reached the tool");
        assert!(seen[0].contains("\"offset\":1375"), "{}", seen[0]);
        assert!(seen[0].contains("\"path\":\"src/main.rs\""), "{}", seen[0]);
        let result = outcome.result.expect("the object");
        assert!(
            result.contains("takes one object of its arguments"),
            "a call that is not an object is refused with a sentence: {result}"
        );
    }

    /// A model writes `return` at the top level all the time. Outside a
    /// function it is not JavaScript, and the engine refuses the whole
    /// source — so the snippet is retried inside one, and the value comes
    /// back as the result.
    #[tokio::test]
    async fn a_top_level_return_is_the_value() {
        let outcome = run_with(
            r#"return "listo";"#,
            &[],
            Limits::default(),
            only(|_, _| Ok(String::new())),
        )
        .await;
        assert_eq!(outcome.error, None, "{:?}", outcome.error);
        assert_eq!(outcome.result.as_deref(), Some("listo"));
    }

    /// The same with `await` in front of what it returns.
    #[tokio::test]
    async fn a_top_level_return_waits_for_what_it_returns() {
        let outcome = run_with(
            r#"return await read_file({ path: "a" });"#,
            &["read_file"],
            Limits::default(),
            only(|_, _| Ok("linea".to_string())),
        )
        .await;
        assert_eq!(outcome.error, None, "{:?}", outcome.error);
        assert_eq!(outcome.result.as_deref(), Some("linea"));
        assert_eq!(outcome.tools_used, vec!["read_file"]);
    }

    /// And inside an `if`, which is the shape a model uses when it decides
    /// what to give back after looking at something.
    #[tokio::test]
    async fn a_top_level_return_inside_an_if_is_the_value() {
        let code = r#"
            const found = await grep({ pattern: "run_script", path: "src" });
            if (found.length > 0) {
                return "encontrado";
            }
            return "nada";
        "#;
        let outcome = run_with(
            code,
            &["grep"],
            Limits::default(),
            only(|_, _| Ok("src/a.rs:1:run_script".to_string())),
        )
        .await;
        assert_eq!(outcome.error, None, "{:?}", outcome.error);
        assert_eq!(outcome.result.as_deref(), Some("encontrado"));
    }

    /// A syntax error is found before a line of the snippet runs, so the retry
    /// cannot run it twice: the tool a snippet called before its `return` is
    /// called once, not twice.
    #[tokio::test]
    async fn a_tool_called_before_a_top_level_return_runs_once() {
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let code = r#"
            const text = await read_file({ path: "a" });
            return text + "!";
        "#;
        let outcome = run_with(code, &["read_file"], Limits::default(), move |_, _| {
            counted.fetch_add(1, Ordering::Relaxed);
            Ok("linea".to_string())
        })
        .await;
        assert_eq!(outcome.error, None, "{:?}", outcome.error);
        assert_eq!(outcome.result.as_deref(), Some("linea!"));
        assert_eq!(calls.load(Ordering::Relaxed), 1, "the snippet ran once");
        assert_eq!(outcome.tools_used.len(), 1);
    }

    /// The retry puts the snippet inside a function, and the lines it reports
    /// stay the lines the model wrote: the prefix shares the first line, so
    /// only columns move. Both a throw and a compile error answer with the
    /// line of the snippet.
    #[tokio::test]
    async fn an_error_after_a_top_level_return_keeps_the_snippets_line() {
        let code = "const first = 1;\nthrow new Error(\"boom\");\nreturn 2;\n";
        let outcome = run_with(code, &[], Limits::default(), only(|_, _| Ok(String::new()))).await;
        let error = outcome.error.expect("it threw");
        assert!(error.contains("line 2"), "the line it broke on: {error}");
        assert!(error.contains("boom"), "the message: {error}");
        assert_eq!(outcome.result, None);

        let code = "return 1;\nconst broken = ;\n";
        let outcome = run_with(code, &[], Limits::default(), only(|_, _| Ok(String::new()))).await;
        let error = outcome.error.expect("it was refused");
        assert!(error.contains("line 2"), "the line it broke on: {error}");
        assert!(error.contains("unexpected"), "the message: {error}");
    }

    /// The measured case: a model writes an async function and forgets the
    /// `await` in front of it. The promise is the value, so it is awaited, and
    /// the result is what the function returned instead of `{}`.
    #[tokio::test]
    async fn an_async_function_without_await_gives_its_value() {
        let code = r#"(async () => {
            const text = await read_file({ path: "a" });
            return text;
        })();"#;
        let outcome = run_with(
            code,
            &["read_file"],
            Limits::default(),
            only(|_, _| Ok("linea".to_string())),
        )
        .await;
        assert_eq!(outcome.error, None, "{:?}", outcome.error);
        assert_eq!(outcome.result.as_deref(), Some("linea"));
        assert_eq!(outcome.tools_used, vec!["read_file"]);
    }

    /// A rejected promise is the snippet's error, with the line and the
    /// message a thrown one gets.
    #[tokio::test]
    async fn a_rejected_promise_is_the_snippets_error() {
        let code = "(async () => {\n throw new Error(\"no va\");\n})();";
        let outcome = run_with(code, &[], Limits::default(), only(|_, _| Ok(String::new()))).await;
        let error = outcome.error.expect("it threw");
        assert!(error.contains("no va"), "the message: {error}");
        assert!(error.contains("line 2"), "the line: {error}");
        assert_eq!(outcome.result, None);
    }

    /// A promise nobody resolves is a snippet that never ends: the clock is
    /// what cuts it, the same sentence a snippet that never awaits gets.
    #[tokio::test]
    async fn a_promise_that_never_settles_is_cut_by_the_clock() {
        let limits = Limits {
            calls: 10,
            timeout: Duration::from_secs(1),
        };
        let outcome = run_with(
            "new Promise(() => {});",
            &[],
            limits.clone(),
            only(|_, _| Ok(String::new())),
        )
        .await;
        let error = outcome.error.expect("it was stopped");
        assert!(error.contains("seconds"), "the clock cut it: {error}");
        assert_eq!(outcome.result, None);

        // The same when the snippet waits for it at the top level, which used
        // to hold the thread until the caller gave up.
        let outcome = run_with(
            "await new Promise(() => {});",
            &[],
            limits,
            only(|_, _| Ok(String::new())),
        )
        .await;
        let error = outcome.error.expect("it was stopped");
        assert!(error.contains("seconds"), "the clock cut it: {error}");
    }

    /// Nothing changes for the snippets that already worked: with no
    /// top-level `return`, the last expression is still the value.
    #[tokio::test]
    async fn the_last_expression_is_still_the_value() {
        let code = "const a = 1;\nconst b = 2;\n({ sum: a + b });";
        let outcome = run_with(code, &[], Limits::default(), only(|_, _| Ok(String::new()))).await;
        assert_eq!(outcome.error, None, "{:?}", outcome.error);
        assert_eq!(outcome.result.as_deref(), Some("{\"sum\":3}"));
    }

    /// `return` inside a string, a comment or a function is not a top-level
    /// `return`: nothing is retried and the last expression still decides.
    #[tokio::test]
    async fn a_return_in_a_string_a_comment_or_a_function_changes_nothing() {
        let code = r#"
            const text = "return 1;";
            // return 2;
            /* return 3; */
            function inner() { return "dentro"; }
            inner();
        "#;
        let outcome = run_with(code, &[], Limits::default(), only(|_, _| Ok(String::new()))).await;
        assert_eq!(outcome.error, None, "{:?}", outcome.error);
        assert_eq!(outcome.result.as_deref(), Some("dentro"));
        assert!(outcome.tools_used.is_empty());
    }

    /// Any other syntax error is not the one a retry can fix, so the snippet
    /// keeps the error the engine gave — the line the model wrote it on, and
    /// nothing run.
    #[tokio::test]
    async fn another_syntax_error_is_not_retried() {
        let code = "const broken = ;\n";
        let outcome = run_with(code, &[], Limits::default(), only(|_, _| Ok(String::new()))).await;
        let error = outcome.error.expect("it was refused");
        assert!(error.contains("line 1"), "the line: {error}");
        assert!(
            !error.contains("return"),
            "the snippet is not wrapped for an error it does not have: {error}"
        );
        assert_eq!(outcome.result, None);
        assert!(outcome.tools_used.is_empty());
    }
}
