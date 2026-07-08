# Blazer TUI — Español
# ==============================================================================
# Nav / Header
# ==============================================================================
app-title = BLAZER
no-session = Sin sesión
mode-chat = 💬 chat
mode-ask = ✋ ask
mode-edit = ✍ edit
mode-auto = ⚡ auto
mode-plan = 📋 plan
exit-prompt = ⚠  Presiona Ctrl+C de nuevo para salir  ⚠
cancel-hint = (Esc para cancelar)
queue-count = { $count } en cola

# ==============================================================================
# Status
# ==============================================================================
status-starting = Starting
status-ready = Listo
status-connected = Conectado
status-generating = Generando…
status-reasoning = Razonando…
status-error = Error
status-offline = Modo offline activo

# ==============================================================================
# Tool status labels (bottom bar)
# ==============================================================================
tool-editing = Editando archivo…
tool-writing = Escribiendo archivo…
tool-reading = Leyendo archivo…
tool-listing = Listando directorio…
tool-moving = Moviendo archivos…
tool-searching = Buscando en el proyecto…
tool-running = Ejecutando comando…
tool-spawning = Lanzando comando…
tool-terminal = Gestionando terminal…
tool-git = Consultando git…
tool-memory-save = Escribiendo memoria…
tool-memory-read = Consultando memoria…
tool-skill-write = Preparando skill…
tool-skill-refine = Refinando skill…
tool-skill-read = Consultando skills…
tool-web-search = Buscando en la web…
tool-web-fetch = Descargando página…
tool-browser-nav = Navegando…
tool-browser-screenshot = Capturando pantalla…
tool-browser-type = Escribiendo en la página…
tool-browser-click = Interactuando con la página…
tool-browser-inspect = Inspeccionando la página…
tool-browser-control = Controlando el navegador…
tool-vision = Analizando imagen…
tool-oracle = Consultando al oráculo…
tool-plan = Planificando…
tool-todos = Actualizando tareas…
tool-canvas = Editando canvas…
tool-artifact = Gestionando artefactos…
tool-coordinating = Coordinando subagentes…
tool-ask-user = Preguntando…
tool-mcp = Llamando a herramienta MCP…
tool-switch-mode = Cambiando de modo…
tool-host-capabilities = Inspeccionando el entorno…
tool-processing = Procesando…

# ==============================================================================
# Session picker
# ==============================================================================
session-picker-title = Sesiones
no-saved-sessions = No hay sesiones guardadas. Usa /new para crear una.
no-title = Sin título
session-loaded = Sesión cargada: { $title }

# ==============================================================================
# Chat render
# ==============================================================================
you-label = You
blazer-label = Blazer
detecting-tool = Detectando herramienta…
allow-once = Allow once
allow-session = Allow this session
no-explain = No, explain why not
your-response = Tu respuesta
other-response = Otra respuesta
pending = Pendiente

# ==============================================================================
# Errors / System messages
# ==============================================================================
llm-not-configured = LLM no configurado. Opciones:\n{ $hint }
llm-not-configured-short = LLM no configurado: { $error }
server-connect-failed = No se pudo conectar al server: { $error }
create-config-hint = Crea blazer-client.toml, ~/.blazer/client.toml o blazer-server.toml
compact-failed = No se pudo compactar automáticamente: { $error }
generation-cancelled = Generación cancelada por el usuario.
queue-emptied = Cola vaciada.
queue-recovered = Primer elemento de la cola recuperado en el input para editarlo.
reminder-failed = No se pudo enviar el recordatorio (el agente no está activo).
tool-rejected = No uses esa herramienta. { $reason }
tool-rejected-stop = Generación detenida por rechazo de herramienta. Redirigiendo orden…
no-active-session = Sin sesión activa
no-snapshots = No hay snapshots para esta sesión
snapshot-open-failed = No se pudo abrir snapshots: { $error }
revert-failed = Revert falló: { $error }
reverted-to = Reverted to snapshot from { $when }
session-resume-failed = No se pudo reanudar la sesión '{ $id }': { $error }
session-load-failed = No se pudo cargar la sesión '{ $id }'
shell-exited = Shell '{ $id }' exited (code { $code }).
supershell-dropped = SuperShell: { $count } events dropped (lagged)
supershell-waiting = [SuperShell '{ $id }' is waiting for input. Prompt: '{ $prompt }'. Use SuperShellWrite to respond or ask the user.]

# ==============================================================================
# Startup / Connection
# ==============================================================================
client-ready = Blazer listo.  { $hint }

