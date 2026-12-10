// Mock agent system - simulates server responses for UI testing without real backend

use crate::protocol::{AgentMessage, ToolResult};
use blazer_common::{
    ChatMessage, MessageRole, Session, ToolExecutionResult, ToolMetadata, ToolType,
};
use std::time::Duration;
use tokio::sync::mpsc;

/// Mock agent that simulates LLM responses and tool executions
#[derive(Clone)]
pub struct MockAgent {
    response_delay: Duration,
    typing_speed: Duration, // Delay between token chunks
}

impl Default for MockAgent {
    fn default() -> Self {
        Self {
            response_delay: Duration::from_millis(300),
            typing_speed: Duration::from_millis(30),
        }
    }
}

impl MockAgent {
    pub fn new() -> Self {
        Self::default()
    }

    /// Simulate creating a session
    pub fn create_session(&self, name: String, mode: String) -> Session {
        Session::new(name, mode, ".".to_string())
    }

    /// Generate mock response based on user input.
    /// Returns a channel that streams AgentMessages (same type as the real agent).
    pub fn generate_response(
        &self,
        input: &str,
        _session: &Session,
    ) -> mpsc::Receiver<AgentMessage> {
        let (tx, rx) = mpsc::channel(100);
        let input = input.to_lowercase();
        let response_delay = self.response_delay;
        let typing_speed = self.typing_speed;

        tokio::spawn(async move {
            // Simulate thinking delay
            tokio::time::sleep(response_delay).await;

            // Determine response based on input patterns
            let response = Self::get_mock_response(&input);

            // Stream thinking if present
            if let Some(thinking) = &response.thinking {
                for chunk in Self::chunk_text(thinking, 20) {
                    let _ = tx.send(AgentMessage::ThinkingChunk(chunk)).await;
                    tokio::time::sleep(typing_speed).await;
                }
            }

            // Simulate tool calls: ToolRequest → delay → ToolCompleted
            for tool_call in &response.tool_calls {
                let tool_id = uuid::Uuid::new_v4().to_string();

                let _ = tx
                    .send(AgentMessage::ToolRequest {
                        tool_id: tool_id.clone(),
                        tool_name: tool_call.tool.name().to_string(),
                        args: tool_call.args.clone(),
                        requires_approval: tool_call.requires_approval,
                        risk_warning: None,
                    })
                    .await;

                // Simulate tool execution time
                tokio::time::sleep(Duration::from_millis(600)).await;

                // Send result
                let exec_result = mock_tool_result(&tool_call.tool, &tool_call.args);
                let _ = tx
                    .send(AgentMessage::ToolCompleted {
                        tool_id,
                        result: ToolResult {
                            success: exec_result.success,
                            output: exec_result.output,
                            error: exec_result.error,
                        },
                        parent_tool_id: None,
                    })
                    .await;
            }

            // Stream the main response
            for chunk in Self::chunk_text(&response.content, 8) {
                let _ = tx.send(AgentMessage::ResponseChunk(chunk)).await;
                tokio::time::sleep(typing_speed).await;
            }

            // Send completion
            let _ = tx
                .send(AgentMessage::ResponseComplete {
                    tokens_used: response.content.len() / 4,
                    duration_ms: 1500,
                    estimated_context_tokens: 0,
                    max_context_tokens: 0,
                    compaction_trigger_tokens: 0,
                    last_input_tokens: 0,
                    last_output_tokens: 0,
                    finish_reason: Some("stop".into()),
                })
                .await;
        });

        rx
    }

