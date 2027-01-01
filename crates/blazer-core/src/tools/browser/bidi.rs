//! The WebDriver BiDi transport: Firefox, Edge, Safari and their relatives,
//! through each browser's own WebDriver binary.
//!
//! WebDriver BiDi is the W3C standard the decision of 11-12 (27.1) asked for:
//! one session is created over the WebDriver HTTP API with `webSocketUrl`
//! asked for, and everything after that — navigating, evaluating, clicking,
//! capturing — goes over that WebSocket in the browser's own JSON protocol.
//! The driver is a small bridge process; the browser keeps its own profile
//! handling and its own session, which is why Firefox works without Blazer
//! knowing anything about Gecko.
//!
//! What BiDi does not expose (a full accessibility tree, clicking a node by a
//! CDP ref) is refused through [`unsupported`], never faked.

use async_trait::async_trait;
use base64::Engine as _;
use blazer_common::lang::pick;
use blazer_common::tx;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, oneshot, Mutex};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::detect::{BrowserProtocol, DetectedBrowser};
use super::engine::{unsupported, ClickTarget, ConsoleMessage, Engine, PageInfo};

/// How long a driver gets to answer `/status` after it was started.
const DRIVER_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// How often readiness is polled while the driver starts.
const DRIVER_POLL: std::time::Duration = std::time::Duration::from_millis(150);
/// How long one BiDi command may take before it is reported as stuck.
const COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// An event the reader task saw and a waiting command may care about.
#[derive(Debug, Clone)]
pub struct BidiEvent {
    pub method: String,
    pub params: Value,
}

/// What the reader task needs to hand a command its answer.
type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

