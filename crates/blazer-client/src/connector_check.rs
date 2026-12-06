//! `blazer connector check <url|command>`: connect to a connector and say in
//! plain words what is wrong with it.
//!
//! Design: `design-notes/diseno/2026-12-01-conectores-api-estable.md`, §5,
//! lote 6, task 5. The point is not to score a connector but to answer one
//! question a person has while writing one: *is this ready?* So it checks the
//! things the contract asks for — a handshake, a card that can be read, tools
//! whose schema a model can use, annotations where they matter — and names
//! what has to be fixed.
//!
//! The report is built from facts, not printed as it goes, so what it says can
//! be tested without a server; `run` is the thin part that connects.

use std::time::Duration;

use anyhow::Result;
use blazer_mcp::card::ConnectorCard;
use blazer_mcp::types::McpTool;
use blazer_mcp::{McpClient, McpServerConfig};

use crate::cli::Paint;

/// Which language the report is written in. The rest of the command line is
/// Spanish; the checker speaks both, because the contract is published in both
/// and the person reading it may be neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Es,
    En,
}

impl Lang {
    /// `BLAZER_LANG=en` or `--lang en`; Spanish when nobody said.
    pub fn from_env() -> Self {
        match std::env::var("BLAZER_LANG").unwrap_or_default().to_lowercase() {
            value if value.starts_with("en") => Lang::En,
            _ => Lang::Es,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.to_lowercase().as_str() {
            "es" | "español" | "spanish" => Some(Lang::Es),
            "en" | "inglés" | "english" => Some(Lang::En),
            _ => None,
        }
    }

    fn pick(self, es: &'static str, en: &'static str) -> &'static str {
        match self {
            Lang::Es => es,
            Lang::En => en,
        }
    }
}

/// How a check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// As the contract asks.
    Good,
    /// Not what the contract asks, and worth fixing before anyone relies on
    /// this connector.
    Problem,
    /// Nothing to fix: a server may have no card, no instructions and no
    /// annotations and still be a perfectly good generic connector.
    Note,
}

/// One line of the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub verdict: Verdict,
    /// What was checked, in the report's language.
    pub what: String,
    /// What was found, in the report's language.
    pub detail: String,
}

impl Finding {
    fn new(
        lang: Lang,
        verdict: Verdict,
        what: (&'static str, &'static str),
        detail: String,
    ) -> Self {
        Self {
            verdict,
            what: lang.pick(what.0, what.1).to_string(),
            detail,
        }
    }
}

/// Everything the checker found, ready to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub lang: Lang,
    pub target: String,
    pub transport: String,
    pub findings: Vec<Finding>,
}

impl Report {
    pub fn problems(&self) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.verdict == Verdict::Problem)
            .count()
    }

    /// The report, one line per thing checked, and a last line that says
    /// whether a person can rely on this connector.
    pub fn render(&self, paint: &Paint) -> String {
        let mut out = String::new();
        let title = self.lang.pick("Comprobación de conector", "Connector check");
        out.push_str(&format!("{}\n", paint.brand(title)));
        out.push_str(&format!(
            "  {:<10} {}\n",
            paint.dim(self.lang.pick("destino", "target")),
            self.target
        ));
        out.push_str(&format!(
            "  {:<10} {}\n\n",
            paint.dim(self.lang.pick("transporte", "transport")),
            self.transport
        ));
        for finding in &self.findings {
            let mark = match finding.verdict {
                Verdict::Good => paint.good("✓"),
                Verdict::Problem => paint.warn("✗"),
                Verdict::Note => paint.dim("·"),
            };
            out.push_str(&format!(
                "{} {:<22} {}\n",
                mark,
                paint.dim(&finding.what),
                finding.detail
            ));
        }
        out.push('\n');
        let problems = self.problems();
        if problems == 0 {
            out.push_str(&format!(
                "{}\n",
                paint.good(self.lang.pick(
                    "Todo lo que pide el contrato está aquí.",
                    "Everything the contract asks for is here.",
                ))
            ));
        } else {
            out.push_str(&format!(
                "{}\n",
                paint.warn(&match self.lang {
                    Lang::Es => format!(
                        "{problems} cosa{} que arreglar antes de fiarse de este conector.",
                        if problems == 1 { "" } else { "s" }
                    ),
                    Lang::En => format!(
                        "{problems} thing{} to fix before anyone relies on this connector.",
                        if problems == 1 { "" } else { "s" }
                    ),
                })
            ));
        }
        out
    }
}