# ==============================================================================
# Sync modal
# ==============================================================================
pull-not-available = Pull no está disponible: 'nuevo' no tiene nada remoto que traer.
no-slug-selected = No hay slug seleccionado.
new-project-name-empty = El nombre del nuevo proyecto no puede estar vacío.
error-creating-project = Error al crear proyecto: { $error }
error-linking-memory = Error al vincular memoria: { $error }
push-failed = Push de '{ $name }' a '{ $slug }' falló.
pull-failed = Pull de '{ $name }' falló.

# ==============================================================================
# Command menu / Help
# ==============================================================================
help-coder = Coder — agente de código autónomo
help-agent = Agent — agente personalizado desde catalogo
help-chat = Chat — conversación general
help-docs = Docs — modo documentación
help-session-new = Nueva sesión
help-session-list = Listar sesiones
help-session-delete = Eliminar sesión
help-compact = Compactar sesión actual
help-save = Guardar snapshot
help-help = Mostrar esta ayuda
help-model-picker = Seleccionar modelo
help-provider-picker = Configurar provider
help-mcp-picker = Seleccionar herramientas MCP
help-agent-config = Configurar agentes
help-tools = Mostrar herramientas disponibles
help-sync = Sincronizar proyecto remoto
help-copy-last = Copiar última respuesta
help-clear = Limpiar pantalla
help-exit = Salir

# ==============================================================================
# Provider picker
# ==============================================================================
provider-custom = Custom provider…
provider-picker-title = Provider
provider-model-picker-title = Modelo
provider-api-key-step = API Key
provider-custom-title = Proveedor personalizado
provider-custom-base-url = Base URL
provider-custom-model = Model ID
provider-custom-api-key = API Key (opcional)

# ==============================================================================
# Agent config modal
# ==============================================================================
agent-name = Name
agent-description = Description
agent-system-prompt = System Prompt
agent-base = Base
agent-provider = Provider (optional)
agent-max-iterations = Max iterations
agent-recommended-model = Recommended model
agent-cancel = Cancel
agent-save = Save
agent-delete = Delete
agent-new = New agent
agent-error-name-required = Name must not be empty
agent-error-name-format = Name '{ $name }' must be alphanumeric (underscore/hyphen allowed)
agent-error-name-collision = Name '{ $name }' collides with a builtin agent type
agent-error-name-exists = Profile '{ $name }' already exists
agent-error-base-required = Base is required
agent-error-base-not-found = Base '{ $base }' is not a builtin agent type
agent-error-provider-not-found = Provider '{ $provider }' is not in the catalog

# ==============================================================================
# Model picker
# ==============================================================================
no-active-server-model = No hay modelo activo del servidor. Selecciona un provider/modelo o configura server_model.

# ==============================================================================
# Provider picker (continued — i18n migration)
# ==============================================================================
provider-http-error-with-body = HTTP { $status }: { $body }
provider-http-error = HTTP { $status }
provider-picker-no-providers = No hay providers disponibles para mostrar.
provider-disconnected-from-server = Provider '{ $label }' desconectado del server.
provider-disconnect-error = No se pudo desconectar '{ $label }': { $error }
provider-disconnected = Provider '{ $label }' desconectado.
provider-not-configured = Provider '{ $label }' no estaba configurado.
provider-path-error = No se pudo determinar la ruta de providers.json
provider-not-configured-yet = Este provider no está configurado aún.
provider-custom-hint = Abre el formulario custom con Enter.
provider-api-key-saved-server-with-model = API key guardada y provider activo en server: { $provider }\nModelo: { $model }
provider-api-key-saved-but-select-error = API key guardada pero no se pudo cambiar el provider: { $error }
provider-api-key-save-error-server = No se pudo guardar la API key en el server: { $error }
provider-api-key-saved-direct = API key guardada para { $provider } y provider activado.
provider-api-key-save-error-direct = No se pudo guardar la API key: { $error }
provider-added-server = Provider '{ $provider }' añadido al server y API key guardada.
provider-add-error-server = No se pudo añadir el provider al server: { $error }
provider-add-server-success = Provider '{ $provider }' añadido al server: { $url } ({ $model })
provider-models-more-suffix = \n  … y { $count } más
provider-api-key-save-config-error = La credencial se guardó en { $path }, pero no se pudo actualizar la config: { $error }
provider-custom-hint-from-selector = Abre el formulario custom con Enter desde el selector.
provider-custom-validation-id-required = Provider ID es obligatorio.
provider-custom-validation-id-format = Provider ID solo admite minusculas, digitos, '-' o '_'.
provider-custom-validation-base-url-required = Endpoint base URL es obligatorio.
provider-custom-validation-base-url-format = Endpoint debe empezar por http:// o https://.
provider-custom-validation-model-required = Modelo inicial es obligatorio.
provider-custom-validation-inline-key-required = El modo clave inline necesita una API key.
provider-custom-validation-env-required = El modo env necesita una variable de entorno.
provider-custom-added-activated = Provider custom '{ $id }' añadido y activado: { $url } ({ $model })
provider-custom-save-error = No se pudo guardar: { $error }
provider-no-model = sin modelo
provider-custom-description = Configurar endpoint, modelo y autenticacion
provider-server-subtitle = Server { $url }
provider-server-backend-read-error = No se pudo leer el backend del server: { $error }
provider-no-default-model = sin modelo por defecto