pub struct BidiSession {
    /// The driver process Blazer started, when it started one. Dropping the
    /// session kills it: a browser nobody is driving must not keep a port.
    driver: Option<std::process::Child>,
    /// `http://127.0.0.1:<port>` of the driver, for ending the session.
    driver_url: String,
    session_id: String,
    /// The writing half of the socket. The reading half lives in its task.
    socket: Mutex<futures::stream::SplitSink<WsStream, WsMessage>>,
    pending: Pending,
    next_id: AtomicU64,
    /// The tab every command refers to.
    context: String,
    console_log: Arc<Mutex<Vec<ConsoleMessage>>>,
    events: broadcast::Sender<BidiEvent>,
    browser_name: &'static str,
    _reader_task: tokio::task::JoinHandle<()>,
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl BidiSession {
    /// Start the browser's driver, create a session over WebDriver, and drive
    /// it over BiDi. `browser` is the row the selector chose: its executable
    /// goes to the driver, and its driver binary is what runs.
    pub async fn launch(
        browser: &DetectedBrowser,
        url: Option<&str>,
        headless: bool,
    ) -> anyhow::Result<BidiSession> {
        let driver_path = browser.driver.clone().ok_or_else(|| {
            anyhow::anyhow!(tx!(
                "There is no WebDriver driver for {}.",
                "No hay driver WebDriver para {}.",
                browser.display_name
            ))
        })?;
        let browser_path = browser.executable.clone().ok_or_else(|| {
            anyhow::anyhow!(tx!(
                "The executable for {} was not found.",
                "No se encontró el ejecutable de {}.",
                browser.display_name
            ))
        })?;

        let port = free_port()?;
        let mut command = std::process::Command::new(&driver_path);
        match browser.id {
            "safari" => {
                command.arg("--port").arg(port.to_string());
            }
            _ => {
                command.arg("--port").arg(port.to_string());
                // geckodriver takes the Firefox binary itself; msedgedriver
                // reads it from the capabilities instead.
                if matches!(browser.id, "firefox" | "firefox-esr" | "librewolf") {
                    command.arg("--binary").arg(&browser_path);
                }
            }
        }
        command
            // The driver logs to stderr; a pipe nobody reads fills up and the
            // driver stalls. Its diagnostics are not needed to drive a page.
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let driver = command.spawn().map_err(|error| {
            anyhow::anyhow!(tx!(
                "Could not start {} ({}): {error}",
                "No se pudo arrancar {} ({}): {error}",
                driver_path.display(),
                browser.display_name
            ))
        })?;

        let driver_url = format!("http://127.0.0.1:{port}");
        wait_for_driver(&driver_url).await.map_err(|error| {
            // The driver went away before answering: say which one, so a
            // person can run it themselves and read what it says.
            anyhow::anyhow!(tx!(
                "{} did not answer at {driver_url}: {error}. Run it yourself to see why.",
                "{} no respondió en {driver_url}: {error}. Ejecútalo a mano para ver por qué.",
                driver_path.display()
            ))
        })?;

        let capabilities = json!({
            "alwaysMatch": {
                "browserName": browser_name_capability(browser.id),
                "webSocketUrl": true,
                "acceptInsecureCerts": true,
                "options_for": browser_options(browser, &browser_path, headless),
            }
        });
        // The per-browser options are a keyed object, not a fixed sibling.
        let capabilities = {
            let mut always = capabilities["alwaysMatch"].clone();
            let options = always
                .as_object_mut()
                .and_then(|object| object.remove("options_for"))
                .unwrap_or(Value::Null);
            if let Some(object) = always.as_object_mut() {
                if let Some(key) = options_key(browser.id) {
                    object.insert(key.to_string(), options);
                }
            }
            json!({ "capabilities": { "alwaysMatch": always } })
        };

        let client = reqwest::Client::new();
        let response = client
            .post(format!("{driver_url}/session"))
            .json(&capabilities)
            .send()
            .await?;
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let detail = body
                .get("value")
                .and_then(|value| value.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(pick("no detail", "sin detalle"));
            return Err(anyhow::anyhow!(tx!(
                "The driver did not create the session ({status}): {detail}",
                "El driver no creó la sesión ({status}): {detail}"
            )));
        }
        let session_id = body
            .pointer("/value/sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let ws_url = body
            .pointer("/value/capabilities/webSocketUrl")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                anyhow::anyhow!(tx!(
                    "The {} driver does not offer WebDriver BiDi (`webSocketUrl` is missing). Update the driver to a version with BiDi.",
                    "El driver de {} no ofrece WebDriver BiDi (falta `webSocketUrl`). Actualiza el driver a una versión con BiDi.",
                    browser.display_name
                ))
            })?;

        let (stream, _) = tokio_tungstenite::connect_async(&ws_url).await?;
        let (sink, mut source) = stream.split();

        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let console_log: Arc<Mutex<Vec<ConsoleMessage>>> = Arc::new(Mutex::new(Vec::new()));
        let (events, _) = broadcast::channel(64);

        let reader_pending = Arc::clone(&pending);
        let reader_console = Arc::clone(&console_log);
        let reader_events = events.clone();
        let reader_task = tokio::spawn(async move {
            while let Some(message) = source.next().await {
                let Ok(message) = message else { break };
                let WsMessage::Text(text) = message else {
                    continue;
                };
                let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                match frame.get("type").and_then(Value::as_str) {
                    Some("success") | Some("error") => {
                        let Some(id) = frame.get("id").and_then(Value::as_u64) else {
                            continue;
                        };
                        let Some(sender) = reader_pending.lock().await.remove(&id) else {
                            continue;
                        };
                        let answer = if frame.get("type").and_then(Value::as_str) == Some("error") {
                            Err(format!(
                                "{}: {}",
                                frame
                                    .get("error")
                                    .and_then(Value::as_str)
                                    .unwrap_or("error"),
                                frame
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or(pick("no detail", "sin detalle"))
                            ))
                        } else {
                            Ok(frame.get("result").cloned().unwrap_or(Value::Null))
                        };
                        let _ = sender.send(answer);
                    }
                    Some("event") => {
                        let method = frame
                            .get("method")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let params = frame.get("params").cloned().unwrap_or(Value::Null);
                        if method == "log.entryAdded" {
                            // A console line is also an event other commands
                            // may be waiting for.
                            if let Some(line) = console_line(&params) {
                                reader_console.lock().await.push(line);
                            }
                        }
                        let _ = reader_events.send(BidiEvent { method, params });
                    }
                    _ => {}
                }
            }
            // The socket closed: nothing waiting can ever be answered.
            let mut waiting = reader_pending.lock().await;
            for (_, sender) in waiting.drain() {
                let _ = sender.send(Err(tx!(
                    "the WebDriver BiDi connection closed",
                    "la conexión WebDriver BiDi se cerró"
                )));
            }
        });

        let mut session = BidiSession {
            driver: Some(driver),
            driver_url,
            session_id,
            socket: Mutex::new(sink),
            pending,
            next_id: AtomicU64::new(1),
            context: String::new(),
            console_log,
            events,
            browser_name: browser.display_name,
            _reader_task: reader_task,
        };

        session
            .subscribe(&["log.entryAdded", "browsingContext.load"])
            .await?;
        session.context = session.first_context().await?;
        if let Some(url) = url {
            session.navigate(url).await?;
        }
        Ok(session)
    }