    /// Get predefined mock response based on input
    fn get_mock_response(input: &str) -> MockResponse {
        // Greetings
        if input.contains("hola") || input.contains("hello") || input.contains("hi") {
            return MockResponse {
                thinking: None,
                content: "Hola! Soy Blazer, tu agente de codigo local.\n\n\
                    Puedo leer, editar y crear archivos, ejecutar comandos, buscar en tu \
                    proyecto y razonar sobre el codigo.\n\n\
                    Que necesitas?"
                    .into(),
                tool_calls: vec![],
            };
        }

        // Read file request
        if input.contains("lee")
            || input.contains("leer")
            || input.contains("read")
            || input.contains("muestra")
        {
            let path = Self::extract_path(input).unwrap_or("src/main.rs".into());
            return MockResponse {
                thinking: Some(format!(
                    "Voy a leer {} para entender el contenido antes de responder.",
                    path
                )),
                content: format!("Leyendo `{}`...", path),
                tool_calls: vec![MockToolCall {
                    tool: ToolType::ReadFile,
                    args: serde_json::json!({"path": path}),
                    requires_approval: false,
                }],
            };
        }

        // Edit file request
        if input.contains("edita")
            || input.contains("edit")
            || input.contains("modifica")
            || input.contains("cambia")
        {
            let path = Self::extract_path(input).unwrap_or("src/main.rs".into());
            return MockResponse {
                thinking: Some(format!(
                    "El usuario quiere editar {}. Voy a proponer los cambios y usar edit_file.",
                    path
                )),
                content: format!(
                    "He analizado `{}` y propongo estos cambios:\n\n\
                    - Añadir `use anyhow::Result;`\n\
                    - Cambiar `fn main()` por `fn main() -> Result<()>`\n\
                    - Añadir `Ok(())` al final\n\n\
                    Aplico los cambios...",
                    path
                ),
                tool_calls: vec![MockToolCall {
                    tool: ToolType::EditFile,
                    args: serde_json::json!({
                        "path": path,
                        "edits": [
                            { "start_line": 1, "end_line": 1, "new_content": "use std::env;\nuse anyhow::Result;\n" },
                            { "start_line": 3, "end_line": 3, "new_content": "fn main() -> Result<()> {\n" },
                            { "start_line": 4, "end_line": 4, "new_content": "    println!(\"Hello World\");\n    Ok(())\n" }
                        ]
                    }),
                    requires_approval: true,
                }],
            };
        }

        // Write/create file
        if input.contains("crea")
            || input.contains("escribe")
            || input.contains("write")
            || input.contains("create")
        {
            return MockResponse {
                thinking: Some("El usuario quiere crear un archivo. Usare write_file con el contenido adecuado.".into()),
                content: "Creando el archivo...".into(),
                tool_calls: vec![MockToolCall {
                    tool: ToolType::WriteFile,
                    args: serde_json::json!({"path": "src/new_file.rs", "content": "pub fn new_function() {\n    todo!()\n}\n"}),
                    requires_approval: true,
                }],
            };
        }

        // Search request
        if input.contains("busca")
            || input.contains("search")
            || input.contains("encuentra")
            || input.contains("find")
        {
            let pattern = Self::extract_quoted(input).unwrap_or("TODO".into());
            return MockResponse {
                thinking: Some(format!(
                    "Buscare '{}' en el proyecto usando ripgrep.",
                    pattern
                )),
                content: format!(
                    "He buscado `{}` en el proyecto. Resultados:\n\n\
                    ```\n\
                    src/main.rs:42:    // TODO: implement this\n\
                    src/lib.rs:15:     // TODO: add tests\n\
                    src/utils.rs:8:    // TODO: optimize\n\
                    ```\n\n\
                    Encontre 3 coincidencias. Quieres que trabaje en alguna?",
                    pattern
                ),
                tool_calls: vec![MockToolCall {
                    tool: ToolType::Search,
                    args: serde_json::json!({"pattern": pattern}),
                    requires_approval: false,
                }],
            };
        }

        // Run command
        if input.contains("ejecuta")
            || input.contains("run")
            || input.contains("cargo")
            || input.contains("npm")
        {
            return MockResponse {
                thinking: Some(
                    "El usuario quiere ejecutar un comando. Necesito aprobacion antes de ejecutar."
                        .into(),
                ),
                content: "Ejecutando...".into(),
                tool_calls: vec![MockToolCall {
                    tool: ToolType::Bash,
                    args: serde_json::json!({"command": "cargo build"}),
                    requires_approval: true,
                }],
            };
        }

        // Git operations
        if input.contains("git") || input.contains("commit") || input.contains("status") {
            return MockResponse {
                thinking: Some("El usuario quiere ver el estado de git.".into()),
                content: "Estado del repositorio:\n\n\
                    ```\n\
                    On branch main\n\
                    Changes not staged for commit:\n\
                      modified:   src/main.rs\n\
                      modified:   src/lib.rs\n\n\
                    Untracked files:\n\
                      src/new_feature.rs\n\
                    ```\n\n\
                    Tienes 2 archivos modificados y 1 nuevo. Quieres hacer commit?"
                    .into(),
                tool_calls: vec![MockToolCall {
                    tool: ToolType::Git,
                    args: serde_json::json!({"subcommand": "status"}),
                    requires_approval: false,
                }],
            };
        }

        // Help / commands
        if input.contains("help") || input.contains("ayuda") || input.contains("comando") {
            return MockResponse {
                thinking: None,
                content: "Comandos:\n\n\
                    /mode plan|auto|question  — cambiar modo de aprobacion\n\
                    /clear                    — limpiar historial\n\
                    /thinking                 — toggle bloque de razonamiento\n\
                    /help                     — este mensaje\n\n\
                    Menciones: @archivo para incluir un archivo en contexto\n\n\
                    Atajos:\n\
                    Ctrl+C x2  — salir\n\
                    Esc        — cerrar modal / cancelar\n\
                    1/2/3      — aprobar / sesion / denegar tool"
                    .into(),
                tool_calls: vec![],
            };
        }

        // Example/demo
        if input.contains("example") || input.contains("ejemplo") || input.contains("demo") {
            return MockResponse {
                thinking: Some("Voy a mostrar un ejemplo completo de como funciono.".into()),
                content: "Aqui tienes un ejemplo de como puedo ayudarte:\n\n\
                    1. **Leer codigo**: \"Lee src/main.rs\"\n\
                    2. **Buscar**: \"Busca funciones async\"\n\
                    3. **Modificar**: \"Agrega logging a esta funcion\"\n\
                    4. **Ejecutar**: \"Corre los tests\"\n\n\
                    Probemos algo! Que quieres hacer?"
                    .into(),
                tool_calls: vec![],
            };
        }

        // Default response
        MockResponse {
            thinking: Some("Analizando la solicitud...".into()),
            content: format!("Modo mockup — sin LLM conectado.\n\n\
                Para conectar un modelo real, configura BLAZER_LLM_URL y BLAZER_MODEL en el entorno.\n\n\
                Tu mensaje: \"{}\"",
                input.chars().take(80).collect::<String>()),
            tool_calls: vec![],
        }
    }