# ==============================================================================
# Server backend (app_server_backend.rs)
# ==============================================================================
server-no-api-token = no API token available
server-sync-folders-list-error = (no se pudieron listar las carpetas de sync: { $error })
server-workspace-connect-error = no se pudo conectar a { $url }: { $error }
server-workspace-non-json-response = respuesta no-JSON del server: { $error }
server-unknown-error = error desconocido
server-workspace-attached = attached
server-direct-mode-active = modo directo activo
server-task-panicked = Task panicked: { $error }
server-loading-state = Cargando estado del servidor...
server-model-context-error = server returned { $status }
server-http-status = HTTP { $status }

# ==============================================================================
# Model picker (app_model_picker.rs)
# ==============================================================================
model-picker-no-models = El provider actual no anunció modelos para mostrar.
model-picker-opened-hint = Selector de modelos abierto. Usa ↑↓ y Enter para elegir, escribe para filtrar.
model-picker-server-models-title = Modelos de { $provider }
model-picker-server-subtitle-cached = Server { $url }  │  { $provider }  │  lista cacheada
model-picker-active-provider-not-found = No se encontró el provider activo en la respuesta del server.
model-picker-refresh-error = { $msg }\nNo se pudieron refrescar modelos ahora mismo: { $error }
model-picker-server-read-error = No se pudieron leer los modelos del server: { $error } (refresh también falló: { $error2 })
model-picker-server-subtitle = Server { $url }  │  { $provider }
model-picker-no-active-provider = No se pudo resolver el provider activo del server.
model-picker-direct-title = Modelos directos
model-picker-fetch-models-error = No se pudieron consultar modelos: { $error }
model-picker-configure-provider-first = Configura primero el provider: { $error }
model-picker-no-matching-models = No hay modelos que coincidan con el filtro actual.

# ==============================================================================
# Input area
# ==============================================================================
input-title = Mensaje
input-title-reminder = Reminder
input-title-steer = Steer
queue-empty = cola vacía
in-queue = En cola:
queue-edit-hint = · Ctrl+T editar · Ctrl+Shift+T vaciar
images-title = Imágenes
esc-remove-last = Esc quita último
commands-title = Comandos
no-matches = Sin coincidencias
mention-title = @ Archivo
mode-picker-title = 🤖 Cambiar Modo

# ==============================================================================
# Mode descriptions
# ==============================================================================
ask-desc = ✋ Ask     - Confirmación UI para cada tool
edit-desc = ✍ Edit    - Lecturas y ediciones auto
auto-desc = ⚡ Auto    - Ejecución autónoma (sin preguntar)
plan-desc = 📋 Plan    - Solo lectura y exploración
chat-desc = 💬 Chat    - Según tool_permissions

# ==============================================================================
# Chat render (continued)
# ==============================================================================
system-label = · System  { $timestamp }
thinking-collapsed = ▶ Thinking...
thinking-expanded = ▼ Thinking...
diff-label = [diff]
preview-hint = vista previa: { $shown } de { $total } líneas · click en la herramienta para abrir completo
click-diff-hint = click [diff] para ver completo →
edits-proposed = { $count } cambio(s) propuestos ↓
subagent-result-hint = resultado disponible · click [diff] para ver completo
click-preview = [click para previsualizar]
more-lines-hint = ... { $count } línea(s) más · click [diff] para ver completo
action-required = ⚠ Action Required
input-required = ✋ Input Required
deny-reason-prompt = ↳ ¿Por qué no?
enter-send-esc-cancel = Enter enviar  Esc cancelar
esc-cancel = Esc Cancel
user-question-hint-options = ↑↓ o 1..9 para elegir · Enter enviar · Esc cancelar
user-question-hint-freeform = Escribe tu respuesta · Enter enviar · Esc cancelar
user-question-need-answer = Necesito una respuesta antes de continuar.
user-question-from-agent = Pregunta del agente: { $question }
agent-fallback = agent
subagent-type-fallback = sub-agente

# ==============================================================================
# Swarm view
# ==============================================================================
swarm-running = ⟳ running
swarm-done = ✓ done
sub-agents-title = sub-agents
no-sub-agents = no sub-agents spawned yet
sub-type-fallback = sub

# ==============================================================================
# Startup
# ==============================================================================
startup-message = Iniciando motores de antigravedad