/// The facts a report is built from, gathered from one connection.
pub struct Found {
    pub server: Option<(String, String)>,
    pub card: Option<ConnectorCard>,
    pub has_instructions: bool,
    pub instruction_chars: usize,
    pub tools: Vec<McpTool>,
    pub handshake: Duration,
}

/// Build the report. Every check the contract names lives here, so the words
/// and the verdicts can be tested without a server.
pub fn report(lang: Lang, target: &str, transport: &str, found: Found) -> Report {
    let mut findings = Vec::new();

    // 1. The handshake: it answered, in how long, and it said what it is.
    let handshake_ms = found.handshake.as_millis();
    let server = match &found.server {
        Some((name, version)) => format!("{name} {version}, {handshake_ms} ms"),
        None => format!("{handshake_ms} ms"),
    };
    findings.push(Finding::new(
        lang,
        Verdict::Good,
        ("saludo", "handshake"),
        server,
    ));

    // 2. The card. Optional, and a broken one is a thing to fix — the
    // connector keeps working, without what the card promised.
    match &found.card {
        None => findings.push(Finding::new(
            lang,
            Verdict::Note,
            ("ficha", "card"),
            lang
                .pick(
                    "no trae: es un conector genérico, y así se comporta (pide permiso para todo lo que no sea readOnlyHint y envuelve sus respuestas)",
                    "none: a generic connector, which is how it behaves (it asks about everything that is not readOnlyHint and wraps its answers)",
                )
                .to_string(),
        )),
        Some(card) => {
            let name = card
                .display_name(match lang {
                    Lang::Es => "es",
                    Lang::En => "en",
                }, target);
            let version = card.version.clone().unwrap_or_else(|| "?".to_string());
            let id = card.id.clone().unwrap_or_else(|| "?".to_string());
            let mut detail = format!(
                "{name} {version} ({id}), {}, {}",
                lang.pick("alcance", "scope"),
                match card.scope {
                    blazer_mcp::card::ConnectorScope::Server => "server",
                    blazer_mcp::card::ConnectorScope::Local => "local",
                    blazer_mcp::card::ConnectorScope::Any => "any",
                }
            );
            if !card.always_ask.is_empty() {
                detail.push_str(&format!(
                    "\n  {}: {}",
                    lang.pick("pide permiso siempre", "asks every time"),
                    card.always_ask.join(", ")
                ));
            }
            if let Some(untrusted) = &card.untrusted_output {
                if !untrusted.is_empty() {
                    detail.push_str(&format!(
                        "\n  {}: {}",
                        lang.pick("respuestas envueltas", "answers wrapped"),
                        untrusted.join(", ")
                    ));
                }
            }
            // The line says what the card is; what it could not say is one
            // problem of its own, so nothing is counted twice.
            findings.push(Finding::new(
                lang,
                Verdict::Good,
                ("ficha", "card"),
                detail,
            ));
            for warning in &card.warnings {
                findings.push(Finding::new(
                    lang,
                    Verdict::Problem,
                    ("ficha", "card"),
                    warning.clone(),
                ));
            }
        }
    }

    // 3. The guide for the model. Recommended, never required.
    findings.push(if found.has_instructions {
        Finding::new(
            lang,
            Verdict::Good,
            ("instrucciones", "instructions"),
            format!(
                "{} {}",
                found.instruction_chars,
                lang.pick("caracteres", "characters")
            ),
        )
    } else {
        Finding::new(
            lang,
            Verdict::Note,
            ("instrucciones", "instructions"),
            lang
                .pick(
                    "no trae: el modelo no tendrá guía de este conector",
                    "none: the model gets no guide from this connector",
                )
                .to_string(),
        )
    });

    // 4. The tools: a model can only use a schema that is an object with a
    // type, and the annotations are what a decision reads.
    findings.push(Finding::new(
        lang,
        if found.tools.is_empty() {
            Verdict::Problem
        } else {
            Verdict::Good
        },
        ("herramientas", "tools"),
        format!("{}", found.tools.len()),
    ));
    for tool in &found.tools {
        let hints = tool.annotations.unwrap_or_default();
        let mut claims = Vec::new();
        if hints.read_only_hint == Some(true) {
            claims.push(lang.pick("solo lee", "only reads"));
        }
        if hints.destructive_hint == Some(true) {
            claims.push(lang.pick("puede cambiar algo", "may change something"));
        }
        if hints.open_world_hint == Some(true) {
            claims.push(lang.pick("habla con el exterior", "reaches outside"));
        }
        let description = tool
            .description
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let mut detail = tool.name.clone();
        if let Some(description) = description {
            detail.push_str(&format!(" — {description}"));
        }
        if claims.is_empty() {
            detail.push_str(&format!(
                " ({})",
                lang.pick("sin anotaciones", "no annotations")
            ));
        } else {
            detail.push_str(&format!(" ({})", claims.join(", ")));
        }
        findings.push(Finding::new(lang, Verdict::Good, ("", ""), detail));

        // A schema the model can use: an object with a type, and required
        // arguments that exist.
        let problems = schema_problems(&tool.input_schema);
        if !problems.is_empty() {
            findings.push(Finding::new(
                lang,
                Verdict::Problem,
                ("", ""),
                format!(
                    "{} {}",
                    lang.pick(
                        "el esquema no sirve tal cual:",
                        "the schema is not usable as it is:"
                    ),
                    problems.join("; ")
                ),
            ));
        }
        if description.is_none() {
            findings.push(Finding::new(
                lang,
                Verdict::Note,
                ("", ""),
                format!(
                    "'{}' {}",
                    tool.name,
                    lang.pick("no trae descripción", "carries no description")
                ),
            ));
        }
    }

    // 5. Time. A connector that takes forever in the handshake is a connector
    // that will make every conversation wait.
    findings.push(Finding::new(
        lang,
        if handshake_ms > 5_000 {
            Verdict::Problem
        } else if handshake_ms > 2_000 {
            Verdict::Note
        } else {
            Verdict::Good
        },
        ("tiempo", "time"),
        format!(
            "{handshake_ms} ms {}",
            lang.pick("de saludo", "to shake hands")
        ),
    ));

    Report {
        lang,
        target: target.to_string(),
        transport: transport.to_string(),
        findings,
    }
}

