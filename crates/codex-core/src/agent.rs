use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::protocol::{HostMessage, AgentMessage};
use crate::tools::{ToolExecutor, ToolExecution};
use crate::compaction::{CompactionConfig, estimate_tokens};

/// Core agent that manages conversation state and tool execution
pub struct Agent {
    state: AgentState,
    tool_executor: ToolExecutor,
    event_tx: mpsc::Sender<AgentMessage>,
    todo_list: Vec<TodoItem>,
    compaction_config: CompactionConfig,
    current_tokens: usize,
}

/// Current state of the agent
#[derive(Debug, Clone, PartialEq)]
pub enum AgentState {
    Idle,
    Processing,
    AwaitingToolApproval { tool_id: String },
    ExecutingTool { tool_id: String },
    /// Agent is analyzing the request and planning the approach
    Planning,
    /// Agent has a plan ready and is awaiting user approval
    AwaitingPlanApproval,
    /// Agent is executing the approved plan through sub-agents
    ExecutingPlan,
    /// Agent is waiting for user input (e.g., after asking a question)
    AwaitingUserInput,
    Error { message: String },
}

/// Configuration for agent behavior
#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub max_iterations: usize,
    pub tool_timeout_seconds: u64,
    pub auto_approve_read_only: bool,
    /// Enable AskUser tool for interactive planning
    pub ask_user_tool_enabled: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_iterations: 50,
            tool_timeout_seconds: 30,
            auto_approve_read_only: true,
            ask_user_tool_enabled: true,
        }
    }
}

/// Events that can occur during agent execution
#[derive(Debug, Clone)]
pub enum AgentEvent {
    StateChanged(AgentState),
    ToolExecutionStarted(ToolExecution),
    ToolExecutionCompleted { tool_id: String, result: ToolResult },
    ToolApprovalRequested { tool_id: String, tool_name: String },
    MessageGenerated(String),
    Error(String),
    /// Plan Mode: Agent is analyzing and planning
    PlanningStarted,
    /// Plan Mode: Plan is ready and awaiting approval
    PlanReady { plan: String },
    /// Plan Mode: Plan execution started
    PlanExecutionStarted,
    /// Plan Mode: Sub-agent completed its task
    SubAgentCompleted { summary: String, status: String },
    /// Plan Mode: AskUser tool was invoked
    AskUserQuestion { question: String, options: Vec<String>, allow_freeform: bool },
    /// Todo List: Updated
    TodoListUpdated(Vec<TodoItem>),
}

/// Result of a tool execution
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
}