# ==============================================================================
# Status (continued)
# ==============================================================================
status-connecting = Conectando...
status-waiting-user = Pregunta
approval-hint = ↑↓ navegar · Enter confirmar · 1/2/3 atajo · Esc cancelar
user-input-hint = ↑↓ opciones · Enter responder · 1..9 · Esc cancelar

# ==============================================================================
# Compaction
# ==============================================================================
compact-busy = No se puede compactar mientras hay una respuesta en curso.
compact-no-history = No hay historial suficiente para compactar.
compact-no-accumulated = No hay suficiente conversación acumulada para compactar todavía.
compact-invalid-response = La respuesta de compactación no fue válida: { $error }
compact-previous-session = sesión anterior
compact-divider = ----------- contexto compactado -----------
compact-auto-summary = Auto-compactación activada ({ $current }/{ $max } tokens, umbral { $threshold }).\nSesión origen: { $source }\n\n{ $summary }
compact-manual-summary = Compactación manual completada.\nSesión origen: { $source }\n\n{ $summary }
compact-micro-no-history = No hay historial suficiente para micro-compactar.
compact-micro-done-sysmsg = Micro-compactación completada (sin llamada LLM).
compact-micro-done = Micro-compactación completada.
compact-emergency-no-history = No hay historial suficiente para compactación de emergencia.
compact-emergency-done-sysmsg = Compactación de emergencia completada (mensajes antiguos descartados, historial completo en disco).
compact-emergency-done = Compactación de emergencia completada.
compact-session-title = Blazer Session { $time }

# ==============================================================================
# Empty stream diagnostics
# ==============================================================================
empty-stream-provider-error = Error del provider
empty-stream-no-output = El modelo no devolvió texto ni herramientas visibles para este mensaje.
empty-stream-duration = duración: { $duration } ms
empty-stream-chunks = chunks: texto { $text } / thinking { $think } / tools { $tools }
empty-stream-diagnostic = diagnóstico: el stream terminó sin deltas ni error explícito del provider.

# ==============================================================================
# Tool activity summary
# ==============================================================================
tool-activity-header = Actividad de herramientas:\n-
tool-activity-more = \n- … { $count } más

# ==============================================================================
# Agent profiles
# ==============================================================================
agent-edit-not-implemented = edit not implemented yet — use external editor for now
agent-deleted = Profile '{ $name }' deleted
agent-delete-failed = Delete failed: { $error }
agent-max-iterations-invalid = Max iterations must be a positive integer
agent-created = Profile '{ $name }' created at { $path }
agent-updated = Profile '{ $name }' updated at { $path }
agent-write-failed = Write failed: { $error }

# ==============================================================================
# Run loop — connection messages
# ==============================================================================
connected-to-server = ✓ Conectado al server — provider: { $provider }, modelo: { $model }
shell-watch-matched = ⚡ Shell '{ $id }' matched watch pattern '{ $pattern }': { $line }
reminder-saved = 📌 Recordatorio guardado — se aplicará en el siguiente paso del agente (no interrumpe lo que está haciendo ahora).

# ==============================================================================
# Image attach
# ==============================================================================
attach-file-not-found = Archivo no encontrado: { $path }
attach-clipboard-no-image-linux = No hay imagen en el portapapeles. Copia una imagen y vuelve a intentarlo, o usa /attach /ruta/imagen.png
attach-clipboard-no-image-macos = No hay imagen en el portapapeles (instala pngpaste con brew).
attach-clipboard-no-image-windows = No hay imagen en el portapapeles o PowerShell no disponible.
attach-not-supported = /attach no está soportado en este sistema operativo.

# ==============================================================================
# Welcome message
# ==============================================================================
welcome-hint = Escribe lo que necesitas en lenguaje natural.\nEscribe / para ver los comandos disponibles.

# ==============================================================================
# Sub-agent results
# ==============================================================================
subagent-swarm-member-result = Swarm member result
subagent-async-result = Async sub-agent result
subagent-failed = sub-agent failed

# ==============================================================================
# Session picker
# ==============================================================================
session-picker-subtitle = { $count } guardadas para este proyecto
session-picker-read-error = No se pudieron leer las sesiones: { $error }

# ==============================================================================
# Duration formatting
# ==============================================================================
duration-seconds-ago = hace { $seconds }s
duration-minutes-ago = hace { $minutes }min
duration-hours-ago = hace { $hours }h
duration-days-ago = hace { $days }d

# ==============================================================================
# LLM config hints
# ==============================================================================
llm-config-hint-detail =   • CODEX_LLM_ENDPOINT + CODEX_LLM_MODEL (+ CODEX_LLM_API_KEY)\n  • blazer-client.toml o ~/.blazer/client.toml con [connection]\n  • ~/.blazer/tui.toml con [llm] o [providers.*]\n  • blazer-server.toml en el directorio del proyecto (active_provider + providers)\n  • .env.local / .env junto al TOML para secretos y overrides