/// What is wrong with a tool's `inputSchema`, in English words only — these go
/// into a report as details, and the checker names the tool on the line above.
/// An empty list is a schema a model can use.
fn schema_problems(schema: &serde_json::Value) -> Vec<String> {
    let Some(object) = schema.as_object() else {
        return vec!["it is not a JSON object".to_string()];
    };
    let mut problems = Vec::new();
    match object.get("type") {
        Some(serde_json::Value::String(kind)) if kind == "object" => {}
        Some(serde_json::Value::String(kind)) => {
            problems.push(format!("its type is '{kind}', not 'object'"));
        }
        _ => problems.push("it has no 'type'".to_string()),
    }
    if let Some(required) = object.get("required") {
        let required = required.as_array();
        if required.is_none() {
            problems.push("'required' is not a list".to_string());
        }
        if let Some(required) = required {
            let properties = object.get("properties").and_then(|p| p.as_object());
            for name in required.iter().filter_map(|name| name.as_str()) {
                let declared = properties.is_some_and(|props| props.contains_key(name));
                if !declared {
                    problems.push(format!(
                        "'required' names '{name}', which is not in 'properties'"
                    ));
                }
            }
        }
    }
    problems
}

/// What kind of thing the argument names: a URL is a remote connector, a
/// command line is a local one.
pub fn transport_of(target: &str) -> &'static str {
    let lowered = target.trim().to_lowercase();
    if lowered.starts_with("http://") || lowered.starts_with("https://") {
        "http"
    } else {
        "stdio"
    }
}