    /// One command over the socket: registered, sent, and awaited with a cap.
    async fn command(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().await.insert(id, sender);
        let frame = json!({ "id": id, "method": method, "params": params });
        self.socket
            .lock()
            .await
            .send(WsMessage::Text(frame.to_string().into()))
            .await?;
        match tokio::time::timeout(COMMAND_TIMEOUT, receiver).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(error))) => Err(anyhow::anyhow!("{method}: {error}")),
            Ok(Err(_)) => Err(anyhow::anyhow!(tx!(
                "{method}: the response was lost",
                "{method}: la respuesta se perdió"
            ))),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(anyhow::anyhow!(tx!(
                    "{method}: the browser did not answer in {} s",
                    "{method}: el navegador no contestó en {} s",
                    COMMAND_TIMEOUT.as_secs()
                )))
            }
        }
    }

    async fn subscribe(&mut self, events: &[&str]) -> anyhow::Result<()> {
        self.command("session.subscribe", json!({ "events": events }))
            .await?;
        Ok(())
    }

    /// The tab commands address: the first top-level context of the session.
    async fn first_context(&self) -> anyhow::Result<String> {
        let tree = self.command("browsingContext.getTree", json!({})).await?;
        tree.get("contexts")
            .and_then(Value::as_array)
            .and_then(|contexts| contexts.first())
            .and_then(|context| context.get("context"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                anyhow::anyhow!(tx!(
                    "The driver gave no browsing context",
                    "El driver no dio ningún contexto de navegación"
                ))
            })
    }

    /// Run a script in the tab and return its value as plain JSON.
    async fn script(&self, expression: &str) -> anyhow::Result<Value> {
        let result = self
            .command(
                "script.evaluate",
                json!({
                    "expression": expression,
                    "target": { "context": self.context },
                    "awaitPromise": true,
                    "resultOwnership": "none",
                }),
            )
            .await?;
        if let Some(details) = result.get("exceptionDetails") {
            return Err(anyhow::anyhow!(tx!(
                "the script threw an exception: {}",
                "el script lanzó una excepción: {}",
                serde_json::to_string(details).unwrap_or_default()
            )));
        }
        Ok(remote_value_to_json(
            result.get("result").unwrap_or(&Value::Null),
        ))
    }

    /// Where the middle of an element is, in viewport coordinates, after
    /// bringing it into view. `None` when no element matches.
    async fn element_center(&self, selector: &str) -> anyhow::Result<Option<(f64, f64)>> {
        let script = format!(
            r#"(function () {{
                var el = document.querySelector({selector});
                if (!el) {{ return null; }}
                el.scrollIntoView({{ block: 'center', inline: 'center' }});
                var box = el.getBoundingClientRect();
                return {{ x: box.x + box.width / 2, y: box.y + box.height / 2 }};
            }})()"#,
            selector = json_string(selector)
        );
        let value = self.script(&script).await?;
        Ok(value
            .get("x")
            .and_then(Value::as_f64)
            .zip(value.get("y").and_then(Value::as_f64)))
    }

    /// A real pointer click: move, press, release.
    async fn pointer_click(&self, x: f64, y: f64) -> anyhow::Result<()> {
        self.command(
            "input.performActions",
            json!({
                "context": self.context,
                "actions": [{
                    "type": "pointer",
                    "id": "mouse",
                    "parameters": { "pointerType": "mouse" },
                    "actions": [
                        { "type": "pointerMove", "x": x, "y": y, "origin": "viewport" },
                        { "type": "pointerDown", "button": 0 },
                        { "type": "pointerUp", "button": 0 },
                    ],
                }],
            }),
        )
        .await?;
        Ok(())
    }

    async fn focus(&self, selector: &str) -> anyhow::Result<()> {
        let found = self
            .script(&format!(
                "(function () {{ var el = document.querySelector({}); if (!el) return false; el.focus(); return true; }})()",
                json_string(selector)
            ))
            .await?;
        if found.as_bool() != Some(true) {
            return Err(anyhow::anyhow!("Element not found: {selector}"));
        }
        Ok(())
    }
}