# ==============================================================================
# Session open error
# ==============================================================================
session-open-failed = No se pudo abrir la sesión '{ $id }': { $error }

# ==============================================================================
# Revert picker modal
# ==============================================================================
revert-confirm-title = Confirmar revert
revert-confirm-summary = Esto restaurará archivos y truncará el historial al mensaje #{ $count }.
revert-confirm-hint = Pulsa Y/Enter para confirmar, Esc para cancelar.
revert-modal-title = Revert a snapshot
revert-no-snapshots = No hay snapshots para esta sesión
revert-snapshots-available = { $count } snapshots disponibles (más recientes primero)
revert-nav-hint = ↑↓ navegar · Enter seleccionar · Esc cancelar

# ==============================================================================
# Sync modal (screens & labels)
# ==============================================================================
sync-category-memory = Memoria
sync-category-sessions = Sesiones
sync-category-both = Memoria + Sesiones
sync-diff-nuevo = nuevo
sync-diff-editado = editado
sync-diff-eliminado = eliminado
sync-diff-sin-cambios = sin cambios
sync-action-push = Push
sync-action-pull = Pull
sync-action-none = (ninguna)
sync-title-target = Sync — destino
sync-title-sessions = Sync — sesiones
sync-title-confirm = Sync — confirmar
sync-title-bindmemo = Sync — vincular memoria
sync-label-category = Categoría:
sync-label-action = Acción:
sync-label-target = Destino:
sync-tab-to-change = [Tab] para cambiar
sync-btn-push = [P] Push
sync-btn-pull = [U] Pull
sync-btn-pull-unavailable = [U] Pull (no disponible en 'nuevo')
sync-memory-bind-label = Vínculo de memoria:
sync-memory-bind-own = propia
sync-btn-change = [B] Cambiar
sync-target-prompt = Destino (↑/↓ para elegir):
sync-new = + nuevo
sync-new-typing = + nuevo: { $name }_
sync-slug-sessions = { $slug }  ({ $count } sesiones)
sync-target-footer = [↑/↓] elegir  [Tab] categoría  [P] Push  [U] Pull  [B] Vinculación  [Enter] continuar  [Esc] cerrar
sync-sessions-label-focused = ▸ Sesiones
sync-sessions-label = Sesiones
sync-memory-label-focused = ▸ Memoria
sync-memory-label = Memoria
sync-list-none-marked = { $label } — { $count } en el diff, ninguna marcada = todas
sync-sessions-marked = { $label } — { $count } marcada(s) para { $action }
sync-memory-marked = { $label } — { $count } marcada(s)
sync-tab-change-list = [Tab] cambiar lista
sync-sessions-footer = [↑/↓] mover  [Espacio] marcar/desmarcar{ $hint } [Enter] continuar  [Esc] cerrar
sync-target-new-unnamed = (nuevo — sin nombre)
sync-summary-sessions-all = Sesiones: TODAS ({ $count } en el diff)
sync-summary-sessions-marked = Sesiones: { $count } marcada(s)
sync-summary-sessions-none = Sesiones: (no incluidas)
sync-summary-memory-all = Memoria: TODOS ({ $count } en el diff)
sync-summary-memory-marked = Memoria: { $count } marcado(s)
sync-summary-memory-none = Memoria: (no incluida)
sync-confirm-footer = [Enter] Confirmar   [Esc] Cancelar
sync-bindmemo-prompt = ¿Vincular memoria de un proyecto existente?
sync-bindmemo-none-focused =  ▸ Ninguno (memoria propia)
sync-bindmemo-none =    Ninguno (memoria propia)