/// The config a target turns into. A URL is a remote server; anything else is
/// a command, split on whitespace, which is enough for `python3 hello.py`.
pub fn config_for(name: &str, target: &str) -> McpServerConfig {
    let transport = transport_of(target);
    let trimmed = target.trim();
    let (command, args) = if transport == "http" {
        (None, Vec::new())
    } else {
        let mut words = trimmed.split_whitespace();
        let command = words.next().map(str::to_string);
        (command, words.map(str::to_string).collect())
    };
    McpServerConfig {
        name: name.to_string(),
        server_type: if transport == "http" { "http" } else { "stdio" }.to_string(),
        url: (transport == "http").then(|| trimmed.to_string()),
        command,
        args,
        env: Default::default(),
        headers: Default::default(),
        bearer_token_env: None,
        tool_timeout_secs: Some(60),
        trust_read_only_hints: false,
        // The checker reads what a server says before anyone logs in; a
        // server that needs a login reports that as its own finding.
        oauth: None,
    }
}

/// Connect to `target`, gather the facts and build the report. The only part
/// that needs a server.
pub async fn check(lang: Lang, target: &str) -> Result<Report> {
    let transport = transport_of(target);
    let config = config_for("connector-check", target);
    let started = std::time::Instant::now();
    let client = if transport == "http" {
        McpClient::connect_http(&config).await
    } else {
        McpClient::connect_stdio(&config).await
    };
    let handshake = started.elapsed();
    let client = client?;
    let instructions = client
        .instructions
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    Ok(report(
        lang,
        target,
        transport,
        Found {
            server: client
                .server_info
                .as_ref()
                .map(|info| (info.name.clone(), info.version.clone())),
            card: client.card.clone(),
            has_instructions: instructions.is_some(),
            instruction_chars: instructions.map(|text| text.chars().count()).unwrap_or(0),
            tools: client.tools.clone(),
            handshake,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_mcp::card::Bilingual;
    use serde_json::json;

    fn whole_card() -> ConnectorCard {
        ConnectorCard {
            api: 1,
            id: Some("dev.blazer.hello".to_string()),
            version: Some("0.1.0".to_string()),
            name: Bilingual {
                es: Some("Hola".to_string()),
                en: Some("Hello".to_string()),
            },
            description: Bilingual::default(),
            always_ask: vec!["note".to_string()],
            untrusted_output: Some(Vec::new()),
            scope: blazer_mcp::card::ConnectorScope::Local,
            repository: None,
            warnings: Vec::new(),
        }
    }

    fn tool(name: &str, schema: serde_json::Value, read_only: bool) -> McpTool {
        McpTool {
            name: name.to_string(),
            description: Some(format!("{name} does its thing")),
            input_schema: schema,
            annotations: Some(blazer_mcp::types::ToolAnnotations {
                read_only_hint: Some(read_only),
                destructive_hint: None,
                open_world_hint: None,
            }),
        }
    }

    fn example_like() -> Found {
        Found {
            server: Some(("connector-hello".to_string(), "0.1.0".to_string())),
            card: Some(whole_card()),
            has_instructions: true,
            instruction_chars: 120,
            tools: vec![
                tool("hello", json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}), true),
                tool("note", json!({"type": "object"}), false),
            ],
            handshake: Duration::from_millis(96),
        }
    }

    // Design of 01-12, lote 6 task 5: against the example, everything is fine
    // and the checker says so, in both languages.
    #[test]
    fn a_connector_like_the_example_has_nothing_to_fix() {
        for lang in [Lang::Es, Lang::En] {
            let report = report(lang, "python3 hello.py", "stdio", example_like());
            assert_eq!(report.problems(), 0, "{}", report.render(&Paint::new()));
            let text = report.render(&Paint::new());
            assert!(text.contains("connector-hello 0.1.0"), "{text}");
            let name = match lang {
                Lang::Es => "Hola 0.1.0 (dev.blazer.hello)",
                Lang::En => "Hello 0.1.0 (dev.blazer.hello)",
            };
            assert!(text.contains(name), "{text}");
            assert!(text.contains("note"), "{text}");
            assert!(text.contains("96 ms"), "{text}");
            let verdict = match lang {
                Lang::Es => "Todo lo que pide el contrato",
                Lang::En => "Everything the contract asks for",
            };
            assert!(text.contains(verdict), "{text}");
        }
    }

    // And against one broken on purpose, it names what has to be fixed
    // instead of saying "no".
    #[test]
    fn a_broken_connector_is_told_what_to_fix_in_both_languages() {
        let mut broken = example_like();
        broken.card = Some(ConnectorCard {
            warnings: vec!["the card's 'id' is 'mail', which is not a fixed reverse-domain id like dev.example.mail".to_string()],
            ..whole_card()
        });
        broken.tools = vec![
            // A schema without a type, and a required argument that does not
            // exist: neither can be used by a model.
            McpTool {
                name: "roto".to_string(),
                description: None,
                input_schema: json!({"required": ["loquesea"]}),
                annotations: None,
            },
        ];
        broken.server = None;
        broken.has_instructions = false;
        let report = report(Lang::Es, "roto", "stdio", broken);
        assert_eq!(report.problems(), 2, "{}", report.render(&Paint::new()));
        let text = report.render(&Paint::new());
        assert!(text.contains("2 cosas que arreglar"), "{text}");
        assert!(text.contains("'id' is 'mail'"), "{text}");
        assert!(text.contains("no sirve tal cual"), "{text}");
        assert!(text.contains("no 'type'"), "{text}");
        assert!(text.contains("'required' names 'loquesea'"), "{text}");
        assert!(text.contains("sin anotaciones"), "{text}");
        // The handshake had no server info: still reported, not an error.
        assert!(text.contains("ms"), "{text}");
    }

    #[test]
    fn a_server_with_no_card_is_a_note_and_not_a_problem() {
        let mut plain = example_like();
        plain.card = None;
        plain.tools = vec![tool("echo", json!({"type": "object"}), false)];
        let report = report(Lang::En, "sh -c …", "stdio", plain);
        assert_eq!(report.problems(), 0);
        let text = report.render(&Paint::new());
        assert!(text.contains("generic connector"), "{text}");
    }

    #[test]
    fn a_target_that_is_a_url_is_remote_and_anything_else_is_a_command() {
        assert_eq!(transport_of("http://127.0.0.1:8080/mcp"), "http");
        assert_eq!(transport_of(" https://mcp.example.com/mcp "), "http");
        assert_eq!(transport_of("python3 hello.py"), "stdio");
        let config = config_for("x", "python3 examples/hello.py");
        assert_eq!(config.server_type, "stdio");
        assert_eq!(config.command.as_deref(), Some("python3"));
        assert_eq!(config.args, vec!["examples/hello.py".to_string()]);
        let remote = config_for("x", "http://127.0.0.1:8080/mcp");
        assert_eq!(remote.server_type, "http");
        assert_eq!(remote.command, None);
        assert_eq!(remote.url.as_deref(), Some("http://127.0.0.1:8080/mcp"));
    }

    #[test]
    fn the_language_can_be_asked_for() {
        assert_eq!(Lang::parse("en"), Some(Lang::En));
        assert_eq!(Lang::parse("ES"), Some(Lang::Es));
        assert_eq!(Lang::parse("fr"), None);
    }

    /// A connector written in `sh`, answering just enough of the protocol, so
    /// the checker is driven against a real process. `card`, when it is not
    /// empty, goes into the handshake as the `_meta` block; `tools` is the
    /// `tools/list` answer.
    #[cfg(unix)]
    fn stand_in(card: &str, tools: &str) -> String {
        format!(
            r#"
answer() {{ printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$1" "$2"; }}
while read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":([0-9]+).*/\1/p')
  case "$line" in
    *'"initialize"'*) answer "$id" '{{"protocolVersion":"2025-06-18","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"stand-in","version":"1"}}{card}}}' ;;
    *'tools/list'*) answer "$id" '{{"tools":{tools}}}' ;;
    *'"ping"'*) answer "$id" '{{}}' ;;
  esac
done
"#
        )
    }

    /// Write a script somewhere and answer with the target that runs it.
    #[cfg(unix)]
    fn script(name: &str, body: &str) -> String {
        let path = blazer_common::machine_guard::unique_temp_path(&format!("connector-check-{name}"))
            .with_extension("sh");
        std::fs::write(&path, body).expect("the stand-in is written");
        format!("sh {}", path.display())
    }

    // Design of 01-12, lote 6 task 5: against a well-formed connector, the
    // check passes and says nothing has to be fixed.
    // Unix only: the stand-in connector above is an `sh` script (`printf`,
    // `sed`, `while read`). Windows has no `sh` to run it with, and the checker
    // itself only splits the command line, which is why the check is exercised
    // here rather than there (lote 130). The `python3` example below skips
    // itself when the interpreter is not there.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_well_formed_connector_passes_the_check() {
        let card = r#","_meta":{"dev.blazer/connector":{"api":1,"id":"dev.example.hello","version":"0.1.0","name":{"es":"Hola","en":"Hello"},"description":{"es":"Saluda.","en":"Greets."},"always_ask":["note"],"untrusted_output":[],"scope":"local","repository":"example/connector-hello"}}"#;
        let tools = r#"[{"name":"hello","description":"Greets","inputSchema":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]},"annotations":{"readOnlyHint":true}},{"name":"note","description":"Keeps a line","inputSchema":{"type":"object","properties":{"line":{"type":"string"}}},"annotations":{"destructiveHint":true}}]"#;
        let target = script("good", &stand_in(card, tools));
        let report = check(Lang::Es, &target).await.expect("it answers");
        assert_eq!(
            report.problems(),
            0,
            "{}",
            report.render(&Paint::new())
        );
        let text = report.render(&Paint::new());
        assert!(text.contains("Hola 0.1.0 (dev.example.hello)"), "{text}");
        assert!(text.contains("hello"), "{text}");
        let _ = std::fs::remove_file(target.trim_start_matches("sh "));
    }

    // And against one broken on purpose, it says what to fix and does not pass.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_broken_connector_is_named_and_does_not_pass() {
        // A card with an id that is not reverse-domain, and a tool whose schema
        // has no type: two things a person has to fix before relying on it.
        let card = r#","_meta":{"dev.blazer/connector":{"api":1,"id":"not-an-id","name":{"es":"Roto","en":"Broken"}}}"#;
        let tools = r#"[{"name":"roto","description":"Does something","inputSchema":{"required":["loquesea"]}}]"#;
        let target = script("broken", &stand_in(card, tools));
        let report = check(Lang::En, &target).await.expect("it answers");
        assert!(
            report.problems() >= 2,
            "{}",
            report.render(&Paint::new())
        );
        let text = report.render(&Paint::new());
        assert!(text.contains("not a fixed reverse-domain id"), "{text}");
        assert!(text.contains("no 'type'"), "{text}");
        assert!(text.contains("to fix before anyone relies"), "{text}");
        let _ = std::fs::remove_file(target.trim_start_matches("sh "));
    }

    // The example this batch ships, the way a person's first connector looks.
    // It lives in `examples/`, and when this branch is checked on its own it
    // may not be there: then the test says so instead of passing quietly.
    #[tokio::test]
    async fn the_example_connector_passes_the_check_when_it_is_here() {
        let example = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/connector-hello/python/hello.py");
        let python = std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success());
        if !example.exists() || !python {
            eprintln!(
                "the example connector or python3 is not here; the example is not checked"
            );
            return;
        }
        let report = check(Lang::Es, &format!("python3 {}", example.display()))
            .await
            .expect("the example answers");
        assert_eq!(report.problems(), 0, "{}", report.render(&Paint::new()));
        assert!(report.render(&Paint::new()).contains("dev.blazer.hello"));
    }
}