#[async_trait]
impl Engine for BidiSession {
    fn protocol(&self) -> BrowserProtocol {
        BrowserProtocol::Bidi
    }

    fn browser_name(&self) -> &'static str {
        self.browser_name
    }

    async fn navigate(&mut self, url: &str) -> anyhow::Result<PageInfo> {
        // `complete` is BiDi's own "wait for the load": the answer arrives
        // when the page it landed on is done, redirects included.
        self.command(
            "browsingContext.navigate",
            json!({ "context": self.context, "url": url, "wait": "complete" }),
        )
        .await?;
        self.info().await
    }

    async fn info(&mut self) -> anyhow::Result<PageInfo> {
        let title = self
            .script("document.title")
            .await?
            .as_str()
            .unwrap_or_default()
            .to_string();
        let url = self
            .script("location.href")
            .await?
            .as_str()
            .unwrap_or_default()
            .to_string();
        Ok(PageInfo { title, url })
    }

    async fn screenshot(
        &mut self,
        full_page: bool,
        selector: Option<&str>,
    ) -> anyhow::Result<Vec<u8>> {
        let mut params = json!({
            "context": self.context,
            "origin": if full_page { "document" } else { "viewport" },
        });
        if let Some(selector) = selector {
            // BiDi captures a region, not an element: the box of the element
            // is measured first and that region is captured.
            let box_value = self
                .script(&format!(
                    r#"(function () {{
                        var el = document.querySelector({});
                        if (!el) {{ return null; }}
                        el.scrollIntoView({{ block: 'start', inline: 'start' }});
                        var r = el.getBoundingClientRect();
                        return {{ x: r.x, y: r.y, width: r.width, height: r.height }};
                    }})()"#,
                    json_string(selector)
                ))
                .await?;
            if box_value.is_null() {
                return Err(anyhow::anyhow!("Element not found: {selector}"));
            }
            params["clip"] = json!({
                "type": "box",
                "x": box_value.get("x").and_then(Value::as_f64).unwrap_or(0.0),
                "y": box_value.get("y").and_then(Value::as_f64).unwrap_or(0.0),
                "width": box_value.get("width").and_then(Value::as_f64).unwrap_or(0.0),
                "height": box_value.get("height").and_then(Value::as_f64).unwrap_or(0.0),
            });
            // A clip is measured against the viewport.
            params["origin"] = json!("viewport");
        }
        let result = self
            .command("browsingContext.captureScreenshot", params)
            .await?;
        let data = result
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                anyhow::anyhow!(tx!(
                    "The BiDi capture arrived with no data",
                    "La captura BiDi llegó sin datos"
                ))
            })?;
        Ok(base64::engine::general_purpose::STANDARD.decode(data)?)
    }

    async fn click(&mut self, target: ClickTarget) -> anyhow::Result<String> {
        match target {
            ClickTarget::Selector(selector) => {
                let Some((x, y)) = self.element_center(&selector).await? else {
                    return Err(anyhow::anyhow!("Element not found: {}", selector));
                };
                self.pointer_click(x, y).await?;
                Ok(format!("Clicked element: {}", selector))
            }
            ClickTarget::Point { x, y } => {
                self.pointer_click(x, y).await?;
                Ok(format!("Clicked at ({}, {})", x, y))
            }
        }
    }

    async fn type_text(&mut self, selector: Option<&str>, text: &str) -> anyhow::Result<String> {
        if let Some(selector) = selector {
            self.focus(selector).await?;
        }
        // BiDi has no `insertText`: keys are pressed one character at a time,
        // which is what a person does and what every listener sees.
        let mut actions = Vec::with_capacity(text.chars().count() * 2);
        for character in text.chars() {
            let value = character.to_string();
            actions.push(json!({ "type": "keyDown", "value": value }));
            actions.push(json!({ "type": "keyUp", "value": value }));
        }
        self.command(
            "input.performActions",
            json!({
                "context": self.context,
                "actions": [{ "type": "key", "id": "keyboard", "actions": actions }],
            }),
        )
        .await?;
        Ok(format!("Typed {} chars", text.len()))
    }

    async fn evaluate(&mut self, script: &str) -> anyhow::Result<Value> {
        self.script(script).await
    }

    async fn html(&mut self) -> anyhow::Result<String> {
        Ok(self
            .script("document.documentElement.outerHTML")
            .await?
            .as_str()
            .unwrap_or_default()
            .to_string())
    }

    async fn resize(&mut self, width: u32, height: u32, mobile: bool) -> anyhow::Result<String> {
        self.command(
            "browsingContext.setViewport",
            json!({
                "context": self.context,
                "viewport": { "width": width, "height": height },
            }),
        )
        .await?;
        // BiDi has no device emulation to switch on: saying it was applied
        // would be a lie the person would only notice in the page.
        if mobile {
            Ok(format!(
                "Viewport set to {}×{} (mobile emulation is not available over WebDriver BiDi)",
                width, height
            ))
        } else {
            Ok(format!("Viewport set to {}×{}", width, height))
        }
    }

    async fn console(&mut self, level: &str) -> Vec<ConsoleMessage> {
        self.console_log
            .lock()
            .await
            .iter()
            .filter(|m| level == "all" || m.level == level)
            .cloned()
            .collect()
    }

    async fn accessibility_snapshot(&mut self) -> anyhow::Result<String> {
        Err(unsupported(
            "browser_snapshot",
            BrowserProtocol::Bidi,
            "Usa browser_content o browser_evaluate para leer la página, o elige un navegador de la familia Chromium para el árbol de accesibilidad. / Use browser_content or browser_evaluate to read the page, or pick a Chromium-family browser for the accessibility tree.",
        ))
    }

    async fn click_ax(&mut self, _ref_id: i64) -> anyhow::Result<String> {
        Err(unsupported(
            "browser_click_ax",
            BrowserProtocol::Bidi,
            "Los refs salen de browser_snapshot, que este transporte no tiene: usa browser_click con un selector. / Refs come from browser_snapshot, which this transport lacks: use browser_click with a selector.",
        ))
    }

    async fn wait_for_navigation(&mut self) -> anyhow::Result<()> {
        // `browsingContext.load` is subscribed at launch; a navigation that
        // already finished before this call is not a wait.
        let mut events = self.events.subscribe();
        loop {
            match events.recv().await {
                Ok(event) if event.method == "browsingContext.load" => {
                    let context = event
                        .params
                        .get("context")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if context == self.context {
                        return Ok(());
                    }
                }
                Ok(_) => continue,
                Err(_) => {
                    return Err(anyhow::anyhow!(tx!(
                        "The BiDi connection closed",
                        "La conexión BiDi se cerró"
                    )))
                }
            }
        }
    }

    async fn close(&mut self) -> anyhow::Result<()> {
        // Ending the session closes the browser the driver started; the
        // driver itself is killed either way.
        let _ = self.command("browser.close", json!({})).await;
        if !self.driver_url.is_empty() && !self.session_id.is_empty() {
            let _ = reqwest::Client::new()
                .delete(format!("{}/session/{}", self.driver_url, self.session_id))
                .send()
                .await;
        }
        if let Some(mut driver) = self.driver.take() {
            let _ = driver.kill();
            let _ = driver.wait();
        }
        Ok(())
    }
}