/// A single item in the agent's todo list
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TodoItem {
    pub id: u32,
    pub title: String,
    pub status: TodoStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum TodoStatus {
    NotStarted,
    InProgress,
    Completed,
}

/// Response from AskUser tool
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AskUserResponse {
    /// The question that was asked
    pub question: String,
    /// User's answer (freeform or selected option)
    pub answer: String,
    /// Option index if user selected from predefined options
    pub selected_option: Option<usize>,
}

impl Agent {
    pub fn new(
        config: AgentConfig,
        event_tx: mpsc::Sender<AgentMessage>,
    ) -> Self {
        Self {
            state: AgentState::Idle,
            tool_executor: ToolExecutor::new(config.tool_timeout_seconds),
            event_tx,
            todo_list: Vec::new(),
            compaction_config: CompactionConfig::default(), // O calibrado para P100
            current_tokens: 0,
        }
    }

    pub fn state(&self) -> &AgentState {
        &self.state
    }

    /// Process a message from the host
    pub async fn process_message(&mut self, message: HostMessage) -> anyhow::Result<()> {
        match message {
            HostMessage::UserInput { content, context } => {
                // 1. Análisis inicial: ¿Necesitamos planificar?
                if self.should_plan(&content) {
                    self.start_planning(content).await?;
                } else {
                    self.set_state(AgentState::Processing).await?;
                    
                    // 2. Ejecución directa para tareas simples
                    let response = format!("Procesando: {}", content);
                    self.event_tx.send(AgentMessage::ResponseChunk(response)).await?;
                    
                    self.set_state(AgentState::Idle).await?;
                }
            }
            HostMessage::ApproveTool { tool_id } => {
                self.tool_executor.approve_tool(&tool_id).await?;
            }
            HostMessage::RejectTool { tool_id } => {
                self.tool_executor.reject_tool(&tool_id).await?;
            }
            HostMessage::Cancel => {
                self.tool_executor.cancel_all().await?;
                self.set_state(AgentState::Idle).await?;
            }
            HostMessage::Configure { config } => {
                // TODO: Update config
            }
            // Nuevos mensajes para el flujo autónomo
            HostMessage::ApprovePlan => {
                let plan = "Plan temporal".to_string(); // Debería venir del estado
                self.execute_plan(plan).await?;
            }
            HostMessage::UserInputResponse(response) => {
                self.handle_user_response(response).await?;
            }
        }
        
        Ok(())
    }

    /// Determina si una petición es suficientemente compleja como para requerir Plan Mode
    fn should_plan(&self, content: &str) -> bool {
        let complex_keywords = ["refactor", "añadir", "implementar", "diseñar", "migrar", "arreglar"];
        let is_complex = complex_keywords.iter().any(|&k| content.to_lowercase().contains(k));
        let is_long = content.len() > 100;
        
        is_complex || is_long
    }

    /// Update the agent's internal todo list
    pub async fn update_todo_list(&mut self, new_list: Vec<TodoItem>) -> anyhow::Result<()> {
        self.todo_list = new_list.clone();
        // TODO: Send event to TUI
        // self.event_tx.send(AgentMessage::TodoListUpdated(new_list)).await?;
        Ok(())
    }

    /// Bucle autónomo de ejecución
    /// El agente continúa iterando mientras tenga tareas pendientes en el TodoList
    /// o herramientas que ejecutar, hasta llegar a un punto de espera o error.
    pub async fn run_autonomous_loop(&mut self) -> anyhow::Result<()> {
        let mut iterations = 0;
        let max_iters = self.config.max_iterations;

        while iterations < max_iters {
            if self.state == AgentState::Idle || self.state == AgentState::AwaitingUserInput || self.state == AgentState::AwaitingPlanApproval {
                break;
            }

            // 1. Verificar si hay que compactar antes de llamar al LLM
            self.check_and_trigger_compaction().await?;

            // 2. Llamada al LLM para decidir siguiente acción
            // (Esto normalmente llamaría al servicio de LLM del server)
            println!("[Agent] Iteración autónoma {}: decidiendo siguiente paso...", iterations + 1);
            
            // Simulación: Si hay un plan, delegar al primer subagente pendiente
            if self.state == AgentState::ExecutingPlan {
                if let Some(todo) = self.todo_list.iter().find(|t| t.status == TodoStatus::NotStarted) {
                    println!("[Agent] Delegando tarea '{}' a subagente...", todo.title);
                    // TODO: Lanzar subagente verificador real
                } else {
                    println!("[Agent] Todas las tareas completadas.");
                    self.set_state(AgentState::Idle).await?;
                    break;
                }
            }

            iterations += 1;
        }

        if iterations >= max_iters {
            self.set_state(AgentState::Error { 
                message: "Se alcanzó el máximo de iteraciones autónomas sin completar la tarea".into() 
            }).await?;
        }

        Ok(())
    }

    async fn check_and_trigger_compaction(&mut self) -> anyhow::Result<()> {
        if self.current_tokens > self.compaction_config.trigger_threshold() {
            self.event_tx.send(AgentMessage::ResponseChunk("\n[Sistema] Compactando conversación para liberar memoria...\n".into())).await?;
            // TODO: Integrar lógica real de crates/codex-core/src/compaction.rs
            self.current_tokens = self.compaction_config.summary_target_tokens;
        }
        Ok(())
    }

    /// Start the planning phase - analyze the request and create a plan
    pub async fn start_planning(&mut self, user_message: String) -> anyhow::Result<()> {
        self.set_state(AgentState::Planning).await?;
        // TODO: Send to LLM with architect mode prompt to generate plan
        // The LLM will analyze the codebase and create a structured plan
        Ok(())
    }

    /// Handle user response to a plan or question
    pub async fn handle_user_response(&mut self, response: String) -> anyhow::Result<()> {
        match &self.state {
            AgentState::AwaitingPlanApproval => {
                // User approved the plan - start executing
                self.set_state(AgentState::ExecutingPlan).await?;
                // TODO: Start executing the plan through sub-agents
            }
            AgentState::AwaitingUserInput => {
                // User answered a question - continue with the task
                self.set_state(AgentState::Processing).await?;
                // TODO: Continue with the task using the user's response
            }
            _ => {
                // Ignore responses in other states
            }
        }
        Ok(())
    }

    /// Execute the approved plan through sub-agents
    pub async fn execute_plan(&mut self, plan: String) -> anyhow::Result<()> {
        self.set_state(AgentState::ExecutingPlan).await?;
        // TODO: Execute plan through sub-agents one at a time
        // Each sub-agent will:
        // 1. Analyze its scope
        // 2. Make changes
        // 3. Verify compilation
        // 4. Report summary (changes, warnings, errors)
        // 5. Continue to next sub-agent or finish
        Ok(())
    }

    /// Handle response from AskUser tool
    pub async fn handle_ask_user_response(&mut self, response: AskUserResponse) -> anyhow::Result<()> {
        if !self.config.ask_user_tool_enabled {
            return Ok(());
        }

        match &self.state {
            AgentState::Planning => {
                // User provided input during planning - continue planning
                self.set_state(AgentState::Planning).await?;
                // TODO: Incorporate user response into the plan
            }
            AgentState::AwaitingUserInput => {
                // User answered a question - continue with task
                self.set_state(AgentState::Processing).await?;
                // TODO: Continue with the task using the user's answer
            }
            _ => {
                // Ignore responses in other states
            }
        }
        Ok(())
    }

    /// Process a todo list update from the LLM
    pub async fn handle_todo_update(&mut self, args: serde_json::Value) -> anyhow::Result<String> {
        if let Some(action) = args.get("action").and_then(|v| v.as_str()) {
            match action {
                "add" => {
                    let title = args.get("title").and_then(|v| v.as_str()).unwrap_or("Tarea sin título");
                    let id = self.todo_list.len() + 1;
                    self.todo_list.push(TodoItem { id, title: title.to_string(), status: TodoStatus::NotStarted });
                }
                "update_status" => {
                    let id = args.get("id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let status = args.get("status").and_then(|v| v.as_str()).unwrap_or("not-started");
                    if let Some(item) = self.todo_list.iter_mut().find(|i| i.id == id) {
                        item.status = match status {
                            "completed" => TodoStatus::Completed,
                            "in-progress" => TodoStatus::InProgress,
                            _ => TodoStatus::NotStarted,
                        };
                    }
                }
                "replace_all" => {
                    if let Some(items) = args.get("items").and_then(|v| v.as_array()) {
                        let mut new_list = Vec::new();
                        for (idx, item_val) in items.iter().enumerate() {
                            let title = item_val.get("title").and_then(|v| v.as_str()).unwrap_or("Tarea");
                            new_list.push(TodoItem { 
                                id: idx + 1, 
                                title: title.to_string(), 
                                status: TodoStatus::NotStarted 
                            });
                        }
                        self.todo_list = new_list;
                    }
                }
                _ => return Err(anyhow::anyhow!("Acción de TodoList no válida: {}", action)),
            }
        }
        
        Ok("Todo list actualizado".to_string())
    }

    pub fn with_auto_approve_read_only(mut self, auto_approve: bool) -> Self {
        self.config.auto_approve_read_only = auto_approve;
        self
    }

    pub fn with_ask_user_tool_enabled(mut self, enabled: bool) -> Self {
        self.config.ask_user_tool_enabled = enabled;
        self
    }

    pub fn build(self, event_tx: mpsc::Sender<AgentMessage>) -> Agent {
        Agent::new(self.config, event_tx)
    }
}

impl Default for AgentBuilder {
    fn default() -> Self {
        Self::new()
    }
}