    /// Split text into chunks for streaming simulation.
    /// Processes line-by-line to preserve newlines in the output.
    fn chunk_text(text: &str, chunk_size: usize) -> Vec<String> {
        let mut chunks = Vec::new();
        let source_lines: Vec<&str> = text.split('\n').collect();

        for (line_idx, line) in source_lines.iter().enumerate() {
            let words: Vec<&str> = line.split_whitespace().collect();
            if words.is_empty() {
                // Blank line — emit as a newline token
                chunks.push("\n".to_string());
                continue;
            }

            let mut current_chunk = String::new();
            let mut word_count = 0;

            for word in &words {
                if word_count >= chunk_size && !current_chunk.is_empty() {
                    chunks.push(current_chunk.clone() + " ");
                    current_chunk.clear();
                    word_count = 0;
                }
                if !current_chunk.is_empty() {
                    current_chunk.push(' ');
                }
                current_chunk.push_str(word);
                word_count += 1;
            }

            if !current_chunk.is_empty() {
                // Append newline unless this is the very last line of non-newline-terminated text
                if line_idx < source_lines.len() - 1 {
                    current_chunk.push('\n');
                }
                chunks.push(current_chunk);
            }
        }

        chunks
    }

    /// Extract file path from input (simple heuristic)
    fn extract_path(input: &str) -> Option<String> {
        // Look for common path patterns
        for word in input.split_whitespace() {
            if word.contains('/') || word.contains('.') && !word.starts_with('.') {
                let clean = word.trim_matches(|c| c == '"' || c == '\'' || c == '`');
                if clean.contains('.') || clean.contains('/') {
                    return Some(clean.to_string());
                }
            }
        }
        None
    }

    /// Extract quoted text from input
    fn extract_quoted(input: &str) -> Option<String> {
        // Try to find quoted text
        if let Some(start) = input.find('"') {
            if let Some(end) = input[start + 1..].find('"') {
                return Some(input[start + 1..start + 1 + end].to_string());
            }
        }
        if let Some(start) = input.find('\'') {
            if let Some(end) = input[start + 1..].find('\'') {
                return Some(input[start + 1..start + 1 + end].to_string());
            }
        }
        // Fall back to last word
        input.split_whitespace().last().map(|s| s.to_string())
    }
}

/// Internal mock response structure
struct MockResponse {
    thinking: Option<String>,
    content: String,
    tool_calls: Vec<MockToolCall>,
}

/// Internal mock tool call
struct MockToolCall {
    tool: ToolType,
    args: serde_json::Value,
    requires_approval: bool,
}