impl Drop for BidiSession {
    fn drop(&mut self) {
        // A driver nobody is talking to is a process and a port left behind.
        if let Some(mut driver) = self.driver.take() {
            let _ = driver.kill();
            let _ = driver.wait();
        }
    }
}

/// Ask the driver a free port by letting the OS choose one, then releasing it.
/// The race is the driver's to lose: if something takes it first, its
/// `/status` never answers and the launch says which driver it was.
fn free_port() -> anyhow::Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

/// Wait for the driver to answer `/status`, which is how WebDriver says it is
/// up. A driver that dies while starting fails here instead of in a command.
async fn wait_for_driver(driver_url: &str) -> anyhow::Result<()> {
    let client = reqwest::Client::new();
    let deadline = tokio::time::Instant::now() + DRIVER_READY_TIMEOUT;
    loop {
        if tokio::time::Instant::now() > deadline {
            return Err(anyhow::anyhow!(tx!(
                "did not answer in {} s",
                "no contestó en {} s",
                DRIVER_READY_TIMEOUT.as_secs()
            )));
        }
        match client.get(format!("{driver_url}/status")).send().await {
            Ok(response) if response.status().is_success() => return Ok(()),
            _ => tokio::time::sleep(DRIVER_POLL).await,
        }
    }
}

fn browser_name_capability(id: &str) -> &'static str {
    match id {
        "edge" => "MicrosoftEdge",
        "safari" => "safari",
        // Firefox ESR and LibreWolf are Firefox underneath.
        _ => "firefox",
    }
}