# ==============================================================================
# /sync and /workspace command handlers (app_session_state.rs)
# ==============================================================================
sync-folders-empty = No hay carpetas en el server. Empuja sesiones con /sync push <slug> all.
sync-folders-header = Carpetas en el server ({ $count }):
sync-folders-item =   • { $slug }  ({ $count } sesiones)
sync-no-slug = No hay slug vinculado. Usa /link <slug> para enlazar este proyecto a un grupo de sesiones del server.
sync-list-empty = El slug remoto '{ $slug }' no tiene sesiones todavía. Usa /sync push all para subir las locales.
sync-list-header = Sesiones remotas en '{ $slug }' ({ $count }):
sync-list-item =   • { $id }  { $title }  ({ $size } KB)
sync-untitled = (sin título)
sync-list-usage = Uso: /sync pull <ids|all> · /sync push <ids|all>
sync-list-error = No se pudo listar el sync: { $error }
sync-pull-empty = No llegó ninguna sesión.
sync-pull-success = Pull OK de '{ $slug }': { $count } sesión(es) traida(s) a local ({ $ids }). Ábrelas con /sessions.
sync-pull-unpack-error = Pull falló al desempacar: { $error }
sync-pull-error = Pull falló: { $error }
sync-push-empty = No hay sesiones locales que enviar.
sync-push-preview-item =   • { $id }  { $label }
sync-push-preview = Empujando { $count } sesión(es) a '{ $slug }':\n{ $list }\nProcesando...
sync-push-success = Push OK a '{ $slug }': { $written } escritas, { $unchanged } sin cambios, { $skipped } más antiguas (de { $total } enviadas).
sync-push-conflicts = \nConflictos (servidor más reciente): { $ids }
sync-push-error = Push falló: { $error }
sync-push-pack-error = Push falló al empaquetar: { $error }
sync-unknown-subcommand = Subcomando '{ $sub }' desconocido. Uso: /sync [list | folders | pull <ids|all> | push <ids|all>]
workspace-list-empty = No hay workspaces en el runner. Se crean automáticamente al ejecutar comandos.
workspace-list-header = Workspaces ({ $count }):
workspace-unnamed = (sin nombre)
workspace-status-busy = ejecutando
workspace-status-idle = idle
workspace-list-item =   • { $id }  { $name }  [{ $kind }]  ({ $status })
workspace-attach-usage = Uso: /workspace attach <id>
workspace-list-error = No se pudo listar workspaces: { $error }
workspace-attach-success = Workspace adjunto: { $output }. Se aplicará en la próxima llamada a herramientas.
workspace-attach-error = No se pudo adjuntar workspace: { $error }
workspace-unknown-subcommand = Subcomando '{ $sub }' desconocido. Uso: /workspace [list | attach <id>]

# ==============================================================================
# Provider picker modal (help & separator)
# ==============================================================================
provider-picker-separator =   ── Providers disponibles para añadir ──────────────
provider-picker-help-custom = [Enter] Configurar endpoint custom  [Esc] Cerrar
provider-picker-help-addable = [Enter] Añadir/configurar  [Ctrl+K] API key  [Esc] Cerrar
provider-picker-help-default = [Enter] Activar  [Ctrl+K] Cambiar API key  [Del] Desconectar  [Esc] Cerrar

# ==============================================================================
# Image preview modal
# ==============================================================================
image-preview-title = Vista previa de imagen
image-preview-unknown-size = desconocido
image-preview-file = Archivo:
image-preview-size = Tamaño:
image-preview-hint = Esc cerrar  ·  [o]/[Enter] abrir en visor externo

# ==============================================================================
# Commands — misc messages
# ==============================================================================
cmd-buffer-cleared = Buffer visual limpiado. El agente conserva su contexto.
cmd-new-session-ready = Sesión nueva lista.
cmd-mode-activated = Modo activado: { $mode }  —  { $desc }
cmd-mode-invalid = Modo '{ $mode }' inválido. Opciones: chat | ask | edit | auto | plan
cmd-mode-desc-chat = 💬 chat con autoaprobación según tool_permissions
cmd-mode-desc-ask = ✋ pide confirmación UI para cada tool
cmd-mode-desc-edit = ✍ lecturas y ediciones automáticas; bash/git con revisión UI
cmd-mode-desc-auto = ⚡ bypass permissions
cmd-mode-desc-plan = 📋 solo lectura y planificación
cmd-lang-changed-en = Language changed to English.
cmd-lang-changed-es = Idioma cambiado a español.
cmd-lang-current = Current language: { $lang }. Usage: /lang en | /lang es
cmd-rename-usage = Uso: /rename <nuevo título>
cmd-rename-set = Título fijado: { $title }
cmd-rename-save-failed = No se pudo guardar el título: { $error }
cmd-rename-open-failed = No se pudo abrir la sesión: { $error }
cmd-browser-disabled = Browser tools DISABLED.
cmd-browser-enabled = Browser tools ENABLED (browser_open, browser_screenshot, browser_click, …).
cmd-exa-key-deleted = Exa key borrada.
cmd-exa-key-saved = Exa key guardada ({ $mask }). Aplica en el próximo turno.
cmd-exa-key-save-failed = No se pudo guardar la Exa key: { $error }
cmd-exa-key-clear-failed = No se pudo borrar la Exa key: { $error }

# ==============================================================================
# /login command
# ==============================================================================
login-usage = Uso: /login <usuario> <contraseña>. Inicia sesión en el blazer-server y guarda el token (JWT) para los siguientes turnos.
login-cred-api-key = API key
login-cred-session-token = token de sesión
login-success = Sesión iniciada como '{ $user }'. { $kind } guardada ({ $mask }). Aplica desde el próximo turno.
login-store-failed = Login OK pero no se pudo guardar la credencial: { $error }
login-failed = Login falló: { $error }