/// Simulated tool execution results
pub fn mock_tool_result(tool: &ToolType, args: &serde_json::Value) -> ToolExecutionResult {
    match tool {
        ToolType::ReadFile => {
            let path = args["path"].as_str().unwrap_or("unknown");
            ToolExecutionResult {
                success: true,
                output: format!(
                    "// File: {}\n\
                    // This is simulated content\n\n\
                    fn example() {{\n    \
                        println!(\"Mock file content\");\n\
                    }}\n",
                    path
                ),
                error: None,
                metadata: ToolMetadata {
                    duration_ms: 45,
                    bytes_read: Some(150),
                    bytes_written: None,
                    files_affected: vec![path.to_string()],
                },
            }
        }
        ToolType::EditFile => {
            let path = args["path"].as_str().unwrap_or("unknown");
            ToolExecutionResult {
                success: true,
                output: format!(
                    "use std::env;\nuse anyhow::Result;\n\nfn main() -> Result<()> {{\n    println!(\"Hello World\");\n    Ok(())\n}}\n"
                ),
                error: None,
                metadata: ToolMetadata {
                    duration_ms: 67,
                    bytes_read: Some(80),
                    bytes_written: Some(120),
                    files_affected: vec![path.to_string()],
                },
            }
        }
        ToolType::WriteFile => {
            let path = args["path"].as_str().unwrap_or("unknown");
            ToolExecutionResult {
                success: true,
                output: format!("File written: {}", path),
                error: None,
                metadata: ToolMetadata {
                    duration_ms: 23,
                    bytes_read: None,
                    bytes_written: Some(args["content"].as_str().map(|s| s.len()).unwrap_or(0)),
                    files_affected: vec![path.to_string()],
                },
            }
        }
        ToolType::Search => {
            let pattern = args["pattern"].as_str().unwrap_or("*");
            ToolExecutionResult {
                success: true,
                output: format!(
                    "Found 3 matches for '{}':\n\
                    src/main.rs:10: {}\n\
                    src/lib.rs:25: {}\n\
                    tests/test.rs:5: {}",
                    pattern, pattern, pattern, pattern
                ),
                error: None,
                metadata: ToolMetadata {
                    duration_ms: 120,
                    bytes_read: Some(50000),
                    bytes_written: None,
                    files_affected: vec![],
                },
            }
        }
        ToolType::Bash => {
            let cmd = args["command"].as_str().unwrap_or("echo 'mock'");
            ToolExecutionResult {
                success: true,
                output: format!("$ {}\n[Mock output]\nCommand completed successfully.", cmd),
                error: None,
                metadata: ToolMetadata {
                    duration_ms: 500,
                    bytes_read: None,
                    bytes_written: None,
                    files_affected: vec![],
                },
            }
        }
        ToolType::Git => {
            let subcmd = args["subcommand"].as_str().unwrap_or("status");
            ToolExecutionResult {
                success: true,
                output: match subcmd {
                    "status" => {
                        "On branch main\nYour branch is up to date.\n\nnothing to commit".into()
                    }
                    "log" => "abc1234 Initial commit (HEAD -> main)\ndef5678 Add feature".into(),
                    "diff" => "No changes detected.".into(),
                    _ => format!("git {} completed", subcmd),
                },
                error: None,
                metadata: ToolMetadata {
                    duration_ms: 80,
                    bytes_read: None,
                    bytes_written: None,
                    files_affected: vec![],
                },
            }
        }
        _ => ToolExecutionResult {
            success: false,
            output: String::new(),
            error: Some(format!("Tool {:?} not implemented in mock", tool)),
            metadata: ToolMetadata {
                duration_ms: 0,
                bytes_read: None,
                bytes_written: None,
                files_affected: vec![],
            },
        },
    }
}

/// Convert ChatMessage list to displayable format
pub fn format_messages_for_display(messages: &[ChatMessage]) -> Vec<DisplayMessage> {
    messages
        .iter()
        .map(|msg| DisplayMessage {
            role: match msg.role {
                MessageRole::User => "You".into(),
                MessageRole::Assistant => "Blazer".into(),
                MessageRole::System => "System".into(),
            },
            content: msg.content.clone(),
            thinking: msg.thinking.clone(),
            tools: msg
                .tools
                .iter()
                .map(|t| DisplayTool {
                    name: t.tool_name.clone(),
                    icon: ToolType::from_name(&t.tool_name)
                        .map(|tt| tt.icon().to_string())
                        .unwrap_or_else(|| "⚙".to_string()),
                    status: format!("{:?}", t.status),
                    result_preview: t
                        .result
                        .as_ref()
                        .map(|r| r.output.chars().take(100).collect()),
                })
                .collect(),
            timestamp: msg.timestamp.format("%H:%M").to_string(),
        })
        .collect()
}

/// Simplified message for display
pub struct DisplayMessage {
    pub role: String,
    pub content: String,
    pub thinking: Option<String>,
    pub tools: Vec<DisplayTool>,
    pub timestamp: String,
}

/// Simplified tool display
pub struct DisplayTool {
    pub name: String,
    pub icon: String,
    pub status: String,
    pub result_preview: Option<String>,
}