fn options_key(id: &str) -> Option<&'static str> {
    match id {
        "edge" => Some("ms:edgeOptions"),
        "safari" => None,
        _ => Some("moz:firefoxOptions"),
    }
}

fn browser_options(browser: &DetectedBrowser, binary: &std::path::Path, headless: bool) -> Value {
    let mut args: Vec<Value> = Vec::new();
    if headless {
        match browser.id {
            "edge" => args.push(json!("--headless=new")),
            "safari" => {}
            _ => args.push(json!("-headless")),
        }
    }
    match browser.id {
        "safari" => json!({}),
        "edge" => json!({
            "binary": binary.to_string_lossy(),
            "args": args,
        }),
        _ => json!({
            "binary": binary.to_string_lossy(),
            "args": args,
            // Keep the browser from asking a person to update or sign in on
            // a window nobody is watching.
            "prefs": {
                "browser.shell.checkDefaultBrowser": false,
                "browser.startup.homepage_override.mstone": "ignore",
                "app.update.auto": false,
                "datareporting.policy.dataSubmissionEnabled": false,
            },
        }),
    }
}

/// A JSON string literal for embedding a selector in a script.
fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// A BiDi console entry as the line `browser_console` returns.
fn console_line(params: &Value) -> Option<ConsoleMessage> {
    let entry = params.get("text").is_some().then_some(params).or_else(|| {
        // Some drivers nest the entry; both shapes have been seen.
        params.get("entry")
    })?;
    let level = entry
        .get("level")
        .or_else(|| entry.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("log")
        .to_lowercase();
    let text = entry
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some(ConsoleMessage { level, text })
}

/// A BiDi `RemoteValue` as the JSON the model reads. Nodes become their tag
/// and text so a script answering with an element is still useful.
fn remote_value_to_json(value: &Value) -> Value {
    match value.get("type").and_then(Value::as_str) {
        Some("undefined") | Some("null") => Value::Null,
        Some("string") | Some("number") | Some("boolean") | Some("bigint") => {
            value.get("value").cloned().unwrap_or(Value::Null)
        }
        Some("array") | Some("set") => Value::Array(
            value
                .get("value")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(remote_value_to_json).collect())
                .unwrap_or_default(),
        ),
        Some("object") | Some("map") => {
            let mut object = serde_json::Map::new();
            for pair in value
                .get("value")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                let Some(pair) = pair.as_array() else {
                    continue;
                };
                let key = pair
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let item = pair.get(1).map(remote_value_to_json).unwrap_or(Value::Null);
                object.insert(key, item);
            }
            Value::Object(object)
        }
        Some("node") => value.get("value").cloned().unwrap_or(Value::Null),
        // Anything else (dates, regexes, windows) already carries a readable
        // `value`; hand it over instead of dropping the answer.
        _ => value.get("value").cloned().unwrap_or(Value::Null),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three shapes of a BiDi remote value that a script answering with a
    /// page object produces, turned into the JSON the model reads.
    #[test]
    fn remote_values_become_plain_json() {
        assert_eq!(
            remote_value_to_json(&json!({ "type": "string", "value": "hola" })),
            json!("hola")
        );
        assert_eq!(
            remote_value_to_json(&json!({ "type": "number", "value": 3 })),
            json!(3)
        );
        assert_eq!(
            remote_value_to_json(&json!({ "type": "undefined" })),
            Value::Null
        );
        assert_eq!(
            remote_value_to_json(&json!({
                "type": "array",
                "value": [
                    { "type": "string", "value": "a" },
                    { "type": "boolean", "value": true }
                ]
            })),
            json!(["a", true])
        );
        assert_eq!(
            remote_value_to_json(&json!({
                "type": "object",
                "value": [["title", { "type": "string", "value": "Hola" }]]
            })),
            json!({ "title": "Hola" })
        );
    }

    /// The console line keeps the level the browser gave and the text as it
    /// was, which is what `browser_console` filters on.
    #[test]
    fn console_entries_keep_level_and_text() {
        let line = console_line(&json!({ "level": "Error", "text": "boom" })).unwrap();
        assert_eq!(
            line,
            ConsoleMessage {
                level: "error".into(),
                text: "boom".into()
            }
        );
        // A driver that nests the entry is read too.
        let line =
            console_line(&json!({ "entry": { "type": "warn", "text": "careful" } })).unwrap();
        assert_eq!(line.level, "warn");
        assert_eq!(line.text, "careful");
    }

    /// Every browser Blazer detects has the capability name and options key
    /// its driver expects; getting one wrong is a session that never opens.
    #[test]
    fn capabilities_are_named_per_browser() {
        assert_eq!(browser_name_capability("firefox"), "firefox");
        assert_eq!(browser_name_capability("firefox-esr"), "firefox");
        assert_eq!(browser_name_capability("librewolf"), "firefox");
        assert_eq!(browser_name_capability("edge"), "MicrosoftEdge");
        assert_eq!(browser_name_capability("safari"), "safari");
        assert_eq!(options_key("edge"), Some("ms:edgeOptions"));
        assert_eq!(options_key("firefox"), Some("moz:firefoxOptions"));
        assert_eq!(options_key("safari"), None);
    }

    /// A selector is embedded as a JSON string literal, so a quote or a
    /// backslash in it cannot break out of the script.
    #[test]
    fn a_selector_is_quoted_not_interpolated_raw() {
        assert_eq!(json_string(r#"a[href="x"]"#), r#""a[href=\"x\"]""#);
        assert_eq!(json_string("it's"), r#""it's""#);
    }

    /// The one test that drives a real browser. It is `#[ignore]` because it
    /// needs a Firefox and a geckodriver installed, and it steps aside (rather
    /// than fails) on a machine without them: run it with
    /// `cargo test -p blazer-core --features browser -- --ignored real_firefox`.
    #[tokio::test]
    #[ignore = "needs a real Firefox and geckodriver on the machine"]
    async fn a_real_firefox_is_driven_over_bidi() {
        use super::super::detect_browsers;
        let Some(firefox) = detect_browsers()
            .into_iter()
            .find(|browser| browser.id == "firefox" && browser.usable())
        else {
            eprintln!("no usable Firefox on this machine: nothing to drive");
            return;
        };
        let mut session = BidiSession::launch(&firefox, Some("about:blank"), true)
            .await
            .expect("a BiDi session opens");
        assert_eq!(session.protocol(), BrowserProtocol::Bidi);

        let info = session
            .navigate(
                "data:text/html,<title>Hola</title><h1>Hola</h1><p>desde BiDi</p><button id='b'>Pulsa</button>",
            )
            .await
            .expect("the page loads");
        assert_eq!(info.title, "Hola");

        let text = session
            .evaluate("document.querySelector('h1').textContent")
            .await
            .expect("the page can be read");
        assert_eq!(text.as_str(), Some("Hola"));

        let shot = session
            .screenshot(false, None)
            .await
            .expect("the viewport can be captured");
        assert!(shot.starts_with(&[0x89, b'P', b'N', b'G']), "PNG bytes");

        // A refusal over BiDi, on a real session: the page stays open.
        let error = session
            .accessibility_snapshot()
            .await
            .expect_err("BiDi has no accessibility tree");
        assert!(error.to_string().contains("browser_snapshot"));

        session.close().await.expect("the session closes");
    }
}