# ==============================================================================
# /link command
# ==============================================================================
link-bound-to = Vinculado al slug remoto '{ $slug }'.
link-unbound = Sin vincular.
link-no-slugs = No hay slugs en el server todavía. Crea uno con /link <slug> y luego /sync push all.
link-slugs-available = Slugs disponibles en el server:
link-slug-current-mark =   ← actual
link-slug-line =   • { $slug }  ({ $count } sesiones){ $mark }
link-usage = Uso: /link <slug> para vincular · /link clear para desvincular.
link-cleared = Vínculo de sync borrado — guardado en { $path }
link-clear-failed = No se pudo borrar el vínculo: { $error }
link-slug-invalid = Slug inválido: usa solo letras, números, '-', '_' o '.' (sin '/' ni '..').
link-bound-saved = Proyecto vinculado al slug remoto '{ $slug }' — guardado en { $path }.  Usa /sync para ver/traer sesiones.
link-bind-failed = No se pudo vincular: { $error }

# ==============================================================================
# MCP action picker
# ==============================================================================
mcp-picker-registry-detail-add = Elegir un MCP conocido y pre-rellenar el comando
mcp-picker-status-detail = Ver MCPs conectados, resources y prompts
mcp-picker-registry-detail = Explorar MCPs conocidos y preparar el alta
mcp-picker-reload-detail = Recargar ~/.blazer/mcp.json sin reiniciar el server
mcp-picker-configfile-detail = Ver la ruta del JSON persistente
mcp-picker-add-stdio-detail = Configurar un MCP local basado en comando
mcp-picker-add-http-detail = Configurar un MCP remoto por HTTP
mcp-picker-add-sse-detail = Configurar un MCP remoto por SSE
mcp-picker-title-add = Añadir MCP
mcp-picker-title = MCP
mcp-picker-subtitle-add = Elige cómo quieres dar de alta el servidor
mcp-registry-empty = El registry MCP no devolvió servidores.
mcp-registry-title = Registry MCP
mcp-registry-subtitle = { $count } entradas oficiales

# ==============================================================================
# Model / reasoning-effort selection
# ==============================================================================
effort-not-valid = ⚠ '{ $effort }' podría no ser válido para { $provider } — valores recomendados: { $valid }
model-usage = Usa /model <model-id>
model-active-server = Modelo activo en server: { $model }  ·  provider: { $provider }
model-change-server-failed = No se pudo cambiar el modelo en el server: { $error }
model-no-active-provider = No se pudo resolver el provider activo del server.
model-active-saved = Modelo activo: { $model }  —  guardado en { $path }
model-save-failed = No se pudo guardar el modelo: { $error }
model-context-unknown = { $msg }\n\nEl contexto de '{ $model }' es desconocido. Decláralo con: /context <tokens>
context-command-usage = Uso: /context <tokens>  |  /context clear
effort-none-match-filter = No hay efforts que coincidan con el filtro actual.
mode-changed-to = Modo cambiado a: { $mode }
goal-activated = 🎯 Goal activado: { $objective }
server-routes-header = Rutas de workloads del server:
route-not-configured = no configurada
server-routes-unavailable = El server no expone las rutas (versión antigua) — actualiza blazer-server.

# ==============================================================================
# Slash command descriptions (command menu)
# ==============================================================================
cmddesc-clear = Limpiar el chat
cmddesc-new = Crear una sesión nueva
cmddesc-sessions = Abrir selector de sesiones guardadas
cmddesc-compact = Compactar y saltar a una nueva sesión
cmddesc-mcp = Ver y gestionar MCP del server
cmddesc-mode = Cambiar modo (chat / ask / edit / auto / plan)
cmddesc-model = Cambiar modelo LLM en caliente
cmddesc-effort = Cambiar thinking effort del modelo
cmddesc-provider = Abrir selector de providers y configuración
cmddesc-apiformat = Cambiar formato de API (openai / anthropic)
cmddesc-server = Guardar URL del server para apps remotas
cmddesc-login = Iniciar sesión en el blazer-server y guardar el token
cmddesc-link = Vincular este proyecto a un slug remoto (sin arg: lista slugs)
cmddesc-sync = Sincronizar sesiones: list | pull <ids|all> | push <ids|all>
cmddesc-workspace = Listar workspaces del runner + estado, o attach: /workspace [attach <id>]
cmddesc-thinking = Toggle bloque de pensamiento
cmddesc-attach = Adjuntar imagen del portapapeles o ruta
cmddesc-paste = Adjuntar imagen del portapapeles
cmddesc-revert = Restaurar archivos a un snapshot anterior y truncar mensajes
cmddesc-ask = Preguntar a un perfil oráculo sin construir tú mismo la llamada a la herramienta
cmddesc-goal = Fija un objetivo real hacia el que trabaja el agente hasta cumplirlo de forma verificable
cmd-goal-usage = uso: /goal <objetivo>
cmddesc-agents = Gestionar agent profiles (crear / borrar / listar)
cmddesc-computer-use = Toggle computer-use tools (screenshot, mouse, keyboard)
cmddesc-browser = Toggle browser tools (headed Chromium automation)
cmddesc-exa = Configurar la API key de Exa (web search)
cmddesc-context = Ver/declarar el contexto (tokens) del modelo activo
cmddesc-help = Mostrar comandos disponibles

# ==============================================================================
# /mcp command
# ==============================================================================
mcp-server-only = MCP solo está disponible en modo server. Usa /server <url> primero.
mcp-subcommand-invalid = Subcomando MCP '{ $sub }' inválido. Opciones: /mcp, /mcp registry, /mcp file, /mcp reload, /mcp add ..., /mcp remove <name>, /mcp connect <server>, /mcp disconnect <server>, /mcp restart <server>, /mcp resources [server], /mcp prompts [server]

# ==============================================================================
# /mcp command (continued — app_mcp_client.rs hardcoded strings migration)
# ==============================================================================
mcp-env-missing-value = Falta KEY=VALUE después de --env
mcp-env-invalid-format = Las variables de entorno deben usar KEY=VALUE
mcp-env-empty-key = La clave de entorno no puede estar vacía
mcp-name-list-more = { $preview } (+{ $count } más)
mcp-not-configured-with-path = Este server no tiene MCP configurado todavía.\nConfig MCP: { $path }\n\nAbre /mcp o /mcp add para usar el picker.\nTambién puedes usar /mcp registry, /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...], /mcp add http <name> <url> o /mcp add sse <name> <url>.\nDespués puedes aplicar cambios con /mcp reload.
mcp-not-configured = Este server no tiene MCP configurado.
mcp-active-no-servers = MCP activo, pero no hay servidores configurados.
mcp-overview-header = MCP del server:
mcp-overview-footer = \nUsa /mcp para abrir el hub, /mcp registry para plantillas, /mcp add|remove|reload|file, /mcp connect|disconnect|restart <server>, /mcp resources [server] o /mcp prompts [server].
mcp-action-summary = MCP { $action }: { $name }\nEstado: { $display }\nTools: { $tools } · Resources: { $resources } · Prompts: { $prompts }
mcp-action-saved = guardado
mcp-remove-state-active = activo
mcp-remove-state-inactive = sin manager activo
mcp-remove-success = MCP eliminado: { $removed }\nconfig: { $config_path }\nestado MCP: { $state }
mcp-remove-response-failure = No se pudo eliminar el MCP '{ $removed }'.\nconfig: { $config_path }
mcp-resources-empty = No hay resources MCP disponibles.
mcp-resources-available = MCP resources disponibles: { $count }
mcp-prompts-empty = No hay prompts MCP disponibles.
mcp-prompts-available = MCP prompts disponibles: { $count }
mcp-prompt-no-arguments = sin argumentos
mcp-overview-fetch-error = No se pudo leer MCP del server: { $error }
mcp-help-text = Sintaxis MCP:\n/mcp\n/mcp registry\n/mcp file\n/mcp reload\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp connect <server>\n/mcp disconnect <server>\n/mcp restart <server>\n/mcp resources [server]\n/mcp prompts [server]
mcp-config-path-info = Config MCP del server: { $path }\n\nSintaxis rápida:\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp reload
mcp-config-path-error = No se pudo resolver la ruta de config MCP: { $error }
mcp-reload-error = No se pudo recargar la config MCP: { $error }
mcp-save-error = No se pudo guardar el MCP '{ $name }': { $error }
mcp-usage-add-stdio = Usa /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]
mcp-usage-add-typed = Usa /mcp add { $server_type } <name> <url>
mcp-usage-add-generic = Usa /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...], /mcp add http <name> <url> o /mcp add sse <name> <url>
mcp-usage-remove = Usa /mcp remove <name>
mcp-remove-request-error = No se pudo eliminar el MCP '{ $name }': { $error }
mcp-usage-connect = Usa /mcp connect <server>
mcp-connect-error = No se pudo conectar el MCP '{ $name }': { $error }
mcp-usage-disconnect = Usa /mcp disconnect <server>
mcp-disconnect-error = No se pudo desconectar el MCP '{ $name }': { $error }
mcp-usage-restart = Usa /mcp restart <server>
mcp-restart-error = No se pudo reiniciar el MCP '{ $name }': { $error }
mcp-resources-fetch-error = No se pudieron leer los resources MCP: { $error }
mcp-prompts-fetch-error = No se pudieron leer los prompts MCP: { $error }
