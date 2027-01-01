# Blazer TUI — Español
# ==============================================================================
# Nav / Header
# ==============================================================================
app-title = BLAZER
bar-subscription = suscripción
no-session = Sin sesión
mode-chat = 💬 chat
mode-ask = ✋ ask
mode-edit = ✍ edit
mode-auto = ⚡ auto
mode-yolo = 🔥 yolo
mode-plan = 📋 plan
# La línea corta bajo el cuadro de escribir: el modo en vigor y la tecla que lo
# cambia (07-12). Entre paréntesis, como la pista de Claude Code.
mode-line-hint = (Shift+Tab para cambiar)
exit-prompt = ⚠  Presiona Ctrl+C de nuevo para salir  ⚠
cancel-hint = (Esc para cancelar)
esc-again-to-clear = Esc otra vez para limpiar
queue-count = { $count } en cola

# ==============================================================================
# Status
# ==============================================================================
status-starting = Starting
status-ready = Listo
status-connected = Conectado
status-generating = Generando…
status-queued-local = En cola por el modelo local
status-reasoning = Razonando…
status-subagent-done = Subagente terminado
status-subagent-failed = Subagente caído
status-error = Error
status-offline = Modo offline activo

# P5 (lotes 105, 105c y 105d): la jaula es de `auto`, el modo donde decide el
# revisor y la persona apenas interviene; `yolo` va sin jaula, como en los demás
# harnesses, y no se le avisa de nada. Cuando la jaula no se puede, la sesión lo
# dice una vez y /status lo recuerda, con el motivo que es verdad en la máquina:
# en Linux falta bwrap (o no arranca); en Windows y macOS no hay jaula en esa
# plataforma, y la frase lo dice en vez de mandar a nadie a instalar nada. Las
# dos primeras son las del encargo, palabra por palabra.
#
# `status-jail-no-platform` es el estado propio de una plataforma sin jaula
# (lote 197, decisión 12): no es «falta bwrap» ni una jaula apagada, y habla de
# los dos modos a la vez porque en esa máquina ninguno de los dos aísla.
auto-jail-missing = No encuentro bwrap: en AUTO los comandos corren sin aislar.
auto-jail-cannot-start = bwrap no arranca en esta máquina: en AUTO los comandos corren sin aislar.
auto-jail-no-platform = En { $platform }, AUTO no aísla los comandos: corren con tus permisos; el revisor sigue mirando lo arriesgado.
status-auto-jail = Jaula de AUTO: activa (bwrap) · la carpeta se escribe, el resto se lee, sin llaves y con red; git y gh que hablan con el remoto corren fuera
status-auto-jail-missing = Jaula de AUTO: no — no encuentro bwrap: los comandos corren sin aislar
status-auto-jail-cannot-start = Jaula de AUTO: no — bwrap no arranca aquí: los comandos corren sin aislar
status-jail-no-platform = En { $platform } no hay jaula: ni auto ni yolo aíslan; los comandos corren con tus permisos
status-auto-jail-off = Jaula de AUTO: apagada a mano (BLAZER_AUTO_JAIL=off)

# /status: ¿lleva revisor el modo auto y cuántos bloqueos acumula la sesión?
status-auto-reviewer = Revisor del modo auto: sí ({ $model }) · bloqueos de la sesión: { $blocks }
status-auto-reviewer-none = Revisor del modo auto: no · las acciones de riesgo alto te preguntan a ti, como en edit · bloqueos de la sesión: { $blocks }

# El retrato de /status (app_status_modal.rs). El relleno de las columnas
# ({s:<11}, {label:<16}) es maquetación y vive en el código, no en el catálogo.
status-modal-title = /status — detalle de la sesión
status-row-model = Modelo
status-row-provider = Proveedor
# El interruptor del lote 163, dicho en voz alta. Una sesión cuyo proveedor se
# apagó se rechaza, no se mueve a otro sitio, así que esta fila no promete nada
# que no vaya a pasar; una ruta que cayó nombra quién responde en su lugar,
# porque el fallback es del servidor y si no, es silencioso.
status-provider-disabled = El proveedor { $provider } está desactivado: el próximo turno se rechaza hasta que lo actives en Ajustes → Proveedores.
status-route-disabled = Ruta { $route }: { $provider } está desactivado, así que responde { $instead }.
status-row-mode = Modo
status-row-ws-chat = WS chat
status-row-config = Config
status-row-notices = Avisos
# Apagados de fábrica (decisión 6.4, lote 219). Encendidos, la fila dice qué
# cubren las tres casillas y el umbral, y `/status notify` los cambia.
status-notices-on = encendidos · { $coder } · { $long } · { $permissions } · desde {$secs} s · `/status notify` los cambia
status-notices-off = apagados · `/status notify on` los enciende
status-notices-coder = trabajos del Coder
status-notices-long = tareas largas
status-notices-permissions = permisos y preguntas
# `/status notify`
status-notify-usage = Uso: `/status notify [on|off]`, `/status notify coder|largas|permisos [on|off]` o `/status notify segundos <n>`.
status-notify-changed = Avisos: { $state }.
status-notify-state-on = encendidos
status-notify-state-off = apagados
status-notify-unknown = No conozco ese ajuste de avisos. { $usage }
status-notify-seconds = Las tareas largas son las de { $secs } s o más.
status-notify-failed = No se pudo guardar: { $error }
status-row-person = Persona
# La persona se escribió sus instrucciones y su tono (lote 156): la fila dice lo
# que el turno siguiente va a llevar, leído del mismo sitio que el prompt.
status-person-none = sin instrucciones ni tono
status-person-instructions = instrucciones escritas ({ $chars } caracteres)
status-person-instructions-none = sin instrucciones
status-person-tone = tono: { $tone }
status-person-tone-default = por defecto
status-person-axis-warmth = calidez
status-person-axis-enthusiasm = entusiasmo
status-person-axis-emoji = emoji
status-person-axis-structure = encabezados y listas
status-row-folder = Carpeta
status-row-session = Sesión
status-row-context = Contexto
status-source-provider = del proveedor
status-source-tokenizer = tokenizador del modelo
status-source-corrected = corregido
status-source-estimated = estimado
status-context-value = { $used } / { $max } ({ $pct }%) · { $source }
status-breakdown-system = sistema (est.)
status-breakdown-system-provider = sistema (proveedor)
status-breakdown-system-tokenizer = sistema (tokenizador)
status-breakdown-system-corrected = sistema (corregido)
status-breakdown-tools = herramientas (est.)
status-breakdown-conversation = conversación
status-breakdown-free = libre
status-until-compaction = hasta la compactación
status-compaction-value = { $free } (compacta a { $trigger })
status-row-windows = Ventanas
status-windows-none = este proveedor no publica consumo
status-row-cache = Caché
status-cache-read = lectura { $value }
status-cache-write = escritura { $value }
status-cache-tokens = { $tokens } tok
status-cache-unknown-full = desconocida — nadie la ha reportado aún
status-cache-unknown-partial = desconocida — algún turno no la reportó
status-row-calls = Llamadas

# Las piezas del servidor (diseño del 07-12, paso 2): lo que el servidor puede
# tener encendido por su cuenta, y por qué una no lo está. El texto del motivo
# lo escribe el servidor; aquí solo van los nombres, los estados y el enlace.
status-row-pieces = Piezas
pieces-row = { $name } · { $state }
pieces-state-on = encendida
pieces-state-off = apagada
pieces-state-broken = caída
pieces-state-no-key = sin clave
pieces-turns-on = enciende { $what }
pieces-capability-coder = el coder
pieces-capability-exec = ejecutar órdenes
pieces-capability-run = ejecutar fragmentos
pieces-capability-youtube = YouTube
pieces-capability-storage = el almacenamiento
pieces-capability-contacts = los contactos
pieces-capability-github = GitHub
pieces-capability-figma = Figma
pieces-restart-restarted = se reinició
pieces-restart-failed = se reinició y no volvió
pieces-restart-unavailable = no se puede reiniciar: falta { $env }
# P11 — anuncio temprano del nombre de la tool: el modelo está
# escribiendo un tool_call pero la petición completa aún no llega. La
# status bar muestra "Preparando swarm_spawn…" para que el usuario
# sepa que el agente no está atascado pensando.
tool-preparing = Preparando { $tool }…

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
tool-command-more-lines = (+{ $count } líneas más)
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

# El estado de una herramienta en su tarjeta (app_tool_approval.rs).
tool-status-success = Correcto
tool-status-error = Error
tool-status-running = En curso
tool-status-awaiting-approval = Esperando aprobación
tool-status-pending = Pendiente
tool-status-rejected = Rechazado

# La cabecera y las columnas del modal de detalle de una herramienta (tools_ui.rs).
tool-modal-file = Archivo:
tool-modal-original = Original
tool-modal-new = Nuevo
tool-modal-new-file = Archivo Nuevo

# ==============================================================================
# Portapapeles
# ==============================================================================
clipboard-copied = Copiado
clipboard-copy-failed = No se pudo copiar
# Lote 138: leer el portapapeles puede tardar (una imagen grande, un `wl-paste`
# que arranca); a partir de 300 ms el compositor dice qué está haciendo, y si la
# lectura no vuelve nunca lo dice y deja de esperar. Lote 205: al rendirse, el
# Enter que esperaba detrás no manda nada; lo escrito sigue en la caja.
paste-in-progress = Pegando…
paste-gave-up = El pegado no llegó: el portapapeles no ha contestado. Lo escrito sigue en la caja y no se ha mandado nada.

# ==============================================================================
# ChatGPT link (app_chatgpt_modal.rs)
# ==============================================================================
chatgpt-title = ChatGPT
chatgpt-modal-title = Vincular ChatGPT
chatgpt-server-line = servidor · { $url }
chatgpt-linked-badge = ● Cuenta vinculada
chatgpt-linked-detail = La credencial vive en el servidor y sobrevive a los deploys.
chatgpt-pending-go = Ve a  { $uri }
chatgpt-pending-code-intro = e introduce este código:
chatgpt-pending-waiting = Esperando a que lo apruebes… (r para refrescar)
chatgpt-assist-both = Navegador abierto · código copiado al portapapeles.
chatgpt-assist-browser = Navegador abierto · pulsa c para copiar el código.
chatgpt-assist-code = Código copiado · pulsa o para abrir el navegador.
chatgpt-assist-hint = Pulsa c para copiar y o para abrir el navegador.
chatgpt-pending-can-close = Puedes cerrar: el servidor sigue esperando.
chatgpt-needs-push = Este servidor usa el inicio de sesión oficial y todavía no tiene credencial. El inicio tiene que terminar en el navegador de esta máquina y viajar al servidor:
chatgpt-needs-push-detail = Pulsa c para copiar la orden y ejecútala aquí. El servidor pone su propio identificador de máquina y renueva la sesión desde entonces.
chatgpt-expired = El código caducó sin aprobarse.
chatgpt-unlinked = Sin vincular.
chatgpt-unlinked-detail = Es distinto de una clave de API: otro endpoint y otra factura.
chatgpt-keys-linked = d desvincular · r refrescar · esc cerrar
chatgpt-keys-pending = c copiar código · o abrir navegador · r refrescar · esc cerrar
chatgpt-keys-needs-push = c copiar la orden · r refrescar · esc cerrar
chatgpt-keys-unlinked = ⏎ vincular · r refrescar · esc cerrar
chatgpt-assist-done = Navegador abierto y código copiado.
chatgpt-assist-no-code = Navegador abierto, pero no se pudo copiar el código. Pulsa c para reintentar.
chatgpt-assist-no-browser = Código copiado, pero no se pudo abrir el navegador. Pulsa o para reintentar.
chatgpt-assist-nothing = No se pudo abrir el navegador ni copiar el código. Usa c y o para reintentar.
chatgpt-code-copied = Código copiado.
chatgpt-code-copy-failed = No se pudo copiar el código.
chatgpt-command-copied = Orden copiada.
chatgpt-command-copy-failed = No se pudo copiar la orden.
chatgpt-browser-opened = Navegador abierto.
chatgpt-browser-failed = No se pudo abrir el navegador.
chatgpt-error-unknown = error desconocido
chatgpt-response-unrecognized = respuesta del servidor no reconocida
# La vinculación de ChatGPT en modo directo (app_chatgpt_direct.rs): navegador y
# callback local. Se entra por /provider, la fila de la cuenta de ChatGPT.
chatgpt-direct-callback-title = Cuenta vinculada
chatgpt-direct-callback-body = Ya puedes volver a la terminal.
chatgpt-direct-callback-timeout = se agotó la espera del navegador
chatgpt-direct-callback-no-code = el navegador no devolvió ningún código
chatgpt-direct-bind-failed = No se pudo escuchar en localhost:{ $port }: { $error }. Si ya hay un inicio de sesión a medias, ciérralo y reinténtalo.
chatgpt-direct-open-failed-copied = No se pudo abrir el navegador. La URL se copió al portapapeles, pero este intento ya se cerró para no dejar el puerto { $port } ocupado. Vuelve a intentarlo desde /provider (la fila de la cuenta de ChatGPT); si no se abre, pega enseguida la URL copiada.
chatgpt-direct-open-failed = No se pudo abrir ni copiar la URL. Vuelve a intentarlo desde /provider y abre esta dirección mientras el intento siga activo:
chatgpt-direct-cancelled = Vinculación cancelada: { $error }
chatgpt-direct-callback-invalid = Respuesta del navegador no válida: { $error }
chatgpt-direct-state-mismatch = La respuesta no corresponde a esta petición; no se ha guardado nada.
chatgpt-direct-exchange-failed = No se pudo canjear el código: { $error }
chatgpt-direct-rejected = El proveedor rechazó el código (HTTP { $status }): { $body }
chatgpt-direct-token-unreadable = Respuesta de token ilegible: { $error }
chatgpt-direct-store-open-failed = Vinculada, pero no se pudo abrir el almacén: { $error }
chatgpt-direct-linked = Cuenta de ChatGPT vinculada en esta máquina.
chatgpt-direct-save-failed = Vinculada, pero no se pudo guardar: { $error }
chatgpt-official-bind-failed = No se pudo abrir un puerto libre en 127.0.0.1: { $error }. Vuelve a intentarlo desde /provider.
chatgpt-official-linked = Cuenta de ChatGPT vinculada en esta máquina con tu plan (inicio de sesión oficial).

# ==============================================================================
# Historial de la caja de texto (app_input.rs)
# ==============================================================================
history-hint-title = Historial
history-hint-held-up = Suelta ↑ y púlsalo otra vez para recuperar un mensaje anterior. Sustituiría lo que estás escribiendo.
history-hint-held-down = Suelta ↓ y púlsalo otra vez para avanzar en el historial. Sustituiría el mensaje actual.

# ==============================================================================
# Session picker
# ==============================================================================
session-picker-title = Sesiones
session-delete-arm = Ctrl+D otra vez para borrar «{ $title }». Cualquier otra tecla cancela.
session-deleted = Sesion borrada: { $title }
session-delete-failed = No se pudo borrar la sesion: { $error }
session-delete-active = No puedes borrar la sesion abierta. Cambia a otra primero.
session-delete-running = Esa sesion tiene un agente trabajando. Espera a que termine o cancelala antes de borrarla.
session-delete-elsewhere = Esa sesion esta abierta en otra ventana de Blazer. Cierrala alli antes de borrarla.
session-delete-remote = Esa sesion es de otro equipo: se borra donde vive, no desde aqui.
session-picker-elsewhere = en otra ventana
session-picker-remote-away = sin conexión
session-read-only-send = Esta sesion se esta ejecutando en otra ventana de Blazer. Aqui solo puedes leerla; tu texto sigue en el campo.
session-open-elsewhere = La sesión { $session } está abierta en otra ventana ({ $detail }): esta no escribe en ella.
session-open-elsewhere-plain = La sesión { $session } está abierta en otra ventana: esta no escribe en ella.
session-owner-failed = No puedo bloquear esta sesion: { $error }
status-session-elsewhere = En otra ventana
status-session-on-machine = En { $machine }
session-delete-nothing = No hay ninguna sesion seleccionada.
session-rename-hint = renombrar
session-rename-save-hint = Enter guardar
session-rename-cancel-hint = Esc cancelar
session-rename-nothing = No hay ninguna sesion seleccionada.
session-rename-remote = Esa sesion es de otro equipo: su titulo se cambia alli, no desde aqui.
session-rename-empty = El titulo no puede quedar vacio.
no-saved-sessions = No hay sesiones guardadas. Usa /new para crear una.
no-saved-sessions-only-mcp = No hay conversaciones tuyas: las { $count } de este proyecto son agentes del MCP, y se ven con agent_list.
no-title = Sin título
session-loaded = Sesión cargada: { $title }

# ==============================================================================
# Chat render
# ==============================================================================
you-label = You
blazer-label = Blazer
detecting-tool = Detectando herramienta…
allow-once = Permitir una vez
allow-session = Permitir en esta sesión
no-explain = No, y te digo por qué
# La tarjeta de `env_request` (lote 223): el permiso es una variable y no una
# herramienta, así que las opciones hablan de ella.
env-allow-yes = Sí
env-allow-always = Siempre
# La tarjeta de un comando que pide salir de la jaula de `auto`.
jail-exit-once = Una vez, fuera de la jaula
jail-exit-always = Siempre en este proyecto: { $command }
env-allowed-always = «{ $name }» pasará al agente en cada conversación desde ahora. Guardado en { $path }
env-allow-save-failed = «{ $name }» pasa en esta conversación, pero no se pudo guardar para siempre: { $error }
your-response = Tu respuesta
other-response = Otra respuesta
pending = Pendiente

# ==============================================================================
# Errors / System messages
# ==============================================================================
llm-not-configured = LLM no configurado. Opciones:\n{ $hint }
llm-not-configured-short = LLM no configurado: { $error }
server-connect-failed = Problema con el server: { $error }
server-auth-missing = HTTP 401: el server está accesible, pero esta TUI no tiene credenciales. Ejecuta /login <usuario> <contraseña>.
server-auth-rejected = HTTP 401: el server rechazó la credencial guardada o ha caducado. Ejecuta /login <usuario> <contraseña> para renovarla.
server-toast-title = Servidor
server-restarting-bar = servidor reiniciándose, reintento en { $secs } s
server-restarting-hold = El servidor se está reiniciando. Tu mensaje queda guardado y sale solo en cuanto vuelva (próximo intento en { $secs } s).
server-turn-cut = El servidor se reinició a mitad del turno y el turno se cortó. Lo que llevaba está arriba; el servidor vuelve en unos { $secs } s y tu siguiente mensaje sale solo.
server-subagent-turn-cut = El servidor se reinició a mitad del turno y este subagente quedó cortado. Lo que llevaba está arriba.
server-back = El servidor ha vuelto tras { $secs } s.
create-config-hint = Crea blazer-client.toml, ~/.blazer/client.toml o blazer-server.toml
compact-failed = No se pudo compactar automáticamente: { $error }
generation-cancelled = Generación cancelada por el usuario.
queue-goes-out = Esc cortó el turno: lo que había en cola sale ahora, en su orden.
queue-recovered-all = Mensajes devueltos al cuadro de entrada: { $count }.
queue-nothing-recoverable = No había ningún mensaje tuyo que recuperar: en la cola solo quedan comandos.
queue-recovered = Primer elemento de la cola recuperado en el input para editarlo.
queue-promoted = ⚡ Adelantado: lo leerá en el siguiente paso.
queue-demoted = ⏳ Devuelto al final: se entregará cuando el agente termine su turno.
queue-cannot-promote = No se puede adelantar: el turno está acabando; saldrá enseguida.
reminder-failed = No se pudo enviar el recordatorio (el agente no está activo).
no-active-session = Sin sesión activa
session-resume-failed = No se pudo reanudar la sesión '{ $id }': { $error }
session-load-failed = No se pudo cargar la sesión '{ $id }'
shell-exited = Shell '{ $id }' exited (code { $code }).
supershell-dropped = SuperShell: { $count } events dropped (lagged)
supershell-waiting = [SuperShell '{ $id }' is waiting for input. Prompt: '{ $prompt }'. Use SuperShellWrite to respond or ask the user.]

# ==============================================================================
# Startup / Connection
# ==============================================================================
client-ready = Blazer listo.  { $hint }
client-offline-badge = sin conexión
client-server-no-backend = sin backend: { $error }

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
# The old menu's flat `help-*` rows lived here. The help of 03-12 draws from
# `help_entries()` (modals/mod.rs) with `help-cmd-*`, `help-key-*` and
# `help-concept-*` keys, so those rows could not reach any screen.

# ==============================================================================
# Provider picker
# ==============================================================================
provider-custom = Proveedor personalizado…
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
agent-name = Nombre
agent-description = Descripción (opcional)
agent-system-prompt = Prompt de sistema
agent-base = Base
agent-provider = Proveedor (opcional)
agent-max-iterations = Máximo de iteraciones
agent-recommended-model = Modelo recomendado
agent-cancel = Cancelar
agent-save = Guardar
agent-delete = Borrar
agent-new = Nuevo agente
agent-error-name-required = El nombre no puede estar vacío
agent-error-name-format = El nombre '{ $name }' no se puede usar como identificador
agent-error-name-collision = '{ $name }' es un tipo de agente incorporado; elige otro nombre
agent-error-name-exists = Ya existe un perfil con el identificador '{ $name }'
agent-error-base-required = La base es obligatoria
agent-error-base-not-found = La base '{ $base }' no es un tipo de agente incorporado
agent-error-provider-not-found = El proveedor '{ $provider }' no está en el catálogo
agent-error-provider-not-in-runtime = El proveedor '{ $provider }' no existe en este runtime. Disponibles: { $available }
agent-form-title-new = Nuevo perfil de agente
agent-form-title-edit = Editar perfil de agente
agent-form-name = Nombre (obligatorio)
agent-form-name-readonly = Nombre (solo lectura al editar)
agent-form-base = Base (obligatorio) — ←/→ para cambiar
agent-form-provider = Proveedor (opcional) — ←/→ para cambiar
agent-form-model = Modelo (opcional) — ←/→ para cambiar
agent-form-model-free = Modelo (opcional, texto libre — sin lista de modelos)
agent-form-description = Descripción (opcional)
agent-form-system-prompt = Prompt de sistema (opcional)
agent-form-reasoning-effort = Esfuerzo de razonamiento (opcional) — ←/→ para cambiar
agent-form-max-iterations = Máximo de iteraciones (opcional, entero)
agent-form-help-name = El nombre con el que llamarás a este perfil. Ej.: barato-multiusos
agent-form-help-base = El tipo de agente del que parte: sus herramientas y sus reglas.
agent-form-help-provider = Quién presta el modelo. «(heredar)» usa el proveedor de esta sesión.
agent-form-help-model = Qué modelo usa. «(heredar)» usa el modelo por defecto del proveedor.
agent-form-help-description = Para qué sirve el perfil; sale en la lista, para reconocerlo.
agent-form-help-system-prompt = Instrucciones extra que este perfil añade al agente. Ej.: «contesta siempre corto».
agent-form-help-reasoning-effort = Cuánto piensa antes de contestar. «(heredar)» no fija nada.
agent-form-help-max-iterations = Tope de pasos de trabajo antes de parar. Vacío: sin tope.
agent-form-footer-nav = [Tab] siguiente · [Shift+Tab] anterior
agent-form-footer-pick = [↑↓] elegir · escribe para filtrar · [Esc] limpiar
agent-form-footer-save = [Enter] guardar · [Esc] cancelar
agent-form-inherit = (heredar)
agent-form-none = (ninguno)
agent-form-list-title = Perfiles de agente
agent-form-list-empty = No hay perfiles. Pulsa [n] para crear el primero.
agent-form-list-filter = Filtrar
agent-form-list-no-match = Ningún perfil coincide con lo que buscas.
agent-form-list-count = { $count } perfil(es) definidos
agent-form-list-footer = [n] nuevo  [d] borrar  [e]/[Enter] editar
agent-form-list-footer-filter = escribe filtrar  [⌫] borra  [↑↓] navegar  [Esc] cerrar
agent-delete-confirm-question = ¿Borrar el perfil '{ $name }'?
agent-delete-confirm-body = Esto quita la sección [agents.<name>] de tu configuración.
agent-delete-confirm-keys = [Y] confirmar    [N]/[Esc] cancelar
agent-delete-confirm-title = Borrar perfil
agent-edit-load-failed = No se pudo cargar el perfil '{ $name }': { $error }
agent-list-read-failed = /agents: no se pudo leer { $path }: { $error }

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
provider-selected-without-key = Provider { $provider } activado SIN API key. Verás solo lo que sirva sin credenciales; si hace falta una, te la pediré al primer intento.
provider-api-key-required-server = El provider del server necesita su API key: vuelve a abrir el selector y escríbela.
provider-needs-api-key = { $provider } sí necesita API key. Escribe /provider { $provider } para introducirla.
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
provider-custom-validation-inline-key-required = El modo clave inline necesita una API key.
provider-custom-validation-env-required = El modo env necesita una variable de entorno.
provider-custom-added-activated = Proveedor '{ $id }' añadido y activado: { $url } ({ $model })
provider-custom-added-no-model = Proveedor '{ $id }' añadido sin modelo: { $url }. Elige uno con /provider y /model.
provider-custom-save-error = No se pudo guardar: { $error }
provider-no-model = sin modelo
provider-none = sin proveedor
provider-custom-description = Configurar endpoint, modelo y autenticacion
provider-server-subtitle = Server { $url }
provider-server-backend-read-error = No se pudo leer el backend del server: { $error }
provider-no-default-model = sin modelo por defecto
# El selector de providers (modals/mod.rs): las insignias de cada fila, el
# formulario de provider personalizado y el paso de la API key.
provider-badge-custom = PERSONALIZADO
provider-badge-add = AÑADIR
provider-badge-active = ACTIVO
provider-badge-connected = CONECTADO
provider-badge-no-key = SIN CLAVE
# Lote 163: un proveedor apagado conserva su fila aquí y en ningún otro sitio,
# para que el interruptor se pueda volver a encontrar. La insignia dice cuál es.
provider-badge-disabled = DESACTIVADO
provider-disabled-toggle-off = Proveedor '{ $id }' desactivado. Su clave y todos sus ajustes siguen donde estaban.
provider-disabled-toggle-on = Proveedor '{ $id }' vuelve a estar activo.
provider-disabled-toggle-error = No se pudo cambiar el interruptor: { $error }
# Lote 205: la misma regla que el servidor, con la misma salida. Apagar el
# último proveedor encendido deja cada turno contra un servicio sin credencial.
provider-disabled-toggle-last = No se puede desactivar el último proveedor: añade otro, o bórralo.
provider-custom-auth-none = sin clave
provider-custom-auth-inline = clave inline
provider-custom-auth-env = variable de entorno
provider-custom-format-openai = Compatible con OpenAI (Chat Completions)
provider-custom-format-responses = OpenAI Responses
provider-custom-format-anthropic = SDK de Anthropic
provider-custom-field-id = ID del proveedor (obligatorio)
provider-custom-field-label = Nombre visible (opcional)
provider-custom-field-base-url = URL base del endpoint (obligatoria)
provider-custom-field-model = Modelo inicial (opcional: elige luego)
provider-custom-field-format = Formato - <-/-> para cambiar
provider-custom-field-auth = Autenticación - <-/-> para cambiar
provider-custom-field-api-key = API key inline
provider-custom-field-api-key-inactive = API key inline (inactiva)
provider-custom-field-api-key-env = API key (variable de entorno)
provider-custom-field-api-key-env-inactive = API key (variable de entorno, inactiva)
provider-custom-keys = [Tab] siguiente  [Shift+Tab] anterior  [<-] [->] cambiar  [Ctrl+K] ver clave  [Enter] guardar  [Esc] cancelar
provider-api-key-prompt = Provider: { $label }  ({ $id })\nPega tu API key y pulsa Enter{ $env }
provider-api-key-env-alt = o bien: export { $var }=<tu-key>
provider-api-key-title = API Key
provider-api-key-title-visible = API Key (visible)
provider-api-key-keys = [Enter] Guardar y activar  [Tab] Mostrar/ocultar  [Esc] Cancelar
provider-chatgpt-label = ChatGPT (suscripción)
provider-chatgpt-detail-link = Vincula tu cuenta — sin clave de API
provider-chatgpt-detail-linked = Cuenta vinculada · sin clave de API
provider-chatgpt-detail-link-browser = Vincula tu cuenta — abre el navegador, sin clave de API
provider-picker-subtitle-direct = Modo directo
provider-custom-error-no-home = no se encuentra ~/.blazer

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
server-model-output-error = server returned { $status }
server-http-status = HTTP { $status }

# /server — what it is connected to, and how to change it. The `ws:` URL and the
# config path live in /status.
cmd-server-connection-direct = Conexión: directo
cmd-server-connection-server = Conexión: server · { $url }
cmd-server-saved-unused = Servidor guardado: { $url } (sin usar ahora)
cmd-server-saved-none = Servidor guardado: — (todavía no hay ninguna dirección)
cmd-server-provider = Proveedor: { $provider }
cmd-server-model = Modelo: { $model }
cmd-server-hint-on = /server on            conectar a ese servidor
cmd-server-hint-url = /server <dirección>   conectar a otro y guardarlo
cmd-server-hint-direct = /server direct        volver a directo
cmd-server-hint-first = /server <dirección>   conectar con un servidor la primera vez
cmd-server-no-url = No hay ninguna dirección de servidor guardada. Usa /server <http://host:8080> la primera vez; después basta con /server on.
cmd-server-connected = Conectado a { $url }
cmd-server-connect-failed = No puedo conectar con { $url }: { $error }
cmd-server-failed-saved = La dirección queda guardada, pero sigues en directo. Cuando el servidor esté levantado, /server on conecta con ella.
cmd-server-failed-kept = No he cambiado nada: lo que había sigue en pie. Comprueba que el servidor está levantado y que la dirección es correcta.
cmd-server-direct-on = Conexión: directo
cmd-server-direct-saved =  · el servidor { $url } queda guardado sin usar
cmd-server-direct-error = No se pudo cambiar a modo directo: { $error }
cmd-server-save-error = No se pudo guardar la dirección: { $error }
cmd-server-next-turn =  ·  se aplica en el siguiente turno (la generación en curso sigue con lo anterior)
cmd-server-access-status-off = Cloudflare Access: sin token de servicio. Si el servidor está detrás de una aplicación de Access, «/server access <client-id>» lo da de alta: el id queda en client.toml y el secreto en el almacén de claves.
cmd-server-access-status-on = Cloudflare Access: token de servicio en uso (id { $id }). Todas las llamadas al servidor lo llevan.
cmd-server-access-status-no-secret = Cloudflare Access: id { $id } guardado, pero falta el secreto. «/server access { $id }» lo vuelve a pedir.
cmd-server-access-saved = Cloudflare Access: id { $id } guardado en { $path }. Escribe ahora el secreto en el campo privado; no se guarda en el toml ni se vuelve a mostrar.
cmd-server-access-intro = Escribe o pega el secreto del token de servicio de Cloudflare Access (el que creaste con el id { $id }). Se ve como puntos.
cmd-server-access-off = Cloudflare Access: token borrado. Las llamadas al servidor ya no lo llevan.
cmd-server-access-error = Cloudflare Access: no se pudo guardar: { $error }

# ==============================================================================
# Model picker (app_model_picker.rs)
# ==============================================================================
model-picker-no-models = sin modelos todavía: refresca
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
# Lote 195: cada selector ofrece los modelos de su tipo. Un modelo que nadie
# describe sale en el de chat, marcado, en vez de esconderse.
model-picker-kind-unknown = tipo desconocido
model-picker-hidden-by-kind = { $count } de otro tipo · Ctrl+A los enseña
model-kind-chat = chat
model-kind-image = imagen
model-kind-video = vídeo
model-kind-speech = voz
model-kind-embedding = embeddings
model-kind-transcription = transcripción
model-picker-effort-model = modelo

# ==============================================================================
# Input area
# ==============================================================================
input-title = Mensaje
input-title-search = historial: { $query }
input-title-answer = Respuesta a la pregunta
input-title-reminder = Ya (recordatorio)
input-title-while-busy = Mensaje · Enter: al final · Ctrl+Enter: ya
input-title-while-busy-prefix = Mensaje · Enter: al final · !reminder: ya
# Ctrl+S: la marca corta junto al input cuando hay un mensaje aparcado, y los
# tres avisos del atajo (app_stash.rs).
input-stash-mark = · aparcado
stash-saved = Mensaje aparcado. Ctrl+S en el cuadro vacío lo recupera.
stash-replaced = Mensaje aparcado; el que había se ha sustituido.
stash-nothing-to-park = No hay nada que aparcar ni nada aparcado: escribe algo y Ctrl+S lo guarda aparte.
reminder-label = Recordatorio
recap-label = Resumen
recap-generating = Generando recap con { $model }…
recap-too-short = Aún no hay conversación suficiente para resumir.
recap-error = No se pudo generar el resumen: { $error }
# `/review` (app_review.rs): el aviso mientras el modelo lee el diff y el fallo
# cuando no lo pudo leer. La respuesta en sí llega como mensaje normal del
# asistente, sin tarjeta.
review-start = Revisando el diff del repositorio con { $model }…
review-error = No se pudo revisar el diff: { $error }
cost-title-month = Gasto de { $month }
cost-total = Total: { $cost } en { $calls } llamadas · entrada { $input } (caché { $hit }) · salida { $output }
# Las dos líneas de la tabla de /cost (app_spend.rs). Las columnas se rellenan
# en el código ({:<18}, {:>6}…) para que las cifras no se desalineen: aquí solo
# van las palabras que hay entre ellas.
cost-call-line = { $time }  { $model } in { $input } caché { $hit }  out { $output }  { $latency }  { $cost }
cost-row-line = { $key } { $calls } in { $input } caché { $hit } out { $output }  { $cost }{ $unknown }
cost-by-model = Por modelo
cost-by-day = Por día
cost-empty = Aún no hay llamadas apuntadas en { $month }. El libro se llena desde ahora, con cada respuesta del modelo.
cost-unpriced = +? { $n } llamadas sin precio conocido: el total real es mayor.
cost-unpriced-help = Para poner un precio a mano, edita ~/.blazer/prices.json (o BLAZER_PRICE_BOOK); formato y ejemplo en docs/spending.md.
# Encargo 269: cuales son las llamadas sin precio, y que las de plan o locales no lo son.
cost-unpriced-which = Sin precio conocido: { $list }
cost-unpriced-more = (y { $n } más)
cost-subscription = { $n } llamadas incluidas en la suscripción: no tienen precio por token.
cost-subscription-word = incluido
cost-estimated = ~ { $n } llamadas con coste estimado: es un máximo, el proveedor no dijo cuánto vino de caché.
# Lote 205: la misma marca «~», pero la cifra no es un techo: este modelo cobra
# la escritura de la caché más que la entrada nueva, así que un turno que
# escriba mucho puede salir algo por encima.
cost-approximate = ~ { $n } llamadas con coste aproximado: no es un máximo, este modelo cobra la escritura de la caché más que la entrada nueva.
cost-session-title = Esta sesión: { $calls } llamadas · { $cost } · caché { $hit }
cost-session-empty = Esta sesión aún no tiene llamadas apuntadas.
cost-csv-done = Exportado a { $path } ({ $rows } llamadas).
cost-csv-failed = No se pudo escribir { $path }: { $error }
cost-off = El libro de gasto no está activo en esta ejecución.
cache-note-tools = las definiciones de herramientas cambiaron
cache-note-system = el system prompt cambió
cache-note-message-changed = el mensaje { $index } ({ $role }) cambió
cache-note-message-removed = el mensaje { $index } ({ $role }) desapareció
cache-lost-ours = ⚠ caché perdida por un cambio nuestro: { $why }
cache-lost-theirs = ⚠ caché perdida con el prefijo idéntico: la tiró el proveedor{ $gap }
probe-title = Sondeo de { $provider } · { $model }
probe-unknown = desconocido
probe-label-literal = Precio del proveedor
probe-label-catalog = Catálogo
probe-label-measured = Medida
probe-label-cost = Coste de la llamada
probe-saved = { $n } precios guardados
probe-same = coincide con el proveedor
probe-differs = difiere del proveedor: manda el del proveedor
probe-served-by = sirvió { $name }
probe-first-token = primer token
probe-cost-line = el proveedor dice { $said } · tokens × precio { $calc }
probe-endpoints = Endpoints, del más barato al más caro (entrada / salida por millón · cuantización · disponibilidad · velocidad)
probe-forgot = Olvidados { $n } precios guardados de { $provider }. Vuelve a valer el catálogo.
price-changed = Ha cambiado un precio publicado por el proveedor: { $what }. Los apuntes anteriores del libro no cambian.
probe-busy = Ya hay un sondeo en marcha.
probe-no-model = No hay modelo activo que sondear. Prueba /probe endpoints <modelo>.
probe-direct-only = El sondeo mide el proveedor activo y solo funciona en modo directo. /probe endpoints <modelo> sí funciona en cualquier modo.
probe-started = Sondeando el proveedor… (unos segundos)
probe-label-cache = Caché
probe-cache-yes = sí: la 2.ª llamada leyó { $cached } de { $prompt } tokens ({ $pct }%)
probe-cache-no = no: la 2.ª llamada salió tan fría como la 1.ª (este proveedor no cachea, o no lo dice)
probe-cache-unknown = desconocida: el proveedor no informa de la caché
probe-price-cache = caché { $price }
probe-note-price-book-failed = no se pudo guardar el libro de precios: { $error }
probe-note-openai-only = llamada medida: por ahora solo con proveedores compatibles con OpenAI
input-title-steer = Steer
queue-empty = cola vacía
queue-label-at-the-end = ⏳ Al final
queue-label-at-the-end-server = ⏳ Al final · esperando al servidor
queue-label-now = ⚡ Ya
queue-label-now-when-answered = ⚡ Ya · se leerá cuando contestes
queue-edit-hint = · Alt+↑ ya / al final · Ctrl+T editar · Ctrl+Shift+T recuperar
queue-modal-hint = · espera a que cierres el modal
images-title = Adjuntos
esc-remove-last = Esc quita último
commands-title = Comandos
no-matches = Sin coincidencias
mention-title = @ Adjuntar
mention-server-failed = La biblioteca del servidor no ha respondido
mention-too-many = Un mensaje lleva como mucho 10 archivos; quita alguno antes de añadir otro
mode-picker-title = 🤖 Cambiar Modo

# ==============================================================================
# Mode descriptions
# ==============================================================================
ask-desc = ✋ Ask     - Confirmación UI para cada tool
edit-desc = ✍ Edit    - Lecturas y ediciones auto
auto-desc = ⚡ Auto    - Autónomo; pregunta solo lo peligroso
yolo-desc = 🔥 YOLO    - No pregunta nada (salvo gasto y skills)
plan-desc = 📋 Plan    - Solo lectura y exploración
chat-desc = 💬 Chat    - Pregunta lo que escribe; tus reglas de /permisos mandan

# ==============================================================================
# Chat render (continued)
# ==============================================================================
system-label = · System  { $timestamp }
system-notice-label = · Aviso del sistema  { $timestamp }
thinking-collapsed = ▶ Thinking...
thinking-expanded = ▼ Thinking...
diff-label = [diff]
skill-loaded = Skill cargada
preview-hint = vista previa: { $shown } de { $total } líneas · click en la herramienta para abrir completo
click-diff-hint = click [diff] para ver completo →
edits-proposed = { $count } cambio(s) propuestos ↓
subagent-result-hint = resultado disponible · click [diff] para ver completo
click-preview = [click para previsualizar]
view-image = ver imagen
more-lines-hint = ... { $count } línea(s) más · click [diff] para ver completo
action-required = ⚠ Necesito permiso
input-required = ✋ Necesito tu respuesta
deny-reason-prompt = ↳ ¿Por qué no?
enter-send-esc-cancel = Enter enviar  Esc cancelar
esc-cancel = Esc Cancel
user-question-hint-options = ↑↓ o 1..9 o clic para responder · Enter enviar · Esc cancelar
user-question-hint-freeform = Escribe tu respuesta · Enter enviar · Esc cancelar
user-question-hint-answering = La respuesta se escribe en el cuadro del mensaje · Enter enviar · Esc volver a las opciones
user-question-answer-in-box = escribe la respuesta en el cuadro del mensaje de abajo
user-question-need-answer = Necesito una respuesta antes de continuar.
user-question-place = { $number } de { $total }
user-question-html-preview = Este dibujo es HTML: lo enseña la web, esta pantalla no puede
user-question-hint-several = espacio o el número para marcar · Enter enviar · Esc cancelar
prompt-waiting-hint = Termina de escribir: el aviso se activa al parar · F2 lo activa ya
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
startup-message = Calentando motores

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
# /compact undo: deshace la última compactación de emergencia sin borrar nada del fichero.
compact-undo-no-session = No hay una sesión activa que recuperar.
compact-undo-done = Compactación de emergencia anulada (parte(s) { $parts }). No se ha borrado nada del fichero: la sesión volverá al historial completo la próxima vez que la recargues.
compact-undo-none = No hay ninguna compactación de emergencia pendiente de anular.
compact-undo-failed = No se pudo anular la compactación de emergencia: { $error }
compact-manual-summary = Compactación manual completada.\nSesión origen: { $source }\n\n{ $summary }
compact-session-title = Blazer Session { $time }
# Collapsed one-liner shown on the "--- compactado ---" marker, one per rung.
compact-marker-auto = Sesión compactada · resumen · { $before } → { $after } tokens
compact-marker-micro = Sesión compactada · poda de herramientas · { $before } → { $after } tokens
compact-marker-emergency = Sesión compactada · emergencia · { $before } → { $after } tokens
# Expanded detail shown when the marker is unfolded.
compact-marker-report = Mensajes: { $messages_before } → { $messages_after } · Tokens: { $tokens_before } → { $tokens_after }\n{ $dropped }
compact-marker-error = Fallo: { $error }
# Avisos de compactación: el núcleo manda los datos y cada cliente pone el
# texto en su idioma (lote 260); antes salían como una sola cadena bilingüe.
compact-notice-tail = La compactación conservó enteros los mensajes de la persona y resumió { $count } resultados de herramientas antiguos de la cola a una línea cada uno; el texto completo sigue en el JSONL de la sesión.
compact-notice-summary-cut = La compactación no se aplicó: el resumen se cortó a mitad (finish_reason = «{ $reason }») y la conversación sigue intacta. En un modelo local con ranuras reservadas, la compactación debe ir a la ranura de la conversación, no a la auxiliar.
# Status-bar animation while a compaction is in flight (design point 7).
compacting-label = compactando

# ==============================================================================
# Empty stream diagnostics
# ==============================================================================
turn-failed-title = No se ha podido completar el turno

# Las dos marcas de un turno cortado. El transcript las guarda en inglés porque
# el modelo las lee al volver a la conversación; la fila del mensaje lleva su
# `kind` y aquí se dice en el idioma de la pantalla.
turn-cut-provider = _[Turno cortado: el proveedor falló.]_
turn-cut-output-limit = _[Turno cortado: se agotó la salida.]_

# ==============================================================================
# Errores del proveedor, en el idioma de la pantalla (lote 205, 17.1)
# ==============================================================================
# Las claves las elige `blazer-common` (`provider_error::label_key` y
# `advice_key`): la etiqueta corta de cada clase de fallo y el consejo de lo que
# la persona puede hacer. La web traduce las mismas claves en su `i18n.ts`.
provider-error-label-context = ventana de contexto agotada
provider-error-label-request-too-large = la petición no cabe
provider-error-label-no-first-byte = el proveedor no empezó a contestar
provider-error-label-rate-limit = límite de ritmo o cuota
provider-error-label-subscription = ventana de la suscripción gastada
provider-error-label-key-limit = tope de gasto de la clave
provider-error-label-balance = saldo del proveedor agotado
provider-error-label-auth = no se pudo autenticar
provider-error-label-server = fallo del servidor del proveedor
provider-error-label-other = error del proveedor
provider-error-advice-balance = El saldo de la cuenta del proveedor está agotado: recárgala, o elige otro proveedor o modelo con /model. Reintentar no lo arregla.
provider-error-advice-key-limit = El tope de gasto de esta clave está agotado, no el saldo de la cuenta: sube o reinicia el tope de la clave en el panel del proveedor, o usa otra clave o modelo con /model. Reintentar no lo arregla.
provider-error-advice-rate-limit = El proveedor limita el ritmo: espera un poco o cambia de modelo con /model.
provider-error-advice-rate-limit-wait = El proveedor limita el ritmo: espera { $secs } s o cambia de modelo con /model.
provider-error-advice-request-too-large = La petición es demasiado grande para el proveedor: quita adjuntos (las imágenes viajan dentro de la petición y no cuentan como tokens, así que compactar el texto no lo arregla); si aun así no cabe, compacta con /compact.
provider-error-advice-context = La sesión no cabe en la ventana del proveedor: compacta con /compact o abre otra.
empty-stream-no-output = El modelo no devolvió texto ni herramientas visibles para este mensaje.
empty-stream-duration = duración: { $duration } ms
empty-stream-chunks = chunks: texto { $text } / thinking { $think } / tools { $tools }
empty-stream-diagnostic = diagnóstico: el stream terminó sin deltas ni error explícito del provider.

# ==============================================================================
# Tool activity summary
# ==============================================================================
tool-activity-header = Actividad de herramientas:
tool-activity-more = … { $count } más

# ==============================================================================
# Agent profiles
# ==============================================================================
agent-edit-not-implemented = editar aún no está implementado — usa un editor externo por ahora
agent-deleted = Perfil '{ $name }' borrado
agent-delete-failed = No se pudo borrar: { $error }
agent-max-iterations-invalid = El máximo de iteraciones debe ser un entero positivo
agent-created = Perfil '{ $name }' creado en { $path }
agent-updated = Perfil '{ $name }' actualizado en { $path }
agent-write-failed = No se pudo escribir: { $error }

# ==============================================================================
# Run loop — connection messages
# ==============================================================================
connected-to-server = ✓ Conectado al server — provider: { $provider }, modelo: { $model }
shell-watch-matched = ⚡ Shell '{ $id }' matched watch pattern '{ $pattern }': { $line }
reminder-saved = 📌 Recordatorio en cola para el siguiente paso (no interrumpe el trabajo actual).

# ==============================================================================
# Image attach
# ==============================================================================
attach-file-not-found = Archivo no encontrado: { $path }
attach-clipboard-no-image-linux = No hay imagen en el portapapeles. Copia una imagen y vuelve a intentarlo, o usa /attach /ruta/imagen.png
attach-clipboard-no-image-macos = No hay imagen en el portapapeles (instala pngpaste con brew).
attach-clipboard-no-image-windows = No hay imagen en el portapapeles.
attach-clipboard-error = No se pudo leer el portapapeles: { $error }
attach-save-error = No se pudo guardar la imagen pegada: { $error }
paste-empty-hint = El pegado llegó vacío. Para adjuntar la imagen del portapapeles usa Alt+V (Windows Terminal y VS Code se quedan Ctrl+V).
image-paste-terminal-hint = La terminal se queda Ctrl+V para su propio pegado ({ $terminal }). Usa Alt+V para la imagen, arrastra el fichero a esta ventana o /attach <ruta>.
image-paste-ssh-hint = Esta sesión va por SSH: el portapapeles es el de la máquina remota. Arrastra el fichero a esta ventana o usa /attach <ruta>.
attach-not-supported = /attach no está soportado en este sistema operativo.
attach-not-an-image = /attach no admite { $path }. Acepta imágenes (png, jpg, jpeg, webp, gif), audio (mp3, wav, ogg, flac, m4a) y vídeo (mp4, mov, webm, avi, wmv, mkv). Para otros ficheros, escribe su ruta con @ y el agente la leerá.
attach-too-big = { $path } ocupa { $size } MB y /attach admite hasta { $max } MB: el fichero viaja entero dentro de la petición al modelo.

# ==============================================================================
# Welcome message
# ==============================================================================
welcome-hint = Escribe lo que necesitas en lenguaje natural.\nEscribe / para ver los comandos disponibles.

# Una variable heredada de la herramienta de la que esto creció sigue apuntando
# el catálogo de proveedores. Funciona, y el nombre de Blazer gana cuando están
# las dos; esto lo dice una vez por proceso, porque nada en pantalla enseñaría
# qué fichero ganó.
providers-alias-title = Nombre de variable viejo
providers-alias-body = { $name } apunta el catálogo de proveedores. Su nombre es BLAZER_PROVIDERS_FILE, y gana cuando están las dos: renombra la tuya cuando puedas.

# ==============================================================================
# Sub-agent results
# ==============================================================================
subagent-swarm-member-result = Resultado de un miembro del swarm
subagent-async-result = Resultado de un sub-agente asíncrono
subagent-failed = el sub-agente falló
subagent-tool-failed = Subagente caído
subagent-finished-without-tools = terminó sin usar herramientas
provider-wait = esperando al proveedor: { $secs } s
stopped-while-awaiting-approval = Lo paraste mientras esperaba tu permiso: «{ $tool}» no se ejecutó.
provider-stall-retry = El proveedor no respondió en { $waited }; reintento { $attempt } de { $of }…
provider-stall-retry-untimed = El proveedor no respondió; reintento { $attempt } de { $of }…
agent-status-closing = Cerrando este agente…
agent-status-closed = El coordinador cerró este agente
agent-status-force-closed = Alguien detuvo este agente

# ==============================================================================
# Session picker
# ==============================================================================
session-picker-subtitle = { $count } guardadas para este proyecto
session-picker-mcp-agents = { $count } del MCP, aparte (agent_list)
session-picker-no-preview = Sin resumen
session-picker-read-error = No se pudieron leer las sesiones: { $error }

# ==============================================================================
# Duration formatting
# ==============================================================================
# `humanize_age` (utils.rs): la edad de una sesión en el selector.
duration-now = ahora mismo
duration-unknown = desconocido
duration-seconds-ago = hace { $seconds } s
duration-minutes-ago = hace { $minutes } min
duration-hours-ago = hace { $hours } h
duration-days-ago = hace { $days } d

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
rewind-modal-title = Volver a un mensaje
rewind-subtitle = La conversación, del final hacia atrás: elige dónde vuelves
rewind-nav-hint = ↑↓ navegar · Enter elegir · Esc cerrar
rewind-role-user = tú
rewind-role-assistant = agente
rewind-scope-title = ¿Qué vuelve atrás?
rewind-scope-summary = Volver a la conversación quita este mensaje y los siguientes ({ $count } en total).
rewind-scope-conversation = Solo la conversación
rewind-scope-conversation-and-files = La conversación y los archivos
rewind-scope-files-only = Solo los archivos (la conversación sigue igual)
rewind-scope-hint = ↑↓ elegir · Enter aplicar · Esc volver a la lista
rewind-cut = Conversación cortada: { $count } mensaje(s) fuera.
rewind-files-restored = Archivos restaurados al punto de «{ $file }».
rewind-files-none = Esta sesión no ha tocado ningún archivo: no hay nada que restaurar.
rewind-files-too-early = No hay instantánea de archivos tan atrás: los archivos se quedan como están.
rewind-files-failed = No se pudieron restaurar los archivos: { $error }
rewind-nothing = No hay mensajes a los que volver.
rewind-not-saved = No se cortó nada: no se pudo marcar el fichero de la sesión ({ $error }).
fork-done = Sesión bifurcada: { $title } ({ $id }). La original sigue como estaba.
fork-default-title = Copia de una sesión
fork-failed = No se pudo bifurcar la sesión: { $error }
cmddesc-btw = Preguntar al margen sin tocar la conversación: hereda el contexto y se descarta al volver
btw-name = Margen
btw-title = Margen · { $title }
btw-opened = Margen abierto sobre «{ $title }». Pregunta lo que sea; Esc (o Ctrl+C) vuelve y lo descarta.
btw-already-open = Ya hay un margen abierto: Esc (o Ctrl+C) vuelve y lo descarta. Escribe la pregunta para seguir en él.
btw-needs-conversation = El margen hereda esta conversación, y todavía no hay nada que heredar: habla primero con ella y vuelve a probar.
btw-open-failed = No se pudo copiar la conversación al margen.
btw-mode-line = En el margen · Esc vuelve y lo descarta
btw-mode-line-busy = En el margen · una ranura: la principal espera mientras responde
help-cmd-btw-title = /btw
help-cmd-btw-summary = Preguntar algo al margen: hereda esta conversación y, al volver, se descarta.
help-cmd-btw-detail = Abre una conversación al margen que hereda el historial de esta tal como está ahora. Lo heredado es material de consulta: el margen lee, busca y responde, y no cambia nada salvo que se lo pidas ahí dentro, con el modo de permisos de la sesión. Con `/btw <pregunta>` la pregunta sale al momento; sin argumento la escribes tú, y se pueden dar varias vueltas. Esc (o Ctrl+C) vuelve a la principal y tira el margen: no aparece en la lista de sesiones, no deja nada en el historial de la principal y no gasta su contexto. Con un modelo local comparte su ranura —el prefijo ya está en la caché—, así que mientras el margen responde la principal espera; con un proveedor por API van en paralelo.
tools-title = Interruptores de herramientas
tools-subtitle = Enter enciende o apaga el resaltado · Esc cierra · el navegador y computer-use son de esta sesión y se olvidan al cerrarla
tools-nav-hint = ↑↓ moverse · Enter cambiar · Esc cerrar
tools-state-on = encendido
tools-state-off = apagado
tools-line = { $mark } { $label } — { $state }
tools-label-computer-use = Computer-use (ratón, teclado, capturas)
tools-label-browser = Navegador (Chromium)
tools-label-script = Modo código (run_script)
tools-label-extras = Conectores (YouTube)
tools-label-thinking = Bloque de pensamiento
tools-label-coauthor = Firmar commits como Blazer
coauthor-on = Los commits de esta sesión se firman como Blazer.
coauthor-off = Los commits de esta sesión ya no se firman como Blazer.
coauthor-status-on = Firma de commits como Blazer: encendida.
coauthor-status-off = Firma de commits como Blazer: apagada.
coauthor-status-usage = Uso: /coauthor on | off.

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
sync-title-overwrite = Sync — esa ya está aquí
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
sync-overwrite-question = { $count } conversación(es) de esta copia ya están aquí:
sync-overwrite-replace = Pisarlas con las de la copia
sync-overwrite-rename = Dejarlas y guardar las de la copia con otro nombre
sync-overwrite-cancel = Cancelar: no traer nada
sync-overwrite-footer = [↑/↓] elegir   [Enter] confirmar   [Esc] cancelar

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
sync-pull-cancelled = Cancelado: no se trajo nada y aquí no se tocó ninguna conversación.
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

# Ctrl+clic en un marcador (`[Image 1]`, `[Audio 2]`) o en un chip: el fichero,
# con el programa del sistema. El clic normal sigue abriendo la vista previa de
# la TUI (lote 152, 07-12).
open-no-program = no hay programa para abrir { $path }
open-file-missing = el fichero de { $path } no está en este equipo
# El pie de la caja de adjuntos, junto a «Esc quita último»: el gesto que abre
# el fichero fuera de la TUI.
open-ctrl-click-hint = Ctrl+clic: abrir con el programa del sistema

help-key-ctrl-click-title = Ctrl+clic
help-key-ctrl-click-summary = Abrir el fichero de un adjunto con el programa del sistema.
help-key-ctrl-click-detail =
    Con Ctrl pulsado, un clic sobre `[Image 1]`, `[Audio 2]` o `[Video 3]` —en el cuadro de escritura o en un mensaje— y sobre el chip de un adjunto o de una captura abre el fichero con el programa que el sistema tenga para él: el visor de imágenes, el reproductor, el que sea. El clic normal no cambia: abre la vista previa dentro de la TUI. Si el adjunto vive en el servidor, se descarga antes a un temporal y se abre esa copia. Si no hay con qué abrirlo, el pie lo dice. En una terminal que entiende enlaces (kitty, Windows Terminal, WezTerm) el marcador es además un enlace `file://`, y la propia terminal puede abrirlo por su cuenta.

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
cmd-mode-invalid = Modo '{ $mode }' inválido. Opciones: { $modes }
cmd-mode-desc-chat = 💬 chat: lee solo, pregunta lo demás; tus reglas de /permisos mandan
cmd-mode-desc-ask = ✋ pide confirmación UI para cada tool
cmd-mode-desc-edit = ✍ lecturas y ediciones automáticas; bash/git con revisión UI
cmd-mode-desc-auto = ⚡ autónomo; pregunta solo lo peligroso
cmd-mode-desc-yolo = 🔥 no pregunta nada. Siguen bloqueados al momento: borrar tu home o el proyecto, tocar ~/.ssh, /etc o .git, formatear discos. Gasto y skills siguen pidiendo permiso
cmd-mode-desc-plan = 📋 solo lectura y planificación
cmd-lang-changed-en = Language changed to English.
cmd-lang-changed-es = Idioma cambiado a español.
cmd-lang-current = Current language: { $lang }. Usage: /lang en | /lang es

# ── Control remoto (/remote) ─────────────────────────────────────────────────
cmddesc-remote = Control remoto desde la web: /remote live | off | all | all off
cmddesc-take = Tomar esta sesión para esta ventana o este equipo (/take)
cmd-remote-status-off = Remoto: apagado. «/remote live» ofrece esta sesión; «/remote all» ofrece todas.
cmd-remote-status-live = Remoto: esta sesión está en vivo.
cmd-remote-status-kept = Remoto: con copia. Esta sesión se guarda en el servidor al acabar cada turno.
cmd-remote-status-all = Ajuste global: todas las sesiones se ofrecen («/remote all off» lo quita).
cmd-remote-status-link = Enlace: { $link } · { $url }
cmd-remote-link-up = conectado
cmd-remote-link-retrying = reintentando
cmd-remote-now-live = Remoto: en vivo. Esta sesión ya sale en la web.
cmd-remote-already-live = Esta sesión ya estaba en vivo.
cmd-remote-now-off = Remoto: apagado. La sesión ya no sale en la web.
cmd-remote-was-off = Esta sesión no estaba en remoto.
cmd-remote-all-on = Remoto: todas las sesiones abiertas ({ $count }) en vivo, y las que abras. Guardado en la configuración.
cmd-remote-all-off = Remoto: se dejó de ofrecer todas las sesiones.
cmd-remote-save-failed = No pude guardar el ajuste: { $error }
cmd-remote-no-server = No hay servidor configurado con URL y credencial («/login»): no ofrezco nada. En modo directo también funciona, si hay servidor configurado.
cmd-remote-no-session = No hay ninguna sesión abierta.
cmd-remote-not-owner = Esta sesión la tiene otra ventana: aquí solo se puede mirar.
cmd-remote-now-kept = Remoto: con copia. La sesión ya sale en la web, y su copia se guarda al acabar cada turno.
cmd-remote-copy-refused = Copia no subida: { $reason }. Se deja de subir esta sesión.
cmd-remote-usage = Uso: /remote [live | keep | off | all | all off | folder | archive | delete]
remote-take-usage = Uso: /take  (el «sí» que confirma es /take yes)
remote-released = Esta sesión la ha tomado otro equipo. Aquí queda en solo lectura; lo que había está subido.
remote-lost-ownership = Esta sesión la lleva ahora { $machine }: aquí solo puedes leerla. Lo que no llegó a subirse sigue en este PC: `/fork` lo guarda como sesión nueva, sin mezclarlo con la otra.
remote-copy-opened = Copia de { $machine } traída (última subida: { $uploaded }). Abierta en solo lectura: `/take` para seguir aquí.
remote-copy-opened-no-date = Copia de { $machine } traída. Abierta en solo lectura: `/take` para seguir aquí.
remote-copy-local-kept = Ya había una copia de esta sesión en este PC: se abre en solo lectura y no se baja la de { $machine }, para no pisar lo que no se subió. `/fork` guarda lo de aquí como sesión nueva; después, `/take` trae la del servidor.
remote-copy-download-failed = No se pudo traer la copia de { $machine }: { $error }
remote-copy-ask-folder = La carpeta { $folder } no existe en este PC. ¿En cuál seguimos? `/remote folder <ruta>` con una carpeta que exista. No se crea ninguna sola.
remote-copy-ask-folder-proposed = La carpeta { $folder } no existe en este PC. La propuesta es { $proposed } (`/remote folder` la usa); o di otra con `/remote folder <ruta>`. No se crea ninguna sola.
remote-copy-folder-missing = Esa carpeta no existe en este PC: { $folder }. No se crea sola; di una que exista.
remote-copy-nothing-pending = No hay ninguna copia esperando carpeta.
remote-copy-open-failed = No se pudo abrir la copia: { $error }
remote-take-taken = Sesión tomada: sigue aquí desde el número de dueño { $epoch }.
remote-take-away = { $machine } no está conectada. Lo último que subió es de { $uploaded }. Si tenía trabajo sin subir, se quedará allí aparte. Para seguir aquí: `/take yes`.
remote-take-away-no-date = { $machine } no está conectada y no consta la hora de su última subida. Para seguir aquí: `/take yes`.
remote-take-no-answer = { $machine } no ha soltado la sesión a tiempo. Si está trabajando, espera a que acabe y vuelve a pedirla.
remote-take-busy = Otro equipo ya está pidiendo esta sesión.
remote-take-waiting = Tomando la sesión de { $machine }… esperando al servidor.
remote-take-inflight = Ya se está tomando esta sesión; espera a que conteste el servidor.
remote-take-not-a-copy = Esta sesión no es una copia de otro equipo: no hay nada que tomar.
remote-take-not-open = Abre primero la copia del selector: `/sessions`.
remote-take-nothing = No hay sesión que tomar aquí.
remote-take-failed = No se pudo pedir el control: { $error }
remote-prompt-take-title = Tomar la sesión
remote-prompt-take-question = El otro equipo no está para soltarla. Si tenía trabajo sin subir, se quedará allí aparte.
remote-prompt-take-yes = Sí, traerla aquí (`/take yes`)
remote-prompt-take-no = No, dejarla donde está
remote-prompt-take-left = Nada se ha movido: la sesión sigue en { $machine }.
remote-prompt-folder-title = ¿En qué carpeta seguimos?
remote-prompt-folder-question = La carpeta { $folder } no existe en este PC. Elige una de las que sí existen; no se crea ninguna sola.
remote-prompt-folder-here = Seguir en { $folder }
remote-prompt-folder-manual = Otra carpeta, escrita a mano (`/remote folder <ruta>`)
remote-prompt-keys = ↑↓ elegir · Enter confirmar · Esc cerrar. Las órdenes siguen valiendo.
remote-prompt-closed = Nada cambió. La misma respuesta, escrita: `/take yes` o `/remote folder <ruta>`.
peer-held-notice-title = Mensaje de otra máquina
peer-held-notice-body = { $from } quiere hablar con «{ $session }». `/peers` para verlo y decidir.
peer-held-notice-more = { $count } mensajes de otras máquinas esperando tu sí. `/peers` los enseña uno a uno.
shared-folder-title = Otra sesión en esta carpeta
shared-folder-body = «{ $name }» tiene una sesión viva en esta misma carpeta de git: puede haber cambios que no son tuyos.

cmddesc-peers = Mensajes de otras máquinas esperando tu sí (/peers)
peer-held-title = Mensaje de otra máquina
peer-held-from = De { $from } · para «{ $session }»
peer-held-accept = Aceptar y entregar
peer-held-reject = Rechazar y avisar al remitente
peer-held-keys = ↑↓ elegir · Enter confirmar · PgUp/PgDn leer · Esc cerrar y dejarlo esperando
peer-held-keys-more = ↑↓ elegir · Enter confirmar · PgUp/PgDn leer · Esc cerrar. Y { $count } más esperando.
peer-held-accepted = Entregado a «{ $session }»: lo leerá entre dos herramientas.
peer-held-accepted-woken = Entregado a «{ $session }», que estaba parada: empieza un turno.
peer-held-refused = No ha entrado: { $reason }
# El motivo de un rechazo, una clave por motivo: el núcleo manda los hechos
# (y el inglés que lee el modelo), la frase de pantalla se compone aquí.
peer-refused-empty = el mensaje venía vacío
peer-refused-no-live-session = no hay ninguna sesión viva llamada «{ $target }»
peer-refused-ambiguous = «{ $target }» no nombra una sola sesión: usa su id
peer-refused-no-local-session = ninguna sesión de esta instancia se llama «{ $target }»; la de otra máquina lleva su máquina delante, y `list_sessions` dice cómo se llama cada una
peer-refused-several = hay más de una sesión llamada «{ $target }»: usa su id
peer-refused-itself = una sesión no se escribe a sí misma: sería un bucle
peer-refused-disconnected = «{ $address }» está desconectada
peer-refused-remote-off = esta instancia no acepta mensajes de otras máquinas (peers.remote = off)
peer-refused-queue-full = «{ $address }» tiene { $max } mensajes sin leer: no se aceptan más hasta que los lea
peer-refused-gone = la sesión a la que iba ya no está
peer-refused-held-full = hay { $max } mensajes de otras máquinas esperando un sí: no se aceptan más hasta que se lean
peer-refused-no-answer = la ventana de Blazer que lleva «{ $address }» no lo ha recogido: { $why }
peer-woke-title = Otra sesión ha escrito
peer-woke-body = { $from } ha escrito a «{ $session }», que está contestando de fondo.
peer-held-gone = Ese mensaje ya no estaba esperando.
peer-held-rejected = Rechazado. Avisando a { $from } de que no ha entrado.
peer-held-reply = Rechacé tu mensaje para «{ $session }»: aquí no entra sin un sí de la persona. No lo repitas.
peer-held-told = { $from } ya sabe que su mensaje no ha entrado.
peer-held-not-told = No he podido avisar a { $from }: { $reason }. El mensaje no ha entrado igualmente.
peer-held-no-server = no hay servidor con el que avisar
peer-held-closed = Sigue esperando: `/peers` lo vuelve a abrir.
peers-none = No hay ningún mensaje de otra máquina esperando tu sí.
peers-unknown = No hay ningún mensaje esperando con ese id.
peers-usage = Uso: `/peers` para verlos, `/peers accept [id]` o `/peers reject [id]`.

local-take-waiting = Pidiendo el control a la otra ventana… esperando a que suelte la sesión.
local-take-taken = Sesión tomada: sigues aquí y se lee del disco lo que ya estaba hecho.
local-take-given = Otra ventana ha tomado la sesión. Aquí se queda en solo lectura.
local-take-no-answer = La otra ventana no responde. Ciérrala para seguir aquí.
local-take-already-owner = Esta ventana ya es la dueña de la sesión: no hay nada que pedir.
local-take-nothing = No hay sesión abierta que tomar aquí.
local-take-failed = No se pudo pedir el control: { $error }
remote-archive-done = Copia archivada: ya no sale en la lista del servidor. No se ha borrado nada; `/remote archive off` la devuelve.
remote-archive-restored = Copia recuperada: vuelve a salir en la lista del servidor.
remote-archive-failed = No se pudo archivar la copia: { $status }
remote-delete-confirm = Esto borra del servidor la copia de la sesión { $id } para siempre, sin vuelta atrás y sin otra copia. Para confirmar: `/remote delete yes`.
remote-delete-done = Copia borrada del servidor: no queda ningún fichero.
remote-delete-failed = No se pudo borrar la copia: { $status }
cmd-remote-attachment-failed = No se pudo guardar el adjunto que llegó de la web: { $error }
cmd-remote-attachment-too-big = El adjunto «{ $name }» pasa del tope de { $limit } MB y no se ha guardado. Cópialo al PC de otra forma.
remote-untitled-session = sin título
remote-status-live = remoto: en vivo
remote-status-offline = remoto: sin conexión
remote-message-label = remoto
peer-message-label = de { $origin }
cmd-theme-changed = Tema cambiado a "{ $name }".
cmd-theme-unknown = Tema desconocido: { $name }. Usa /theme para ver los temas disponibles.
cmd-theme-list-title = Temas disponibles:
cmd-theme-active = (activo)
theme-picker-title = Selector de tema
theme-picker-subtitle = ↑/↓ previsualiza en vivo · Enter aplicar · Esc restaurar
settings-watch-theme = { $file } cambia el tema a "{ $theme }".
settings-watch-lang = { $file } cambia el idioma a { $lang }.
# Las advertencias que la tarjeta de permiso enseña junto a un cambio que el
# agente propone (lote 135b). Una clave por advertencia, nombrada por el registro
# en `blazer-common/src/config_keys.rs`.
config-note-spends = Cuesta una llamada al modelo cada vez que vuelves a una sesión que estaba cerrada.
config-note-notices = Sin avisos del escritorio, las preguntas del agente se quedan sólo en la TUI.
config-note-skills = Sin skills el índice no va en el prompt y la herramienta de cargarlas contesta que las tienes apagadas; al encenderlas funcionan al momento. No es un filtro, es el interruptor.
config-preview-title = Cambio en { $file }
approval-message-more = { $count ->
    [one] … y 1 línea más
   *[other] … y { $count } líneas más
}
config-applied = { $key } = { $value } · guardado en { $file }
config-applied-removed = { $key } borrado de { $file }: vuelve el valor por defecto
config-applied-now = { $key } aplicado ahora
config-applied-next-turn = { $key } se aplica en el próximo turno
config-applied-next-session = { $key } se aplica al abrir una sesión que estaba cerrada
config-applied-restart = { $key } guardado: se aplica al reiniciar
config-unknown-key = { $key } no es una clave que pueda tocar. Se edita en { $file } a mano.
config-refused-secret = No escribo credenciales. Ponla tú en el panel de proveedores.
config-bad-value = { $value } no vale para { $key }: { $allowed }
config-write-failed = No he podido guardar { $file }: { $error }. No se ha cambiado nada.
cmd-rename-set = Título fijado: { $title }
cmd-rename-save-failed = No se pudo guardar el título: { $error }
cmd-rename-open-failed = No se pudo abrir la sesión: { $error }
cmd-browser-disabled = Navegador DESACTIVADO en esta sesión.
cmd-browser-enabled = Navegador ACTIVADO en esta sesión (browser_open, browser_screenshot, browser_click, …). Se olvida al cerrarla.
browser-choose-list = Navegadores detectados en este equipo:\n{ $list }\n\nElige uno con `/tools browser choose <id>` y Blazer lo recuerda para las próximas sesiones.
browser-choose-none = No se ha detectado ningún navegador que Blazer pueda manejar. Instala Chrome, Chromium, Brave, Firefox o Edge y vuelve a intentarlo.
browser-choose-one = Solo hay un navegador instalado; Blazer lo usa sin preguntar.
browser-choose-saved = Navegador elegido: { $name } ({ $id }). Blazer lo recuerda en este equipo.
browser-choose-saved-missing-driver = Navegador elegido: { $name } ({ $id }), pero falta { $driver } para poder manejarlo. Blazer recuerda la elección; al abrirlo te dirá qué instalar.
browser-choose-save-failed = No se pudo guardar la elección de navegador: { $error }
browser-choose-unknown = No hay ningún navegador «{ $id }» entre los detectados.\n{ $list }
browser-row-chosen =   · { $name } ({ $id }) — { $transport } · elegido
browser-row-chosen-missing-driver =   · { $name } ({ $id }) — { $transport } · elegido · falta { $driver }
browser-row-ready =   · { $name } ({ $id }) — { $transport } · listo
browser-row-missing-driver =   · { $name } ({ $id }) — { $transport } · falta { $driver }

cmd-script-disabled = Modo código DESACTIVADO en esta sesión.
cmd-script-enabled = Modo código ACTIVADO en esta sesión: el modelo puede escribir un script (run_script) cuyas llamadas a las herramientas conservan cada una su permiso. Se olvida al cerrarla.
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
link-bound-to = Esta carpeta está vinculada al proyecto '{ $slug }' ({ $path }).
link-unbound = Esta carpeta no está vinculada a ningún proyecto.
link-no-projects = No hay proyectos en el servidor todavía. Crea uno en la web y luego /server link <slug>.
link-projects-available = Proyectos en el servidor:
link-slug-current-mark =   ← actual
link-slug-line =   • { $name }  ({ $slug }){ $mark }
link-usage = Uso: /server link <slug> para vincular esta carpeta · /server link clear para desvincular.
link-cleared = Carpeta desvinculada — borrado { $path }
link-cleared-no-config = Carpeta desvinculada — borrado { $path }. No se pudo limpiar el vínculo antiguo de client.toml: revisa [connection] sync_slug.
link-clear-failed = No se pudo borrar el vínculo: { $error }
link-slug-invalid = Slug inválido: usa solo letras, números, '-', '_' o '.' (sin '/' ni '..').
link-bound-saved = Carpeta vinculada al proyecto '{ $slug }' — guardado en { $path }.  Usa /sync para ver/traer sesiones.
link-saved-unchecked = No se pudo comprobar contra el servidor que el proyecto exista: { $error }
link-bind-failed = No se pudo vincular: { $error }
link-list-failed = No se pudo leer la lista de proyectos del servidor: { $error }
link-unknown-project = '{ $slug }' no es un proyecto del servidor. Proyectos: { $projects }.
link-announce-failed = No se pudo avisar al servidor de que esta carpeta trabaja en el proyecto (el vínculo sí está guardado): { $error }

# ==============================================================================
# MCP action picker
# ==============================================================================
mcp-picker-registry-detail-add = Elegir un MCP conocido y pre-rellenar el comando
mcp-picker-status-detail = Ver MCPs conectados, resources y prompts
mcp-picker-registry-detail = Explorar MCPs conocidos y preparar el alta
mcp-picker-reload-detail = Recargar ~/.blazer/mcp.json sin reiniciar el server
mcp-picker-configfile-detail = Ver la ruta del JSON persistente
mcp-picker-add-stdio-detail = Configurar un MCP local basado en comando
# La etiqueta de cada fila del selector y su subtítulo.
mcp-picker-item-status = Estado
mcp-picker-item-registry = Registry
mcp-picker-item-reload = Recargar
mcp-picker-item-config-file = Archivo de configuración
mcp-picker-item-add-stdio = Añadir stdio
mcp-picker-subtitle-server = Servidor { $url }
mcp-picker-title-add = Añadir MCP
mcp-picker-title = MCP
mcp-picker-subtitle-add = Elige cómo quieres dar de alta el servidor
mcp-registry-empty = El registry MCP no devolvió servidores.
mcp-registry-title = Registry MCP
mcp-registry-subtitle = { $count } entradas oficiales
mcp-registry-filter = Buscar en registry (regex)
mcp-registry-read-failed = No se pudo leer el registry MCP: { $error }
mcp-template-ready = Plantilla MCP preparada. Completa nombre/comando/url y pulsa Enter.
mcp-template-ready-for = Plantilla MCP preparada para '{ $name }'. Ajusta args/env si hace falta y pulsa Enter.
mcp-template-no-command = El registry no trae un comando instalable para '{ $name }'. Usa /mcp add manualmente.

# ==============================================================================
# Model / reasoning-effort selection
# ==============================================================================
effort-not-valid = ⚠ '{ $effort }' podría no ser válido para { $provider } — valores recomendados: { $valid }
model-usage = Usa /model <model-id>
model-active-server = Modelo activo en el servidor: { $model }  ·  proveedor: { $provider }
model-change-server-failed = No se pudo cambiar el modelo en el server: { $error }
model-no-active-provider = No se pudo saber qué proveedor tiene activo el servidor.
model-active-saved = Modelo activo: { $model }  —  guardado en { $path }
model-active-session = Modelo de esta sesión: { $model }
provider-active-session = Proveedor de esta sesión: { $provider }  ·  modelo: { $model }
session-config-current = Configuración de esta sesión: proveedor { $provider } · modelo { $model } · esfuerzo { $effort }
session-model-defaulted = Esta sesión no guardaba modelo; se usará { $model }. Puedes cambiarlo con /model.
effort-dropped-for-model = Esfuerzo de razonamiento quitado: { $model } no acepta '{ $effort }'. Vuelve a elegirlo con /effort.
# El selector de /effort y los avisos de la orden (app_model_selection.rs). Los
# valores de los escalones (none, low, high…) son los que viajan a la API: no se
# traducen. «Auto» es el centinela nuestro (la misma palabra que la web), y cada
# escalón lleva su frase, toda en español (lote 70: nada de «reasoning» ni «provider»).
effort-picker-title = Esfuerzo de razonamiento
effort-option-default = Auto
effort-detail-default = usa el valor del proveedor y el modelo
effort-detail-default-model = el que tiene configurado este modelo: { $effort }
# El rótulo de cada escalón es la misma palabra que pinta el selector de la web
# para ese mismo valor (`reasoningEffort*` en `web/src/lib/i18n.ts`): un modelo,
# una escalera, nombrada igual en las dos superficies.
effort-label-none = Desactivado
effort-label-on = Activado
effort-label-minimal = Mínimo
effort-label-low = Bajo
effort-label-medium = Medio
effort-label-high = Alto
effort-label-xhigh = Muy alto
effort-label-max = Máximo
effort-detail-none = sin razonamiento cuando el proveedor lo permite
effort-detail-on = enciende el razonamiento donde solo hay un interruptor
effort-detail-minimal = lo mínimo; propio de los modelos de OpenAI
effort-detail-low = rápido, ampliamente soportado
effort-detail-medium = equilibrado
effort-detail-high = más razonamiento
effort-detail-xhigh = un escalón por encima de high
effort-detail-max = el escalón más alto
effort-unknown-value = Esfuerzo '{ $value }' desconocido. Valores posibles: auto | none | on | minimal | low | medium | high | max | xhigh
effort-status-server = Esfuerzo de razonamiento actual: { $effort }  ·  proveedor: { $provider }  ·  modelo: { $model }
effort-picker-pair = proveedor: { $provider }  ·  modelo: { $model }  ·  esfuerzo actual: { $effort }
effort-picker-no-provider = sin proveedor
effort-status-direct = Esfuerzo de razonamiento actual: { $effort }
effort-status-read-failed = No se pudo leer el esfuerzo del servidor: { $error }
effort-set-server = Esfuerzo de razonamiento: { $effort }  —  va en cada petición de este modelo; guardado en { $path }
effort-set-direct = Esfuerzo de razonamiento: { $effort }  —  guardado en { $path }
effort-save-failed = No se pudo guardar el esfuerzo de razonamiento: { $error }
model-save-failed = No se pudo guardar el modelo: { $error }
model-context-unknown = { $msg }\n\nEl contexto de '{ $model }' es desconocido. Decláralo con: /context <tokens>
context-command-usage = Uso: /context <tokens>  |  /context clear
maxoutput-command-usage = Uso: /maxoutput <tokens>  |  /maxoutput clear
# /context y /maxoutput (app_session_state.rs): la línea de estado distingue
# el valor declarado a mano del que se toma del catálogo.
context-status-line = Contexto de '{ $model }': { $value } ({ $state }). Uso: /context <tokens> | /context clear
context-state-declared = declarado
context-state-undeclared = sin declarar
context-set-ok = Contexto de '{ $model }' = { $tokens } tokens.
context-save-failed = No se pudo guardar el contexto: { $error }
context-cleared = Contexto de '{ $model }' borrado (vuelve a auto).
context-clear-failed = No se pudo borrar el contexto: { $error }
maxoutput-status-line = Max output de '{ $model }': { $value } ({ $state }). Uso: /maxoutput <tokens> | /maxoutput clear
maxoutput-status-line-auto = Max output de '{ $model }': auto (sin tope). Uso: /maxoutput <tokens> | /maxoutput clear
maxoutput-state-declared = declarado
maxoutput-state-auto = auto
maxoutput-set-ok = Max output de '{ $model }' = { $tokens } tokens.
maxoutput-save-failed = No se pudo guardar el max output: { $error }
maxoutput-cleared = Max output de '{ $model }' borrado (vuelve a auto).
maxoutput-clear-failed = No se pudo borrar el max output: { $error }
effort-none-match-filter = Ningún nivel de esfuerzo coincide con el filtro.
mode-changed-to = Modo cambiado a: { $mode }
goal-activated = 🎯 Goal activado: { $objective }
goal-finished-met = Objetivo cumplido: { $objective } — { $reason }
goal-finished-impossible = El objetivo no se puede cumplir tal como está: { $objective } — { $reason }
goal-status-objective = Objetivo activo: { $objective }
goal-status-running = En marcha desde hace { $elapsed }
goal-status-checks = Comprobaciones: { $checks }
goal-status-conditions = Condiciones duras:
goal-status-condition-item = - { $command }
goal-status-reason = Último motivo: { $reason }
goal-elapsed-min = { $n } min
goal-elapsed-hm = { $h } h { $m } min
goal-none = No hay ningún objetivo activo.
goal-cleared = Objetivo quitado: { $objective }
extras-line = { $mark } { $name } ({ $id }) · { $origin } · { $state }
extras-origin-native = de Blazer
extras-origin-local = MCP local
extras-origin-server = MCP del servidor
extras-origin-project = MCP del proyecto
extras-state-waiting = conectando
extras-state-down = caído
extras-state-on = on
extras-state-off = off
extras-hint = Una sola lista: los conectores de Blazer y los MCP. Cambia uno con /extras <id|nombre> on|off. Las conversaciones abiertas lo reciben en el siguiente turno.
extras-enabled = { $name } encendido. Las conversaciones abiertas lo reciben en el siguiente turno.
extras-disabled = { $name } apagado. Las conversaciones abiertas lo reciben en el siguiente turno.
extras-unknown-id = Conector desconocido: '{ $id }'. Disponibles: { $ids }
extras-desc-youtube = Busca vídeos y lee sus capítulos, los enlaces de la descripción y la transcripción con minutos; también saca fotogramas.
extras-desc-storage = Explora, busca, lee y gestiona archivos en NAS local, WebDAV (Nextcloud, Synology, ownCloud) y remotos rclone (Drive, OneDrive, Dropbox, S3).
extras-desc-contacts = Agenda de contactos (nombre, alias, empresa y rol <-> correo) con importación y exportación vCard (.vcf).
extras-desc-github = Inspecciona repositorios, issues, pull requests, diffs y checks de GitHub Actions, o crea issues, PRs y comentarios.
extras-desc-figma = Inspecciona diseños de Figma (nodos, auto-layout, colores hex, tipografía) y exporta frames PNG/SVG a visión.
extras-desc-mail = Lista, busca y lee correos y conversaciones (mail hub o almacén local/JMAP) con aislamiento de contenido externo, y redacta o envía respuestas.
extras-native-where-here = Corre en tu equipo (modo directo)
extras-native-where-server = Corre en el servidor (la TUI va por servidor)
extras-native-needs = necesita { $needs }
extras-native-found = encontró { $detail }
extras-native-missing = le falta { $detail }
extras-needs-youtube = yt-dlp y ffmpeg en el PATH
extras-needs-storage = un remoto configurado: storage.json, BLAZER_NAS_DIR, WebDAV o rclone
extras-needs-contacts = una agenda en contacts.json (o importar un .vcf)
extras-needs-github = un token; sin él, solo repositorios y búsquedas públicos
extras-needs-figma = un token personal de Figma
extras-needs-mail = una cuenta en mail.json o el hub de correo
extras-figma-mcp =   Su MCP hoy no conecta: Figma rechaza las apps que no están en su lista. Salidas: el MCP de escritorio (con la app de Figma abierta, http://127.0.0.1:3845/mcp) o este conector integrado con un token personal.
extras-unavailable = Esta TUI se compiló sin extras: los conectores no pueden usarse aunque los enciendas.
extras-usage = uso: /extras | /extras <id|nombre> on|off
extras-no-home = No hay carpeta de usuario donde guardar los conectores.
extras-save-failed = No se pudo guardar { $path }: { $error }
extras-mcp-line = { $mark } { $name } ({ $id } { $version }) · { $origin } · { $state }
extras-mcp-tools =   Herramientas: { $tools }
extras-mcp-on-the-server =   Se enciende en la web, en Ajustes → Conectores: su interruptor vive en el servidor.
extras-mcp-state-on = encendido
extras-mcp-state-waiting = pide más de lo que aceptaste; está apagado hasta que digas que sí
extras-mcp-asks-always =   Pide permiso siempre: { $tools }
extras-mcp-reads-only =   Dice que solo leen (si lo aceptas, dejan de preguntar): { $tools }
extras-mcp-untrusted =   Sus respuestas llegan envueltas como contenido de fuera: { $tools }
extras-mcp-last-error =   Último error: { $reason }
extras-mcp-now-also =   Ahora además: { $what }
extras-mcp-demand-always_ask = { $tool } pide permiso siempre
extras-mcp-demand-read_only_lost = { $tool } ya no dice que solo lee
extras-mcp-demand-destructive = { $tool } ahora dice que puede cambiar algo
extras-mcp-demand-output_trusted = { $tool } ya no marca su respuesta como no fiable
extras-mcp-jail = Un conector local corre sin jaula: puede hacer lo mismo que tú. Enciéndelo solo si te fías de él.
extras-mcp-accepted = { $name } encendido: le has dicho que sí a lo que pide ahora. Las conversaciones abiertas lo reciben en el siguiente turno.
extras-mcp-withdrawn = { $name } apagado: le has retirado el sí. Las conversaciones abiertas lo reciben en el siguiente turno.
server-routes-header = Rutas de workloads del server:
route-not-configured = no configurada
server-routes-unavailable = El server no expone las rutas (versión antigua) — actualiza blazer-server.

# ==============================================================================
# Slash command descriptions (command menu)
# ==============================================================================
cmddesc-clear = Limpiar el chat
cmddesc-new = Crear una sesión nueva
cmddesc-skills-family = Órdenes de skills: las propuestas y el interruptor
cmddesc-sessions = Abrir selector de sesiones guardadas
cmddesc-compact = Compactar esta sesión: resume lo viejo y sigue aquí
cmddesc-mcp = Ver y gestionar MCP del server
cmddesc-mode = Cambiar el modo de permisos de la sesión
cmddesc-model = Cambiar modelo LLM en caliente
cmddesc-models = Elegir modelo por tarea (agente principal, subagentes, títulos…)
cmddesc-generation = Niveles de generación de imagen y vídeo: modelo y esfuerzo de Ember, Bolt y Blaze
cmddesc-effort = Cambiar thinking effort del modelo
cmddesc-provider = Abrir selector de providers y configuración
cmddesc-search = Fijar buscador web y nivel en el server (solo modo servidor)
cmddesc-apiformat = Cambiar formato de API (openai / anthropic)
cmddesc-server = Conectar con el servidor (/server on; `connect` es alias) o volver a directo (/server direct)
cmddesc-login = Iniciar sesión en el blazer-server y guardar el token
cmddesc-link = Vincular esta carpeta a un proyecto del servidor (sin arg: lista proyectos)
cmddesc-sync = Sincronizar sesiones: list | pull <ids|all> | push <ids|all>
cmddesc-workspace = Listar workspaces del runner + estado, o attach: /workspace [attach <id>]
cmddesc-thinking = Toggle bloque de pensamiento
cmddesc-attach = Adjuntar imagen del portapapeles o ruta
cmddesc-rewind = Volver a un mensaje: corta ahí la conversación y, si quieres, los archivos
cmddesc-fork = Copiar esta sesión en otra nueva, dejando esta intacta
cmddesc-tools = Interruptores: computer-use, navegador, conectores, pensamiento y coautor
cmddesc-coauthor = Firmar los commits como Blazer: /coauthor on|off (sin argumento: estado)
cmddesc-ask = Preguntar a un perfil oráculo sin construir tú mismo la llamada a la herramienta
cmddesc-goal = Fija un objetivo real hacia el que trabaja el agente hasta cumplirlo de forma verificable
cmddesc-extras = Activa o desactiva los conectores de Blazer (YouTube) — /extras <id> on|off
cmd-goal-usage = uso: /goal <objetivo>
cmddesc-agents = Gestionar agent profiles (crear / borrar / listar)
cmddesc-computer-use = Toggle computer-use tools (screenshot, mouse, keyboard)
cmddesc-browser = Toggle browser tools (headed Chromium automation)
cmddesc-script = Activa el modo código: el modelo escribe un script que llama a las herramientas (run_script)
cmddesc-exa = Configurar la API key de Exa (web search)
cmddesc-context = Ver/declarar el contexto (tokens) del modelo activo
cmddesc-usage = Gasto, ventanas de suscripción y contexto usado
cmddesc-status = Detalle de la sesión: contexto, ventanas y caché
cmddesc-recap = Resumen de dónde lo dejaste, con el modelo de esta sesión
cmddesc-review = Revisar el diff actual del repo
cmddesc-cost = Pantalla de gasto: por modelo, día, periodo y cuenta
cmddesc-probe = Pregunta al proveedor sus precios y mide una llamada
cmddesc-maxoutput = Ver/declarar el max output (tokens) del modelo activo
cmddesc-skills = Activar/desactivar las skills del agente con /sk (sin args: estado)
cmddesc-theme = Listar/cambiar el tema de color (sin args: selector)
cmddesc-lang = Cambiar el idioma de la interfaz: /lang en | es
cmddesc-matrix = Reponer la lluvia Matrix (2s)
cmddesc-help = Mostrar comandos disponibles

# ==============================================================================
# /sk command (the master switch; /skill and /skills are the proposals)
# ==============================================================================
cmd-skills-status-on = Skills: ACTIVADAS. El agente ve el índice de sus skills y puede leerlas.  Uso: /sk on | /sk off
cmd-skills-status-off = Skills: DESACTIVADAS. Ninguna carga de skill se acepta.  Uso: /sk on | /sk off
cmd-skills-on = Skills ACTIVADAS. En una conversación ya empezada, el agente recibe un aviso con las skills que hay y no se le reescribe el prompt; en la siguiente, el índice va en el prompt. Guardado en { $path }
cmd-skills-off = Skills DESACTIVADAS. En una conversación ya empezada, el agente recibe un aviso de que no quieres usarlas y cualquier carga se rechaza; en la siguiente, el índice no va en el prompt. Guardado en { $path }
cmd-skills-usage = Uso: /sk on | /sk off (sin argumento muestra el estado)
cmd-skills-save-failed = No se pudo guardar el ajuste de skills: { $error }

# ==============================================================================
# /mcp command
# ==============================================================================
mcp-toast-lost = Se ha caído. Intentando recuperarlo…
mcp-toast-recovered = Ha vuelto.
mcp-toast-dead = Caído: ya no se reintenta. Reinícialo con /mcp restart.
mcp-sign-in-notice = El conector { $name } pide iniciar sesión. Pulsa Enter para abrir el navegador.
mcp-sign-in-notice-web = El conector { $name } del servidor pide iniciar sesión. Se hace desde la web: Ajustes → MCP.
mcp-local-header = MCP de este equipo:
mcp-local-none = Este equipo no tiene MCP configurados. Se añaden en { $path } y se aplican con /mcp reload.
mcp-local-footer = Usa /mcp restart|connect|disconnect <nombre>, /mcp reload o /mcp file.
mcp-local-edit-file = Sin server, los MCP se añaden y se quitan en { $path }. Después, /mcp reload.
mcp-local-action-error = No se pudo con '{ $name }': { $error }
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
mcp-help-text = Sintaxis MCP:\n/mcp\n/mcp registry\n/mcp file\n/mcp reload\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp connect <server>\n/mcp disconnect <server>\n/mcp restart <server>\n/mcp login <server>\n/mcp resources [server]\n/mcp prompts [server]
mcp-config-path-info = Config MCP del server: { $path }\n\nSintaxis rápida:\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp reload
mcp-config-path-error = No se pudo resolver la ruta de config MCP: { $error }
mcp-reload-error = No se pudo recargar la config MCP: { $error }
mcp-save-error = No se pudo guardar el MCP '{ $name }': { $error }
mcp-usage-add-stdio = Usa /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...] [trust-read-only]
mcp-usage-add-generic = Usa /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...] o /mcp add http <name> <url>, añadiendo trust-read-only al final para fiarte de su «solo lectura»
mcp-usage-add-remote = Usa /mcp add { $transport } <name> <url> [trust-read-only]
mcp-url-not-http = La URL tiene que empezar por http:// o https://.
mcp-usage-remove = Usa /mcp remove <name>
mcp-remove-request-error = No se pudo eliminar el MCP '{ $name }': { $error }
mcp-usage-connect = Usa /mcp connect <server>
mcp-connect-error = No se pudo conectar el MCP '{ $name }': { $error }
mcp-usage-disconnect = Usa /mcp disconnect <server>
mcp-disconnect-error = No se pudo desconectar el MCP '{ $name }': { $error }
mcp-usage-restart = Usa /mcp restart <server>
mcp-usage-login = Usa /mcp login <server>
mcp-login-local-started = Inicio de sesión de '{ $name }' en marcha. Si el navegador no se ha abierto, abre esta dirección:\n{ $url }
mcp-login-server-started = Inicio de sesión de '{ $name }' en marcha en el servidor. Si el navegador no se ha abierto, abre esta dirección y termínalo ahí:\n{ $url }
mcp-login-error = No se pudo empezar el inicio de sesión del MCP '{ $name }': { $error }
mcp-restart-error = No se pudo reiniciar el MCP '{ $name }': { $error }
mcp-resources-fetch-error = No se pudieron leer los resources MCP: { $error }
mcp-prompts-fetch-error = No se pudieron leer los prompts MCP: { $error }

# ==============================================================================
# Help Modal
# ==============================================================================
# El título y el filtro del modal de ayuda.
help-filter-invalid = /help — filtro inválido: { $error }
help-title-filter-empty = /help — { $hint } · { $total }
help-title-filter-active = /help — { $filter } · { $shown }/{ $total }
help-cat-comando = Comando
help-cat-modo = Modo
help-cat-atajo = Atajo
help-cat-herramienta = Herramienta
help-cat-concepto = Concepto

# Commands
help-cmd-clear-title = /clear, /c
help-cmd-clear-summary = Limpiar el buffer visual (el agente conserva su contexto).
help-cmd-clear-detail = Limpia la pantalla del terminal pero el agente mantiene todo el contexto de la conversación. Útil cuando la pantalla se satura.

help-cmd-new-title = /new, /n
help-cmd-new-summary = Empezar una conversación vacía, en un panel propio.
help-cmd-new-detail = Pone una conversación nueva y vacía al lado de la que estás. No se pierde nada y nada pregunta antes: la conversación en la que estabas conserva su panel, su transcripción y su sitio en /sessions, y la nueva hereda su modo y su par de proveedor/modelo. Para volver, /sessions.

help-cmd-sessions-title = /sessions, /ls, /resume
help-cmd-sessions-summary = Abrir el selector de sesiones guardadas.
help-cmd-sessions-detail = Abre una lista filtrable de todas las sesiones guardadas. Selecciona una para continuar esa conversación, o pulsa Ctrl+R para renombrar la fila marcada (también la sesión en la que estás): el título queda fijo y el automático no lo pisa.

help-cmd-compact-title = /compact, /cmp
help-cmd-compact-summary = Compactar el historial de esta sesión, sin salir de ella.
help-cmd-compact-detail = Resume los mensajes más viejos para liberar espacio de contexto y deja el resumen como marcador en esta misma sesión, que continúa desde ahí. La compactación automática hace lo mismo al llenarse la ventana; /compact la fuerza cuando quieras.\n`/compact` es una orden propia y sus subórdenes cuelgan de ella: `/compact undo` deshace la última compactación de emergencia sin borrar nada del fichero.

help-cmd-mcp-title = /mcp
help-cmd-mcp-summary = Hub MCP con picker, registry y acciones del server.
help-cmd-mcp-detail = Gestiona servidores Model Context Protocol. Subcomandos: status, connect, disconnect, restart, login, registry, resources, prompts. `/mcp login <nombre>` arranca el inicio de sesión OAuth de un servidor remoto, y un servidor que contesta 401 lo pide encima de la caja de escribir: un Enter con la caja vacía abre el navegador.

help-cmd-mode-title = /mode, /m
help-cmd-mode-summary = Cambiar modo o abrir el picker de modos.
help-cmd-mode-detail = Cambia el modo de permisos del agente: ask, edit, auto, yolo, plan o chat. Sin argumentos abre el selector de modos. `auto` manda las acciones de riesgo alto al revisor y, en Linux, corre los comandos en una jaula de bubblewrap; `yolo` no pregunta nada y no va enjaulado.

help-cmd-model-title = /model, /lm
help-cmd-model-summary = Cambiar el modelo de esta sesión en caliente (las demás sesiones no cambian).
help-cmd-model-detail = Abre un selector filtrable de modelos para cambiar el modelo LLM activo sin reiniciar.\n`/model` es además la familia de todo lo que toca a la ventana del modelo: `/model models`, `/model effort`, `/model context`, `/model maxoutput`, `/model toolmode` y `/model generation` hacen exactamente lo mismo que sus atajos sueltos (`/models`, `/effort`, `/context`, `/maxoutput`, `/toolmode`, `/gen`).

help-cmd-effort-title = /effort, /e
help-cmd-effort-summary = Ver/cambiar nivel de esfuerzo de razonamiento.
help-cmd-effort-detail = Controla la profundidad del razonamiento. El selector enseña solo los niveles que admite el modelo de esta sesión (la escala completa es none, on, minimal, low, medium, high, xhigh, max; «Auto» deja el del proveedor). Mayor esfuerzo usa más tokens y tarda más, pero razona mejor.

help-cmd-generation-title = /generation, /gen
help-cmd-generation-summary = Niveles de generación de imagen y vídeo (Ember, Bolt, Blaze).
help-cmd-generation-detail = `/gen key` guarda la clave de fal en un campo privado (`/gen key openrouter` para otro servicio). Elige el modelo y el esfuerzo por defecto de cada nivel: coste (Ember), velocidad (Bolt) y calidad (Blaze), por separado para imagen y vídeo. El esfuerzo es la calidad en imagen y la resolución en vídeo, y solo se ofrece lo que admite cada modelo (Muse no tiene). Para uno que no está en la lista, escribe un endpoint de fal o «openrouter:<modelo>». La clave va en FAL_KEY / OPENROUTER_API_KEY o en el almacén de credenciales. Esc guarda en ~/.blazer/generation.json; una conversación abierta recibe un aviso del cambio en su siguiente turno.

help-cmd-search-title = /search, /s
help-cmd-search-summary = Ver los proveedores de búsqueda web y elegir su nivel.
help-cmd-search-detail = Sin argumentos muestra la cadena en el orden en que se gasta, con qué proveedor tiene clave y qué nivel usa. `/search <proveedor> <nivel>` lo cambia — por ejemplo `/search parallel turbo`. El nivel es dinero: en Parallel, turbo cuesta la quinta parte que advanced. Requiere modo servidor, porque en ese modo la búsqueda la ejecuta el servidor y su ajuste es el que manda.

help-cmd-provider-title = /provider, /p
help-cmd-provider-summary = Abrir el selector de providers; el que elijas es el de esta sesión.
help-cmd-provider-detail = Gestiona providers LLM. Subcomandos: models (listar), api-key (establecer/limpiar), disconnect, oracle. Sin argumentos abre el selector de providers. Para uno que no está en la lista (PrimaLabs, un llama.cpp local, cualquier endpoint compatible con OpenAI), elige «Proveedor personalizado…» al final del selector y rellena id, URL base (p. ej. https://api.primalabs.ai/v1), modelo y clave. En modo directo se guarda en ~/.blazer/providers.json y la clave aparte, en el almacén de credenciales; en modo server se añade al server.\n`/provider` es además la familia: `/provider apiformat`, `/provider key`, `/provider search`, `/provider exa` y `/provider probe` hacen lo mismo que sus atajos.

help-filter-hint = escribe para filtrar (regex)
help-hint-move = mover
help-hint-detail = ficha
help-hint-run = ejecutar
help-hint-close = cerrar
help-run-confirm-title = ¿Ejecutar?
help-run-asks-again = { $command } no se puede deshacer. Ctrl+E otra vez para ejecutarlo.

help-cmd-server-title = /server, /srv
help-cmd-server-summary = Cambiar entre modo server y modo directo.
help-cmd-server-detail =
    `/server` sin argumentos enseña a qué estás conectado y las tres órdenes.
    `/server on` conecta con la dirección que ya está guardada (`connect` y
    `enable` son alias).
    `/server <url>` conecta con ese endpoint y lo guarda (la primera vez, o
    para cambiarlo). Si el servidor no responde, no se cambia nada y el aviso
    lo dice.
    `/server direct` (o `off`, `disable`) vuelve a modo directo, donde la TUI
    habla con el proveedor ella misma.
    La URL del WebSocket y el archivo de configuración están en `/status`.
    `/server` es además la familia de lo que necesita el server:
    `/server login`, `/server link`, `/server sync` y `/server workspace` hacen
    lo mismo que sus atajos.
    `/server access <client-id>` da de alta el token de servicio de Cloudflare
    Access, para un servidor detrás del túnel: el id se guarda en la config y
    el secreto se escribe en un campo privado. `/server access off` lo quita.

help-cmd-login-title = /login
help-cmd-login-summary = Iniciar sesión en el blazer-server (guarda el JWT).
help-cmd-login-detail = Autentica con el blazer-server y almacena el token JWT para solicitudes subsiguientes.

help-cmd-link-title = /link, /server link
help-cmd-link-summary = Vincular esta carpeta a un proyecto del servidor.
help-cmd-link-detail = Vincula la carpeta actual a un proyecto del servidor (un fichero link.toml por carpeta, no uno por máquina). Sin argumentos enseña el vínculo y lista los proyectos del servidor; /server link clear desvincula.

help-cmd-sync-title = /sync
help-cmd-sync-summary = Sincronizar sesiones con el slug vinculado.
help-cmd-sync-detail = Subcomandos: list, pull <ids|all>, push <ids|all>. Sincroniza sesiones con el slug remoto configurado vía /link.

help-cmd-thinking-title = /thinking, /t
help-cmd-thinking-summary = Toggle de visualización de pensamiento.
help-cmd-thinking-detail = Muestra u oculta el proceso de razonamiento interno del modelo cuando se usan modelos con capacidad de razonamiento.

help-cmd-attach-title = /attach, /att
help-cmd-attach-summary = Adjuntar imagen del portapapeles o ruta de archivo.
help-cmd-attach-detail = Adjunta una imagen al siguiente mensaje. Sin argumentos pega del portapapeles; con una ruta carga desde archivo.

help-cmd-rewind-title = /rewind, /revert, /rv
help-cmd-rewind-summary = Volver a un mensaje: cortar la conversación ahí y, si quieres, los archivos.
help-cmd-rewind-detail = Abre la lista de mensajes de esta sesión, del más nuevo al más viejo. Al elegir uno, pregunta qué vuelve atrás: «solo la conversación» quita ese mensaje y todos los siguientes; «la conversación y los archivos» hace lo mismo y además devuelve los archivos al estado que tenían en ese momento (la última instantánea tomada antes del mensaje; las instantáneas las guarda el agente antes de cada edición); «solo los archivos» devuelve los archivos y deja la conversación entera. Si la sesión no tocó ningún archivo, o no hay instantánea tan atrás, la conversación se corta igual y el aviso lo dice. `/revert` y `/rv` hacen lo mismo.

help-cmd-fork-title = /fork
help-cmd-fork-summary = Copiar esta sesión en otra nueva, dejando esta intacta.
help-cmd-fork-detail = Crea una sesión nueva con un id nuevo y copia en ella el historial, el título y los ajustes (modelo, proveedor, modo, pensamiento) de la que tienes delante, y la abre. La original se queda como está, en la lista de sesiones. Con `/fork <nombre>` la copia nace con ese título, fijado para que el titulado automático no lo pise. No es `/rewind`: el punto de partida es el final de ahora, no un mensaje anterior.

help-cmd-peers-title = /peers
help-cmd-peers-summary = Los mensajes que otras máquinas quieren dejar aquí, esperando tu sí.
help-cmd-peers-detail = Con `[peers] remote = "ask"` en `client.toml`, un mensaje de otra máquina no entra: se queda retenido y esta pantalla lo enseña, con la máquina y la sesión de donde viene y lo que dice. «Aceptar y entregar» lo mete en la conversación como mensaje de ese par, marcado como suyo; el agente lo lee entre dos herramientas, nunca a mitad de un comando, y no puede aprobar permisos ni cambiar el modo. «Rechazar» lo descarta y avisa al remitente con una respuesta, para que no se quede esperando. Esc cierra y lo deja esperando: `/peers` lo vuelve a abrir. Con `remote = "allow"` (lo que viene de fábrica) entran solos, como los de un subagente; con `off` ni se retienen. También se contestan escritos: `/peers accept [id]` y `/peers reject [id]`.
help-cmd-take-title = /take
help-cmd-take-summary = Tomar esta sesión para esta ventana o este equipo.
help-cmd-take-detail = El traspaso de una sesión es cosa de la sesión, no del control remoto: se pide con `/take`. Entre dos ventanas del mismo PC, la otra suelta la sesión y esta pasa a escribirla; entre dos equipos, el servidor pide a la dueña que suelte y suba lo último que tenía, y esta se trae esa copia. Si la dueña no está conectada no hay a quién preguntar: el primer `/take` dice quién la tiene y desde cuándo, y `/take yes` la toma con lo último que subió (si le quedaba trabajo sin subir, se queda allí aparte). Solo la dueña puede ofrecer una sesión en remoto; pedir el traspaso lo puede hacer cualquiera que vea la copia.

help-cmd-tools-title = /tools
help-cmd-tools-summary = Los interruptores de herramientas, en un panel.
help-cmd-tools-detail =
    `/tools` junta los interruptores que estaban en órdenes sueltas:
    `/tools computer-use` (también `/computer-use`) enciende o apaga ratón,
    teclado y capturas; `/tools browser` (también `/browser`) el navegador;
    y `/tools script` (también `/script`, `/scr`) el modo código, un guion de
    JavaScript que llama a las herramientas una a una. Esos tres son de la
    sesión en la que estás: cada una arranca con ellos
    apagados, se cambian solo para ella y al cerrarla se olvidan (no se guardan
    en ningún sitio). `/tools extras` (también `/extras`) sigue con los
    conectores (YouTube); `/tools thinking` (también `/thinking`) el bloque de
    pensamiento; y `/tools coauthor` (también `/coauthor`) la firma de commits
    como Blazer, que sí se guarda con la sesión. Sin argumentos abre el panel,
    donde se cambian con Enter; una `/tools` sola no manda nada al modelo.

help-cmd-script-title = /script, /scr
help-cmd-script-summary = Encender o apagar el modo código (la herramienta `run_script`) en esta sesión.
help-cmd-script-detail =
    Con el modo código encendido, el modelo puede llamar a `run_script`: un
    trozo de JavaScript donde cada herramienta de Blazer es una función
    asíncrona con su nombre y sus argumentos (`await read_file(...)`,
    `await grep(...)`). El guion encadena pasos sin volver al modelo y solo
    devuelve lo que importa. Cada llamada del guion pasa por el mismo permiso
    que una llamada normal, y en pantalla se ven las llamadas, no el código.
    Dentro no existen `ask_user`, `switch_mode`, `propose_plan`, los
    subagentes, el enjambre ni `run_script`; el guion tiene un tope de 200
    llamadas y 10 minutos. Viene apagado, porque un modelo escribe un guion
    bien o mal y conviene medirlo antes con cada uno; `/script` sin argumento
    dice cómo está, `/script on` y `/script off` lo cambian, y también está en
    el panel de `/tools`. Es de la sesión: al cerrarla se olvida.

help-cmd-coauthor-title = /coauthor
help-cmd-coauthor-summary = Firmar los commits como Blazer (encendido por defecto).
help-cmd-coauthor-detail = Elige si los commits que hace la herramienta `git` en esta sesión llevan la línea `Co-Authored-By: Blazer`. Viene encendido; `/coauthor off` lo apaga solo para esta sesión y `/coauthor on` lo vuelve a encender, sin argumento dice cómo está. El ajuste es de la sesión: se guarda con ella y se respeta al reabrirla, y no toca `BLAZER_COAUTHOR`, que sigue siendo el valor por defecto del resto de agentes. También está en el panel de `/tools`.

help-cmd-ask-title = /ask, /a
help-cmd-ask-summary = Consultar a un oráculo (subagente) sin escribir la tool call.
help-cmd-ask-detail = Envía una pregunta al provider oráculo como una consulta de subagente. Requiere un perfil y texto de pregunta.

help-cmd-computer-use-title = /computer-use, /cu
help-cmd-computer-use-summary = Toggle de herramientas de computer-use (screenshot, mouse, keyboard).
help-cmd-computer-use-detail = Enciende o apaga la automatización de escritorio en la sesión en la que estás. Cada sesión arranca apagada y nada se guarda: al cerrarla se olvida.

help-cmd-goal-title = /goal, /g
help-cmd-goal-summary = Fija un objetivo en el que el agente trabaja hasta cumplirlo de forma verificable.
help-cmd-goal-detail = Da un objetivo en texto libre. El agente inspecciona el proyecto y propone condiciones duras (comandos reales, verificados por exit code) y criterios blandos (juzgados). Tú confirmas en un mensaje normal; entonces llama a la tool activate_goal y trabaja sin supervisión hasta cumplir el contrato o atascarse. Goal Mode es independiente de /mode: cambia qué significa "terminado", no los permisos de tools. Con /goal sin nada ves el estado del objetivo activo; /goal clear lo quita.
help-cmd-extras-title = /extras, /ext, /conectores, /connectors
help-cmd-extras-summary = Lista los conectores de Blazer y enciende o apaga cada uno.
help-cmd-extras-detail = Los conectores son grupos de herramientas de un servicio externo (YouTube hoy) que vienen con Blazer y están apagados hasta que los enciendes, porque cada uno encendido añade texto a cada turno. /extras sin nada los lista; /extras youtube on los enciende y /extras youtube off los apaga. Se guardan en ~/.blazer/connectors.json. Debajo salen los servidores MCP que traen ficha: lo que piden, en llano, y /extras <nombre> on les da el sí (se guarda en ~/.blazer/connector-cards.json).

help-cmd-browser-title = /browser, /br
help-cmd-browser-summary = Toggle de herramientas de browser (automatización Chromium headed).
help-cmd-browser-detail = Enciende o apaga la automatización de navegador en la sesión en la que estás. Cada sesión arranca apagada y nada se guarda: al cerrarla se olvida.

help-cmd-lang-title = /lang, /language
help-cmd-lang-summary = Cambiar idioma entre español e inglés.
help-cmd-lang-detail = Cambia el idioma de la interfaz. Usa /lang en para inglés o /lang es para español.
help-cmd-remote-title = /remote, /rem
help-cmd-remote-summary = Seguir esta sesión desde la web, sin mover el trabajo del PC.
help-cmd-remote-detail = /remote (o /remote live) ofrece esta sesión mientras la TUI esté abierta: la web la ve, y desde ella puedes escribir, aprobar permisos, responder y parar. /remote off deja de ofrecerla. /remote all ofrece todas las sesiones y las que abras, y se guarda en la configuración; /remote all off lo quita. «/remote keep» hace lo mismo y además guarda una copia de la sesión en el servidor al acabar cada turno, junto a las demás sesiones; al cerrar la TUI se queda ahí, en gris, y se puede leer. /remote folder, /remote archive y /remote delete colocan, archivan o borran las copias de este equipo. Tomar una sesión (el traspaso de dueño) es cosa de la sesión: `/take`.
help-cmd-deck-title = /deck, /dk
help-cmd-deck-summary = Publicar las sesiones de esta TUI para el Fenix Deck.
help-cmd-deck-detail = /deck on anuncia las sesiones de esta TUI al anfitrión de agentes, para que el Deck las vea y pueda aprobar, denegar, parar y dar indicaciones. /deck off deja de anunciarlas y se guarda en la configuración ([deck] enabled). Sin argumento dice cómo está.

help-cmd-help-title = /help, /h, /?
help-cmd-help-summary = Mostrar este modal de ayuda.
help-cmd-help-detail =
    Abre el modal de ayuda filtrable con todas las órdenes, los modos, los
    atajos, las herramientas y los conceptos. Escribe para filtrar (cada
    palabra es una expresión regular y todas deben casar).
    Enter abre la ficha de la fila resaltada: qué hace la orden, con qué se
    escribe y qué toca. Enter no ejecuta nada. Para ejecutar la orden de la
    ficha, Ctrl+E; Esc vuelve a la lista, y Esc otra vez cierra el modal.

help-cmd-sk-title = /sk
help-cmd-sk-summary = Activar o desactivar las skills del agente (solo /sk; sin argumento: estado actual).
help-cmd-sk-detail = /sk on vuelve a inyectar el índice de skills en el system prompt. /sk off lo quita: el agente no ve el índice ni recibe skills nuevas, y la herramienta de cargarlas, que sigue en su lista, contesta que las tienes apagadas — así que no es un filtro que promete silencio, es un «no» dicho en voz alta, con el motivo. Al encenderlas otra vez funcionan al momento en esa misma conversación, sin reescribir el prompt; el índice entra en la siguiente. El ajuste se guarda en [ui] skills_enabled de blazer-client.toml y se aplica en el turno siguiente, sin reiniciar. `/skills pending` lista las propuestas de esta sesión (también `/skill`); este interruptor es `/sk`, o `/skills on` y `/skills off`.
help-cmd-exa-title = /exa
help-cmd-exa-summary = Gestionar la API key de Exa (set, clear, status).
help-cmd-exa-detail = Subcomandos: set <key> (guarda la key), clear (elimina la key), status (muestra la key enmascarada). Exa se usa para búsqueda y recuperación web.

help-cmd-status-title = /status, /st
help-cmd-status-summary = Detalle de la sesión: contexto, ventanas y caché.
help-cmd-status-detail = Abre un modal con el retrato de la sesión actual: modelo y proveedor, carpeta e id, cuánto contexto se está usando (la cifra real de la API o una estimación) y su desglose por categorías, cuánto falta hasta la compactación, las ventanas de suscripción con lo que queda en cada una, y el estado de la caché de esta sesión. A diferencia de /usage, no habla de dinero. También dice si el modo auto lleva revisor, con qué modelo y cuántos bloqueos acumula la sesión, y —en auto— si sus comandos van enjaulados y por qué no.\n`/status` es además la familia del estado y el gasto: `/status usage`, `/status cost` y `/status recap` hacen lo mismo que sus atajos. `/status notify on`, `/status notify off`, `/status notify coder|largas|permisos on|off` y `/status notify segundos <n>` encienden o apagan los avisos, sus tres cajas y el umbral de las tareas largas.
help-cmd-recap-title = /recap, /rc
help-cmd-recap-summary = Resumen de dónde lo dejaste.
help-cmd-recap-detail = Pone en el chat una tarjeta corta con la meta de la conversación, lo que ya se ha avanzado, lo que está atascado y el siguiente paso. La escribe en una llamada aparte el modelo de esta sesión —la misma pareja de proveedor y modelo que enseña la barra—, así que no gasta contexto del agente ni aparece en lo que el modelo principal lee. Si quieres otro modelo para ella, se fija a propósito en /models (hueco «Recap»), y entonces la tarjeta lo dice con cuál se está escribiendo. Al reabrir una sesión tras cerrar la TUI sale solo si la has encendido: está apagada por defecto, porque es una llamada al modelo que nadie ha pedido y desde aquí no se sabe si un proveedor es seguro o le queda cuota. Se enciende en /models (la fila «Recap», eligiendo un modelo; «Apagado» la apaga) o con `[recap] enabled = true` en client.toml, y entonces sale con un aviso mientras llega que nombra ese modelo, reutilizando el último guardado si la conversación no ha avanzado. Con la TUI abierta no salta nunca sola, y /recap escrito a mano funciona siempre, esté encendida o no.
help-cmd-review-title = /review
help-cmd-review-summary = Revisar el diff actual del repositorio.
help-cmd-review-detail = Pide a un modelo que revise lo que el repositorio tiene ahora mismo: los cambios sin confirmar (lo preparado, lo no preparado y la lista de los ficheros nuevos) y, cuando no hay ninguno, el último commit. Lee el diff en una llamada aparte y la respuesta aparece en el chat como una respuesta normal del asistente, así que el siguiente turno puede hablar de ella («arregla el segundo hallazgo»): no ejecuta el bucle del agente ni bloquea la pantalla. El modelo es el de esta sesión salvo que fijes otro en /models (fila «Revisión»).
help-cmd-cost-title = /cost, /spend
help-cmd-cost-summary = La pantalla de gasto.
help-cmd-cost-detail = Abre una pantalla sobre el libro de gasto, donde cada respuesta del modelo, imagen y vídeo queda apuntada con sus tokens, la parte de caché, la latencia y el coste. Arriba eliges el periodo (hoy, semana, mes, trimestre, año, todo: ←→ o 1-6); Tab cambia la vista: por modelo, por día, por tipo (lenguaje/imagen/vídeo), por proveedor, por superficie (la TUI, la web y los agentes que lanzó un MCP mientras no estabas), esta conversación llamada a llamada (dice si una caché perdida fue cambio nuestro o del proveedor) y cuentas, que pregunta a los proveedores que publican saldo (OpenRouter, DeepSeek) cuánto queda. `/cost session` y `/cost accounts` la abren directamente en esa vista, y `/cost mes` (o `/cost month`) en el mes. En modo server se suman las llamadas del server. `e` exporta el periodo a CSV, `r` recarga. `/cost csv [all] [ruta]` sigue exportando sin abrir la pantalla. Un coste con «~» es un máximo o, si el modelo cobra la escritura de la caché más que la entrada nueva, aproximado: la nota de arriba dice cuál de las dos. «+?» indica que alguna llamada no tiene precio conocido: nunca se enseña como 0.
help-cmd-probe-title = /probe, /pb
help-cmd-probe-summary = Pregunta al proveedor sus precios y mide una llamada.
help-cmd-probe-detail = Sondea el proveedor activo en modo directo: lee la tabla de precios que publica (un proxy LiteLLM como PrimaLabs) y la guarda, de modo que el libro de gasto use el precio literal del proveedor y no el del catálogo; hace una llamada mínima y mide primer token, velocidad, quién sirvió la respuesta y el coste que dice el proveedor frente a tokens × precio; y avisa si el catálogo difiere. Con OpenRouter lista además los endpoints del modelo del más barato al más caro. /probe endpoints <modelo> lo hace para cualquier modelo de OpenRouter, sea cual sea tu proveedor, y /probe forget borra los precios guardados del proveedor activo.

help-cmd-usage-title = /usage, /uso
help-cmd-usage-summary = Gasto de esta sesión y ventanas de suscripción.
help-cmd-usage-detail = Imprime en el chat lo que ha costado esta conversación (lenguaje, imágenes y vídeo, con desglose por modelo), lo que ha costado todo hoy, esta semana y este mes, y lo que queda de las ventanas de suscripción del proveedor si las publica. Lee el mismo libro que /cost y la cabecera, así que las cifras coinciden. Un modelo local o sin tarifa sale sin cifra de dinero, no con un 0,00 $ inventado.

help-cmd-context-title = /context, /ctx
help-cmd-context-summary = Ver/declarar la ventana de contexto del modelo.
help-cmd-context-detail = Sin argumentos imprime la ventana declarada para el modelo activo y si está declarada o no. `/context <tokens>` la fija para este modelo (por ejemplo `/context 262144`), `/context clear` la borra para volver al catálogo. Declara el tamaño de la ventana, no el uso: el desglose está en /status.

help-cmd-maxoutput-title = /maxoutput, /mo
help-cmd-maxoutput-summary = Ver/declarar el máximo de tokens de salida.
help-cmd-maxoutput-detail = Sin argumentos muestra el tope de salida declarado para el modelo activo. `/maxoutput <tokens>` lo fija: es cuánto puede escribir el modelo de una vez, no cuánto contexto cabe.

help-cmd-models-title = /models, /mods
help-cmd-models-summary = Elegir modelo por tarea (título, visión, revisión y las demás).
help-cmd-models-detail = Abre el modal de modelos por tarea: una fila por tarea, en el mismo orden en que salen: Título, Filtro web, Visión, Recap, Revisión, Compactación, Revisor del modo auto y Por defecto. Funciona en modo server y en modo directo, con su propio bloque de configuración en cada uno. El título de la sesión es el ejemplo: antes solo existía en server, ahora cada tarea puede tener el suyo.

# El nombre de cada fila del modal de /models.
task-slot-title = Título
task-slot-web-filter = Filtro web
task-slot-vision = Visión
task-slot-recap = Recap
# El nombre de la fila de /review: el modelo que revisa el diff actual.
task-slot-review = Revisión
# El nombre de la fila del resumen que escriben /compact y el escalón automático.
task-slot-compaction = Compactación
task-slot-default = Por defecto
# El nombre de la fila del revisor del modo auto en el modal de /models.
task-slot-decision = Revisor del modo auto
# El modal de /models (app_task_models_modal.rs): la cabecera, los títulos de
# los selectores que presta y el aviso de guardado.
task-models-header-server = pidiendo al servidor · { $url }
task-models-header-direct = configuración local de esta TUI
task-models-picker-provider = Proveedor · { $row }
task-models-picker-model = Modelo · { $row }
task-models-saved = Modelos por tarea guardados en { $path }
# La fila que hereda, y la nota de la fila «Por defecto» en modo servidor: el
# valor guardado sigue siendo «(heredado)» en el fichero, esto es lo que se ve.
task-models-inherited = (hereda)
# La entrada «apagado» de la fila Recap: el valor guardado es «(apagado)»,
# esto es lo que se ve cuando el recap automático está apagado.
task-models-off = Apagado
task-models-footnote-server = { $inherit } = lo que decida el servidor
task-models-footnote-direct = { $inherit } = el modelo principal
# Las columnas de una fila de la lista de perfiles de agente.
agent-form-list-provider = proveedor={ $provider }
agent-form-list-provider-inherited = proveedor=(hereda)
agent-form-list-base = base={ $base }
agent-form-list-model = modelo={ $model }
# La ranura de compactación solo vale si puede con la conversación: una ventana
# más pequeña se ignora y se dice una vez, donde arranca el turno.
compact-slot-ignored = Ranura de compactación ignorada: { $model } tiene { $window } tokens de ventana y el modelo de esta sesión tiene { $session }. Compacta el de la sesión.

help-cmd-agents-title = /agents, /ag
help-cmd-agents-summary = Perfiles de agente: listar, crear, editar y borrar.
help-cmd-agents-detail = Sin argumentos abre la lista de perfiles. `/agents new` crea uno (nombre, prompt, modelo), `/agents delete <nombre>` lo borra. Los perfiles se guardan en disco y sobreviven a los reinicios; el agente activo se cambia desde la lista.

help-cmd-workspace-title = /workspace, /ws
help-cmd-workspace-summary = Listar los workspaces del runner, o vincular esta sesión a uno.
help-cmd-workspace-detail = Necesita servidor: un workspace es de la máquina que ejecuta órdenes para la web y para el coder, no de esta. Sin argumentos los lista — id, nombre, tipo y si cada uno está ocupado ahora mismo — e imprime la forma de la orden. `/workspace attach <id>` vincula esta conversación a ese workspace, que es donde cae lo que el servidor ejecuta para ella. Tus ficheros, tu shell y tu git no cambian: la TUI los ejecuta en tu máquina, en la carpeta desde la que se arrancó.

help-cmd-theme-title = /theme, /th
help-cmd-theme-summary = Listar/cambiar el tema de color (sin args: selector).
help-cmd-theme-detail = Sin argumentos abre el selector con vista previa en vivo: la vista previa cambia al moverte, Enter guarda y Esc devuelve el tema anterior. `/theme <nombre>` lo cambia directo. Solo pinta: no toca el turno en curso.

help-cmd-apiformat-title = /apiformat, /af
help-cmd-apiformat-summary = Elegir el formato de la API: openai o anthropic.
help-cmd-apiformat-detail = Cómo habla la TUI con el proveedor: `openai` (por defecto) o `anthropic`. Cambia el formato de las peticiones, no el modelo.

help-cmd-matrix-title = /matrix, /mx
help-cmd-matrix-summary = Reponer la lluvia Matrix (2s).
help-cmd-matrix-detail = Vuelve a lanzar la lluvia de caracteres de la pantalla de arranque durante dos segundos. Decoración pura: no toca la sesión ni el turno.

# Modes
help-mode-chat-title = /mode chat
help-mode-chat-summary = El modo intermedio: lee sin preguntar y pregunta lo demás.
help-mode-chat-detail = El modo estándar. Leer no pregunta; lo demás pregunta según el agente. En cualquier modo, tus reglas de /permisos pueden prohibir, hacer preguntar o permitir herramientas y comandos concretos.

help-mode-ask-title = /mode ask
help-mode-ask-summary = Pide confirmación UI para cada uso de tool.
help-mode-ask-detail = Cada invocación de tool requiere aprobación explícita del usuario a través de la UI. El modo más seguro para exploración.

help-mode-edit-title = /mode edit
help-mode-edit-summary = Lecturas y ediciones automáticas; los comandos de riesgo bajo también.
help-mode-edit-detail = Las lecturas y las ediciones de archivos ocurren automáticamente. Los comandos bash y git de riesgo bajo (mirar, `git status`, `ls`) pasan sin pregunta; los de riesgo medio o superior requieren revisión UI antes de ejecutarse.

help-mode-auto-title = /mode auto
help-mode-auto-summary = Bypass de permisos: casi todo pasa sin aprobación.
help-mode-auto-detail = Casi todas las tools se ejecutan sin aprobación. Sí acaban en tarjeta: un comando de riesgo crítico, las tools que siempre preguntan (las que gastan dinero, escriben skills o actúan fuera de Blazer) y una acción de riesgo alto que el revisor bloquee. Úsalo con precaución — el agente puede modificar archivos y ejecutar comandos.

help-mode-plan-title = /mode plan
help-mode-plan-summary = Modo de solo lectura y planificación.
help-mode-plan-detail = El agente lee, planifica y escribe su plan y sus listas; cualquier otro cambio se rechaza en vez de preguntarse. Útil para análisis y discusiones de arquitectura.

help-mode-yolo-title = /mode yolo
help-mode-yolo-summary = No pregunta nada: solo frenan las barreras duras y las tools que siempre preguntan.
help-mode-yolo-detail =
    Como /mode auto, pero más: el agente no pide permiso para ninguna
    herramienta. Solo lo detienen las barreras duras (lo que está prohibido de
    raíz) y las herramientas que siempre preguntan, como las que gastan dinero
    o escriben skills. Solo lo puedes poner tú: el agente no puede cambiarse a
    este modo por su cuenta. Si dudas, no lo uses.

# Shortcuts
footer-keys-cancel = Esc cancelar
footer-keys-subagents = Ctrl+Tab sub-agentes

help-key-enter-title = Enter
help-key-ctrl-d-title = Ctrl+D
help-key-ctrl-d-summary = En el selector de sesiones: borrar la sesión resaltada (Ctrl+D dos veces).
help-key-ctrl-d-detail =
    Dentro de /sessions, Ctrl+D arma la sesión resaltada y un segundo Ctrl+D
    sobre esa misma la borra: se van su carpeta y su entrada del índice.
    Moverse de fila o escribir en el filtro cancela. Cuatro casos se niegan, y
    el aviso dice por qué: la sesión abierta, una con un agente trabajando, una
    abierta en otra ventana de Blazer y una que es de otro equipo (se borra
    donde vive).
help-key-enter-summary = Enviar el input, o responder a una pregunta o aprobación pendiente.
help-key-enter-detail = Envía el texto del input al agente. Si un modal está abierto, confirma la selección. Si el agente te pregunta algo, responde con la opción marcada; si pide aprobar una herramienta, aplica la opción marcada (aprobar, aprobar la sesión o denegar).

help-key-shift-enter-title = Shift+Enter
help-key-shift-enter-summary = Insertar un salto de línea en el input.
help-key-shift-enter-detail = Añade un salto de línea sin enviar. Útil para mensajes de múltiples líneas.

help-key-ctrl-enter-title = Ctrl+Enter
help-key-ctrl-enter-summary = Enviar ya (sin interrumpir).
help-key-ctrl-enter-detail = Envía el texto y las imágenes adjuntas como un mensaje «ya»: queda en la cola y el agente lo lee en el siguiente punto seguro, sin cortar la generación actual. Si el agente no está trabajando, se envía como un mensaje normal. Con Enter, en cambio, el mensaje espera al final del turno.

help-key-ctrl-shift-enter-title = Ctrl+Shift+Enter
help-key-ctrl-shift-enter-summary = Redirigir: cancelar y reorientar la tarea actual.
help-key-ctrl-shift-enter-detail = Cancela la generación actual e inyecta tu nuevo texto como un cambio de dirección explícito. Si el agente no está trabajando, se envía como un mensaje que sigue marcado como cambio de dirección. Requiere un terminal con protocolo de teclado Kitty; en el terminal integrado de VSCode puede no registrarse — usa entonces "!steer <texto>" como texto normal, que funciona siempre.

help-key-alt-up-title = Alt+↑
help-key-alt-up-summary = Cambiar un mensaje en cola entre «al final» y «ya».
help-key-alt-up-detail =
    Actúa sobre el primer mensaje tuyo que espera en la cola. Si iba «al final», pasa a «ya» y el agente lo lee en el siguiente hueco (cuando acabe la herramienta o la respuesta que esté escribiendo), sin cortar nada. Si aún no lo ha leído, la misma tecla lo devuelve a «al final», para que salga cuando el agente termine el turno. Las órdenes y los avisos de la app no cambian de tipo.

help-key-bang-steer-title = !steer <texto>
help-key-bang-steer-summary = Prefijo para redirigir la tarea actual del agente.
help-key-bang-steer-detail = Envuelve tu texto en un marcador de cambio de dirección. El agente detiene su enfoque actual y sigue tu nueva instrucción. Funciona incluso cuando el agente está ocupado.

help-key-bang-reminder-title = !reminder <texto>
help-key-bang-reminder-summary = Prefijo para enviar un recordatorio sin interrumpir.
help-key-bang-reminder-detail = Envía el texto y las imágenes adjuntas como un mensaje de recordatorio visible y atenuado. El agente lo lee en el siguiente punto seguro sin interrumpir el trabajo actual.

help-key-esc-title = Esc
help-key-esc-summary = Cerrar modal/menu, cancelar aprobación o limpiar el mensaje con dos pulsaciones.
help-key-esc-detail =
    Dependiendo del contexto: cierra modales abiertos, cancela aprobaciones de
    tools, cierra un aviso o un menú abierto, cancela el aviso de salida de
    Ctrl+C, o en el modal de ayuda vuelve de la ficha a la lista antes de
    cerrar. Con el agente trabajando, cancela la generación en curso y lo que
    tenías en cola sale ahora, en su orden, como si el turno hubiera acabado
    solo; nada vuelve al cuadro de entrada (para eso están Ctrl+T y
    Ctrl+Shift+T).
    Esc nunca borra lo que llevas escrito. Dos Esc seguidos limpian el mensaje,
    y Ctrl+Z lo devuelve: la limpieza va al deshacer como cualquier borrado.

help-key-ctrl-c-title = Ctrl+C
help-key-ctrl-c-summary = Salir de la aplicación (presionar dos veces).
help-key-ctrl-c-detail = Si hay texto seleccionado, en el input o en el chat, lo copia en vez de salir. Si no, la primera pulsación muestra una confirmación de salida y la segunda dentro de 2 segundos cierra la aplicación.

help-key-up-down-title = Flechas arriba/abajo
help-key-up-down-summary = Mover el cursor en el input; en los bordes, historial.
help-key-up-down-detail = Con un menú o selector abierto, mueven la selección. En el input mueven el cursor entre las líneas del texto que estás escribiendo; al llegar arriba del todo recuperan el mensaje anterior, y abajo del todo el siguiente. Nunca mueven la pantalla: eso es Ctrl+flechas. Si mantienes pulsada la flecha arriba con texto a medias, el salto al historial se frena para no sustituir lo que escribías — suéltala y vuelve a pulsar.
help-key-ctrl-up-down-title = Ctrl+flechas arriba/abajo
help-key-ctrl-up-down-summary = Mover la pantalla línea a línea.
help-key-ctrl-up-down-detail = Desplaza la conversación una línea cada vez, sin tocar el cursor ni el historial. Para saltos grandes usa Re Pág / Av Pág.

help-key-ctrl-r-title = Ctrl+R
help-key-ctrl-r-summary = Buscar hacia atrás en el historial del input.
help-key-ctrl-r-detail = Abre una búsqueda sobre lo que ya has escrito. Escribe para filtrar; Ctrl+R o la flecha arriba van a una coincidencia más antigua, Enter lleva la línea al input y Esc devuelve el borrador que tenías. Cualquier otra tecla se queda con la coincidencia y hace allí lo que hace siempre. En /sessions esa misma tecla renombra la sesión resaltada, y el pie de ese selector lo dice.
help-key-ctrl-s-title = Ctrl+S
help-key-ctrl-s-summary = Aparcar el mensaje y vaciar el cuadro.
help-key-ctrl-s-detail = Con texto en el cuadro lo guarda aparte, entero — el cursor donde estaba, las imágenes y los ficheros citados — y deja el cuadro vacío para escribir otra cosa. Cuando ese otro mensaje sale, lo aparcado vuelve solo al cuadro, tal y como estaba. Ctrl+S con el cuadro vacío y algo aparcado lo recupera antes de tiempo. Hay un solo hueco por sesión: aparcar otra cosa sustituye lo anterior y se avisa. La marca «· aparcado» junto al cuadro dice que hay algo esperando.

help-key-1-2-3-title = 1 / 2 / 3
help-key-1-2-3-summary = Aprobar / Aprobar sesión / Denegar tool, o elegir una opción de una pregunta.
help-key-1-2-3-detail = Durante la aprobación de tools: 1 permite una vez, 2 permite para toda la sesión, 3 deniega y opcionalmente envía una explicación. Durante una pregunta del agente, el número de la opción la responde al instante; si la opción es texto libre, el número se escribe en el texto. Si estás escribiendo un mensaje, el número va al texto y no responde: un aviso que aparece mientras escribes espera a que pares dos segundos.

help-key-alt-w-title = Alt+W
help-key-alt-w-summary = Alternar vista de grid de sub-agentes / volver.
help-key-alt-w-detail = Abre o cierra el panel de grid de sub-agentes. Cuando estás en un panel de sub-agente, vuelve al coordinador.

help-key-tab-title = Tab
help-key-tab-summary = Completar el comando del menú o pasar el foco al siguiente sub-agente.
help-key-tab-detail = Con el desplegable de `@` abierto, Tab acepta el fichero señalado y Shift+Tab recorre esa lista hacia atrás. Con el menú de comandos abierto, completa el seleccionado; la flecha derecha, con el cursor al final de la línea, hace lo mismo. En los selectores avanza la selección y en los formularios cambia de campo. Con sub-agentes: en el grid mueve el foco al siguiente panel en vivo; desde el coordinador pasa al siguiente sub-agente sin cambiar de vista. A pantalla completa no hace nada.

help-key-shift-tab-title = Shift+Tab
help-key-shift-tab-summary = Girar el modo de la sesión; en una lista o un formulario, ir hacia atrás.
help-key-shift-tab-detail = Rueda por los modos de la sesión: ask → edit → auto → yolo → plan → ask… Cambia al momento, por el mismo camino que /mode, y vale también para un subagente enfocado, que es una sesión propia. La línea que hay bajo el cuadro de escribir dice siempre en cuál estás. En un modal, una lista o un formulario manda lo de siempre: mueve la selección o el campo hacia atrás, y el modo no cambia detrás del diálogo. El selector de modos sigue en Ctrl+M, y el modo también se escribe: /mode plan.

help-key-alt-digit-title = Alt+0 … Alt+9
help-key-alt-digit-summary = Ir al coordinador (Alt+0) o al sub-agente número N (Alt+1 a Alt+9).
help-key-alt-digit-detail = Alt+0 muestra el agente principal. Alt+1 a Alt+9 abren a pantalla completa el sub-agente en vivo con ese número, contando en el mismo orden que el grid. Si no hay tantos, no hace nada.

help-key-ctrl-t-title = Ctrl+T
help-key-ctrl-t-summary = Traer de vuelta el siguiente mensaje en cola al input.
help-key-ctrl-t-detail = Saca el siguiente mensaje o comando que espera en la cola y lo pone en el input para editarlo. Lo que tuvieras escrito pasa al final de la cola, así que pulsar Ctrl+T varias veces recorre toda la cola sin perder el borrador. Con la cola vacía no hace nada.

help-key-ctrl-shift-t-title = Ctrl+Shift+T
help-key-ctrl-shift-t-summary = Recuperar todos tus mensajes en cola en el cuadro de entrada.
help-key-ctrl-shift-t-detail = Devuelve al cuadro de entrada, en el orden en que iban a salir y separados por una línea en blanco, todos los mensajes que escribiste y siguen en cola, con sus imágenes, delante de lo que tuvieras escrito. No se pierde nada. Los comandos y los avisos internos siguen en cola. Avisa si la cola ya estaba vacía.

help-key-ctrl-a-title = Ctrl+A
help-key-ctrl-a-summary = Seleccionar todo el texto del input.
help-key-ctrl-a-detail = Selecciona todo lo escrito, para copiarlo con Ctrl+C, cortarlo con Ctrl+X o sustituirlo escribiendo encima. Con el input vacío no hace nada.

help-key-ctrl-x-title = Ctrl+X
help-key-ctrl-x-summary = Cortar el texto seleccionado del input.
help-key-ctrl-x-detail = Copia al portapapeles la selección del input y la quita de la caja; Ctrl+Z la recupera. Sin selección no hace nada.

help-key-ctrl-z-title = Ctrl+Z
help-key-ctrl-z-summary = Deshacer el último cambio en el input.
help-key-ctrl-z-detail = Vuelve atrás la última edición del texto del input: escribir, borrar, pegar o cortar.

help-key-ctrl-y-title = Ctrl+Y / Ctrl+Shift+Z
help-key-ctrl-y-summary = Rehacer el cambio que acabas de deshacer.
help-key-ctrl-y-detail = Vuelve a aplicar la edición que Ctrl+Z acaba de deshacer en el input.

help-key-ctrl-v-title = Ctrl+V
help-key-ctrl-v-summary = Pegar: el texto manda; sin texto, la imagen del portapapeles.
help-key-ctrl-v-detail = Con texto en el portapapeles, lo pega en la posición del cursor: en el compositor y en el campo de texto de cualquier modal abierto (los filtros de los selectores, los formularios, la clave del proveedor, el título de una sesión). Ctrl+Shift+V pega lo mismo: es el atajo de pegado de casi todas las terminales de Linux. Si el texto es una o varias rutas de imágenes que existen (con o sin comillas, una por línea), las adjunta en vez de escribirlas. Sin texto, adjunta la imagen del portapapeles. Ojo: Windows Terminal y la terminal de VS Code se quedan Ctrl+V para ellas; ahí llega Ctrl+Shift+V con el pegado de la terminal, y Ctrl+Alt+V o Alt+V también (el último, la imagen).

help-key-alt-v-title = Alt+V
help-key-alt-v-summary = Adjuntar la imagen del portapapeles, sin depender de Ctrl+V.
help-key-alt-v-detail = Adjunta la imagen del portapapeles al siguiente mensaje aunque el portapapeles tenga también texto. Es el atajo que funciona en Windows Terminal y en la terminal de VS Code, que se quedan Ctrl+V para ellas (allí también llega Ctrl+Alt+V): con una captura y nada de texto, la terminal no manda ningún pegado y este atajo llega igual.

help-key-ctrl-w-title = Ctrl+W / Ctrl+Retroceso
help-key-ctrl-w-summary = Borrar la palabra anterior al cursor.
help-key-ctrl-w-detail = Borra la palabra a la izquierda del cursor en el input. Ctrl+Retroceso hace lo mismo y, además, borra la última palabra de los filtros y campos de los modales.

help-key-ctrl-delete-title = Ctrl+Supr
help-key-ctrl-delete-summary = Borrar la palabra siguiente al cursor.
help-key-ctrl-delete-detail = Borra desde el cursor hasta el final de la palabra siguiente. Supr, sin Ctrl, borra solo la letra siguiente.

help-key-ctrl-arrows-title = Ctrl+← / Ctrl+→
help-key-ctrl-arrows-summary = Mover el cursor palabra a palabra.
help-key-ctrl-arrows-detail = Salta a la palabra anterior o siguiente del input. Con Shift, la selección se extiende hasta allí.

help-key-shift-arrows-title = Shift+flechas, Inicio y Fin
help-key-shift-arrows-summary = Seleccionar texto del input.
help-key-shift-arrows-detail = Con Shift, las flechas izquierda y derecha, Inicio y Fin extienden la selección del input. Cualquier tecla de texto la sustituye.

help-key-ctrl-m-title = Ctrl+M
help-key-ctrl-m-summary = Abrir el selector de modo.
help-key-ctrl-m-detail = Abre el selector de modos (chat, ask, edit, auto, yolo, plan), igual que /mode sin argumentos. Para girar el modo sin abrir nada está Shift+Tab.

help-key-ctrl-tab-title = Ctrl+Tab / Alt+→
help-key-ctrl-tab-summary = Recorrer los sub-agentes, y abrirlos a pantalla completa.
help-key-ctrl-tab-detail = Lo que hacía Shift+Tab con los sub-agentes hasta el 07-12: desde el coordinador o el grid, abre a pantalla completa el primer sub-agente; a pantalla completa pasa al siguiente, y después del último vuelve al grid. Tab sigue saltando entre paneles y Alt+0…9 sigue yendo al que toca. Muchas terminales no entregan Ctrl+Tab (Windows Terminal lo usa para sus propias pestañas): Alt+→ y Alt+← hacen exactamente lo mismo y siempre llegan.

help-key-ctrl-k-title = Ctrl+K
help-key-ctrl-k-summary = En el selector de providers: editar la clave del seleccionado.
help-key-ctrl-k-detail = Abre el campo de la clave API del proveedor seleccionado, o el formulario si es uno personalizado. Dentro de ese campo, Ctrl+K muestra u oculta la clave. Fuera del selector no hace nada.

help-key-ctrl-l-title = Ctrl+L
help-key-ctrl-l-summary = Repintar la pantalla.
help-key-ctrl-l-detail = Vuelve a dibujar toda la pantalla, por si quedan restos de otra ventana o el dibujo se ha descuadrado. No toca la sesión.

help-key-ctrl-shift-n-title = Ctrl+Shift+N
help-key-ctrl-shift-n-summary = Abrir una sesión nueva junto a las demás.
help-key-ctrl-shift-n-detail = Crea una sesión nueva y la deja activa, sin pedir confirmación aunque la actual tenga mensajes. La anterior no se borra.

help-key-backslash-enter-title = \ + Enter
help-key-backslash-enter-summary = Salto de línea sin enviar, alternativo a Shift+Enter.
help-key-backslash-enter-detail = Si la barra invertida está justo antes del cursor y pulsas Enter, la barra se convierte en salto de línea y no se envía nada. Sirve en terminales que no distinguen Shift+Enter, como el integrado de VSCode. No funciona mientras el agente pregunta o pide aprobar algo.

help-key-mouse-wheel-title = Rueda del ratón
help-key-mouse-wheel-summary = Desplazar lo que hay bajo el puntero.
help-key-mouse-wheel-detail = Sobre un modal, desplaza su lista o su contenido. Sobre un panel de sub-agente, desplaza ese panel. En cualquier otro sitio, desplaza la conversación.

help-key-mouse-click-title = Clic
help-key-mouse-click-summary = Abrir el resultado de una herramienta o elegir una opción.
help-key-mouse-click-detail = Clic en la línea de una herramienta: abre su resultado completo. Clic en una opción de una pregunta del agente: la elige y responde al instante. En los selectores, selecciona la fila pulsada. En la barra de desplazamiento, salta a esa posición.

help-key-mouse-drag-title = Arrastrar
help-key-mouse-drag-summary = Seleccionar texto del chat; al soltar, se copia.
help-key-mouse-drag-detail = Arrastra sobre la conversación para seleccionar. Al soltar el botón, si hay texto seleccionado se copia al portapapeles. Cerca del borde superior o inferior del chat, la selección sigue desplazándose. Arrastrar la barra de desplazamiento mueve la vista.

help-key-pageup-pagedown-title = PageUp/PageDown
help-key-pageup-pagedown-summary = Desplazar la vista de la conversación.
help-key-pageup-pagedown-detail = Desplaza la transcripción del chat hacia arriba o abajo. Para ir al inicio o al final del texto del input, usa Inicio y Fin.

# Tools
help-tool-read-file-title = read_file
help-tool-read-file-summary = Leer contenido de archivo con offset/limit opcional.
help-tool-read-file-detail = Lee un archivo del workspace. Soporta parámetros offset y limit para archivos grandes. Solo lectura y seguro para ejecución automática.

help-tool-write-file-title = write_file
help-tool-write-file-summary = Escribir/crear archivo (reemplazo completo de contenido).
help-tool-write-file-detail = Crea o sobreescribe un archivo con el contenido dado. Operación destructiva — reemplaza el archivo completo.

help-tool-edit-file-title = edit_file
help-tool-edit-file-summary = Editar archivo por reemplazo exacto de cadena o rangos de líneas.
help-tool-edit-file-detail = Edición precisa de archivos usando reemplazo de cadena o rangos de líneas explícitos. Más seguro que write_file ya que solo cambia lo especificado.

help-tool-list-dir-title = list_dir
help-tool-list-dir-summary = Listar contenido de directorio con metadatos.
help-tool-list-dir-detail = Muestra el contenido del directorio incluyendo nombre, tamaño, fecha de modificación y tipo archivo/directorio. Solo lectura.

help-tool-move-file-title = move_file
help-tool-move-file-summary = Mover o renombrar archivo o directorio.
help-tool-move-file-detail = Mueve o renombra una entrada del sistema de archivos de origen a destino. Destructivo — cambia la estructura del sistema de archivos.

help-tool-copy-file-title = copy_file
help-tool-copy-file-summary = Copiar archivo a una nueva ruta.
help-tool-copy-file-detail = Crea una copia de un archivo en una nueva ubicación. Puede sobreescribir el destino si existe.

help-tool-grep-title = grep
help-tool-grep-summary = Buscar contenido de archivos usando patrones regex.
help-tool-grep-detail = Usa ripgrep para búsqueda rápida de contenido con soporte de regex. Solo lectura.

help-tool-glob-title = glob
help-tool-glob-summary = Encontrar archivos por patrón glob.
help-tool-glob-detail = Encuentra archivos que coinciden con patrones como "**/*.rs" o "src/**/mod.rs". Solo lectura.

help-tool-bash-title = bash
help-tool-bash-summary = Ejecutar un comando shell con timeout.
help-tool-bash-detail = Ejecuta un comando shell. El nivel de peligro varía según el comando. Soporta configuración de timeout.

help-tool-git-title = git
help-tool-git-summary = Ejecutar operaciones de git.
help-tool-git-detail = Las operaciones de lectura (status, log, diff) son seguras. Las operaciones de escritura (commit, push) necesitan aprobación.

help-tool-web-fetch-title = web_fetch
help-tool-web-fetch-summary = Descargar una URL y procesar su contenido.
help-tool-web-fetch-detail = Descarga y procesa una URL. El contenido se devuelve como texto. Requiere acceso a red.

help-tool-web-search-title = web_search
help-tool-web-search-summary = Buscar en la web y devolver resultados.
help-tool-web-search-detail = Realiza una búsqueda web y devuelve resultados estructurados. Requiere acceso a red.

help-tool-sub-agent-title = sub_agent
help-tool-sub-agent-summary = Lanzar un sub-agente especializado para tareas complejas.
help-tool-sub-agent-detail = Crea un sub-agente con el mismo modelo para trabajo enfocado. Usa una sesión volátil con salida estructurada.

help-tool-swarm-spawn-title = swarm_spawn
help-tool-swarm-spawn-summary = Proponer un nuevo sub-agente especializado (requiere aprobación).
help-tool-swarm-spawn-detail = Disponible solo para el coordinador cuando el modo swarm está activo. Cada lanzamiento requiere aprobación del usuario.

help-tool-swarm-message-title = swarm_message
help-tool-swarm-message-summary = Mensaje inter-agente de par a par.
help-tool-swarm-message-detail = Envía un mensaje entre agentes en un swarm con notificación al coordinador. Disponible para todos los agentes del swarm.

help-tool-lsp-title = lsp
help-tool-lsp-summary = Consultar LSP para hover, definiciones, referencias.
help-tool-lsp-detail = Consultas del Language Server Protocol. Solo lectura — proporciona inteligencia de código sin modificaciones.

help-tool-ask-user-title = ask_user
help-tool-ask-user-summary = Hacer una pregunta al usuario.
help-tool-ask-user-detail = Permite al LLM hacer preguntas sin romper su cadena de pensamiento.

help-tool-oracle-call-title = oracle_call
help-tool-oracle-call-summary = Consultar un modelo oráculo potente en la nube.
help-tool-oracle-call-detail = Consulta un modelo potente en la nube cuando se está atascado en un problema complejo. Siempre requiere aprobación del usuario — consume tokens/dinero.

help-tool-todo-create-title = todo_create
help-tool-todo-create-summary = Añadir nuevos elementos a la lista de tareas.
help-tool-todo-create-detail = Crea nuevos elementos de tarea con texto, prioridad y estado.

help-tool-todo-read-title = todo_read
help-tool-todo-read-summary = Leer el estado actual de la lista de tareas.
help-tool-todo-read-detail = Devuelve el estado actual de todos los elementos de tarea. Solo lectura.

help-tool-memory-save-title = memory_save
help-tool-memory-save-summary = Escribir o actualizar un archivo de memoria.
help-tool-memory-save-detail = Escribe contenido markdown en un archivo de memoria en ámbito de workspace, plataforma o global.

help-tool-memory-read-title = memory_read
help-tool-memory-read-summary = Leer un archivo de memoria.
help-tool-memory-read-detail = Lee contenido de un archivo de memoria, opcionalmente enmarcado a una sección específica.

help-tool-skill-write-title = skill_write
help-tool-skill-write-summary = Escribir o sobreescribir un archivo de skill.
help-tool-skill-write-detail = Crea o actualiza un archivo markdown procedimental de skill.

help-tool-mcp-call-title = mcp_call
help-tool-mcp-call-summary = Llamar a una herramienta externa proporcionada por un servidor MCP.
help-tool-mcp-call-detail = Invoca una herramienta de un servidor Model Context Protocol conectado.

help-tool-activate-goal-title = activate_goal
help-tool-activate-goal-summary = Activar Goal Mode con un objetivo verificable.
help-tool-activate-goal-detail = Establece el objetivo activo del agente e inicia el bucle de verificación de finalización/estancamiento. El agente trabaja hasta que se cumplan las condiciones duras o se detecte estancamiento.

help-tool-ocr-title = ocr
help-tool-ocr-summary = Ejecutar OCR en un archivo PDF adjunto.
help-tool-ocr-detail = Extrae texto de documentos PDF usando OCR y lo devuelve como Markdown.

help-tool-super-shell-spawn-title = super_shell_spawn
help-tool-super-shell-spawn-summary = Lanzar un shell interactivo respaldado por PTY.
help-tool-super-shell-spawn-detail = Crea un nuevo bash interactivo detrás de un pseudo-terminal para ejecución persistente de comandos.

help-tool-screenshot-title = screenshot
help-tool-screenshot-summary = Capturar una captura de pantalla de todo el escritorio.
help-tool-screenshot-detail = Toma una captura de pantalla del escritorio. Requiere la función computer-use.

help-tool-browser-open-title = browser_open
help-tool-browser-open-summary = Abrir un navegador Chromium headed.
help-tool-browser-open-detail = Lanza una sesión de navegador Chromium. Requiere la función browser. La sesión persiste entre llamadas.

# Concepts
help-concept-goal-mode-title = Goal Mode
help-concept-goal-mode-summary = Un objetivo con contrato de finalización verificable, no un solo prompt.
help-concept-goal-mode-detail = En vez de responder una vez, el agente itera hasta cumplir condiciones duras (comandos con exit code) y criterios blandos (juzgados por un revisor con contexto acotado). Se activa con /goal. Se detiene solo al cumplir el contrato o al detectar estancamiento (misma tool repetida, diff sin cambios, error recurrente). No cambia los permisos de tools.

help-concept-mode-vs-goal-title = /mode vs /goal
help-concept-mode-vs-goal-summary = Ejes ortogonales: permisos de tools vs objetivo de trabajo.
help-concept-mode-vs-goal-detail = /mode (chat/ask/edit/auto/plan) controla cuánta aprobación piden las tools. /goal fija un objetivo con contrato de finalización. Son independientes: puedes tener un goal en modo ask (te preguntan por cada tool pero el loop no para hasta cumplir) o en auto (sin supervisión).

help-concept-swarm-title = Swarm / sub-agentes
help-concept-swarm-summary = Varios agentes en paralelo coordinados, cada uno con su sesión.
help-concept-swarm-detail = El agente puede lanzar sub-agentes (o un swarm coordinado) que trabajan en paralelo, cada uno con su propia sesión y contexto. Alt+W muestra la rejilla de sub-agentes; Tab salta entre sus paneles y Ctrl+Tab (o Alt+→) los recorre a pantalla completa. Útil para dividir tareas grandes o explorar varias vías a la vez.

help-concept-compaction-title = Compactación de sesión
help-concept-compaction-summary = Al llenarse el contexto, se resume lo viejo y se sigue.
help-concept-compaction-detail = Cuando el contexto se acerca al límite del modelo, blazer resume automáticamente los mensajes más viejos en un resumen y mantiene los recientes, dejando una marca persistente "Sesión compactada". El original no se pierde en disco (se enlaza a la sesión padre). Así la conversación puede continuar sin chocar con el límite del modelo.

help-concept-providers-routing-title = Providers y routing
help-concept-providers-routing-summary = Distintos modelos/endpoints por rol (chat, oracle, OCR, títulos...).
help-concept-providers-routing-detail = Un provider es un endpoint de modelo (local, LAN o cloud). El routing asigna qué provider/modelo usa cada rol: chat principal, oracle (consultas), OCR, generación de títulos, embeddings. Se configura con /provider y en Ajustes→Routing. El contexto por modelo (p.ej. 262k de un modelo local) lo declara el usuario y persiste.

help-concept-projects-memory-title = Proyectos y memoria
help-concept-projects-memory-summary = Agrupa sesiones por proyecto; memoria propia o compartida.
help-concept-projects-memory-detail = Un proyecto agrupa sesiones relacionadas y puede tener su propio agente (instrucciones, tools, conocimiento) y memoria. Una sesión creada dentro de un proyecto queda ligada a él. La memoria puede ser propia del proyecto o compartida con otro (p.ej. "zorro").

# Tarjeta de aprobación de generación (imagen / vídeo)
genapp-title-image = Generar imagen · { $operation }
genapp-title-video = Generar vídeo · { $operation }
genapp-will-do = Qué hará
genapp-no-description = El agente pide ejecutar { $tool } (no dio ningún motivo).
genapp-prompt = Prompt
genapp-model = Modelo
genapp-quality = Calidad
genapp-resolution = Resolución
genapp-aspect = Proporción
genapp-duration = Duración
genapp-count = Cuántas
genapp-file = Guardar en
genapp-material = Adjunto
genapp-default = por defecto
genapp-cost = Coste
genapp-cost-loading = consultando el precio…
genapp-cost-failed = desconocido: no se pudo consultar el precio ({ $why })
genapp-cost-unknown = desconocido: fal no publica precio para este modelo
genapp-cost-not-published = se sabe al ejecutarse: este proveedor no publica el precio de antemano
genapp-background = Fondo
genapp-reasoning-effort = Esfuerzo de razonamiento
genapp-cost-price-page-one = 1 imagen en calidad { $quality }, { $width }×{ $height } según la página de precios de fal — imágenes más grandes, prompts más largos y más razonamiento cuestan más
genapp-cost-price-page = { $count } imágenes en calidad { $quality }, { $width }×{ $height } según la página de precios de fal — imágenes más grandes, prompts más largos y más razonamiento cuestan más
genapp-cost-price-page-unknown = no lo sé: la página de precios de fal no publica la calidad { $quality } para { $width }×{ $height }
genapp-cost-from = desde
genapp-material-dropped = { $model } no tiene campo para «{ $slot }» ({ $count }); no llegará al modelo y se cobra igual
genapp-cannot = No se puede ejecutar: { $reason }
genapp-rejected-invalid = No ejecutada: la llamada no era válida ({ $reason }). Corrígela y vuelve a pedirla.
genapp-background-title = Una generación espera tu permiso
genapp-background-body = «{ $name }» quiere generar una imagen o un vídeo. Abre esa sesión para ver el coste y decidir.
genapp-always-asks = Generar cuesta dinero, así que siempre pregunta, en cualquier modo.
genapp-cannot-stop = Una vez enviada, esta generación ya no se puede parar; se cobra igual.
genapp-key-generate = generar
genapp-key-cancel = cancelar
genapp-key-next = siguiente campo
genapp-key-prev = campo anterior
genapp-key-change = cambiar

# ==============================================================================
# /generacion — los niveles de generación de esta TUI (app_generation_tiers_modal.rs)
# ==============================================================================
generation-tiers-title = Generación · niveles
generation-tiers-subtitle = Lo que usa el agente al generar desde esta TUI · el esfuerzo es calidad (imagen) o resolución (vídeo)
generation-kind-image = Imagen
generation-kind-video = Vídeo
generation-tier-line = { $kind } · { $family } { $model } esfuerzo { $effort }
generation-no-effort = (ninguno)
generation-no-effort-adjust = sin ajuste de esfuerzo
generation-accepts = admite { $efforts }
generation-options-at-call = opciones las comprueba el proveedor al llamar
generation-typing-hint = Escribe un endpoint de fal (con «/») u «openrouter:<modelo>» para usar uno que no está en la lista.
generation-tiers-saved = Niveles de generación guardados en { $path }. Las conversaciones abiertas reciben un aviso del cambio en su siguiente turno.
generation-add-hint = «+» pega el id de un modelo de fal para añadirlo: baja su esquema (que es gratis), lee qué sabe hacer y lo apunta en generation-models.json.
generation-add-prompt = Modelo de fal:
generation-add-keys = [Enter] importar · [Esc] cancelar
generation-add-downloading = Bajando el esquema de { $id }…
generation-model-added = Añadido { $id }: { $operations }. Ya se puede elegir en los niveles.
generation-model-add-failed = No se pudo añadir: { $error }
gen-op-t2i = crear imagen
gen-op-edit = editar imagen
gen-op-t2v = texto a vídeo
gen-op-i2v = imagen a vídeo
gen-op-ref = referencias a vídeo
gen-op-v2v = editar vídeo
gen-op-continue = continuar vídeo

# /usage
usage-title = Uso — { $provider } · { $model }
usage-no-windows = Este proveedor no publica consumo de suscripción, así que no hay ventanas de cuota que mostrar. No es un fallo: es que no lo dice.
usage-context = Contexto
usage-conversation = Esta conversación
usage-conversation-empty = todavía no se ha gastado nada
usage-call-one = 1 llamada
usage-calls = { $n } llamadas
usage-images = imágenes { $cost }
usage-video = vídeo { $cost }
usage-all = Todas las conversaciones: hoy { $today } · esta semana { $week } · este mes { $month }
usage-more = /cost abre el desglose completo (por modelo, por día, por periodo).
usage-tokens = Tokens de esta sesión: { $input } entrada · { $output } salida
# Gasto cuando el catálogo no sabe ponerle precio, y las ventanas de cuota.
usage-spend-header = Gasto
usage-spend-tokens = { $input } tok entrada · { $output } tok salida
usage-spend-no-price = sin tarifa publicada para este modelo
usage-spend-no-rate = sin tarifa publicada
usage-caveat-upper-bound = Estimación máxima: no se guarda cuántos tokens vinieron de caché, y esos se cobran más baratos.
usage-caveat-approximate = Estimación aproximada: no se guarda el reparto de caché, y en este modelo escribir la caché cuesta más que leer entrada nueva.
usage-window-line = { $mark }{ $label } queda { $percent }%   (ventana de { $window }){ $reset }
usage-window-resets = vuelve en { $time }
usage-window-unknown = desconocida
usage-window-days = { $days } días
usage-window-hours = { $hours } h
usage-window-minutes = { $minutes } min

# Pantalla /cost
costm-title = Coste · { $period }
costm-period-today = Hoy
costm-period-week = Semana
costm-period-month = Mes
costm-period-quarter = Trimestre
costm-period-year = Año
costm-period-all = Todo
costm-view-models = Modelos
costm-view-days = Días
costm-view-kinds = Tipos
costm-view-providers = Proveedores
costm-view-surfaces = Superficies
costm-view-conversation = Conversación
costm-view-accounts = Cuentas
costm-col-calls = llam.
costm-col-in = entr.
costm-col-cache = caché
costm-col-out = sal.
costm-col-cost = coste
costm-col-share = parte
costm-key-model = modelo
costm-key-day = día
costm-key-kind = tipo
costm-key-provider = proveedor
costm-key-surface = superficie
costm-empty = No hay nada registrado en este periodo.
costm-accounts-none = Todavía no hay ningún proveedor que mostrar.
costm-accounts-intro = Lo que queda en cada cuenta, donde el proveedor lo dice. «Gastado» es lo que Blazer registró para él en el periodo.
costm-accounts-server-failed = no se pudo preguntar al servidor: { $why }
costm-account-not-published = no lo dice
costm-account-no-key = sin clave para preguntar
costm-account-loading = preguntando…
costm-account-failed = no se pudo preguntar: { $why }
costm-account-left = quedan { $amount }
costm-accounts-spent-note = La primera cifra es lo que Blazer registró gastar en este periodo; el saldo es el del propio proveedor.
costm-disk = El libro guarda { $files } ficheros de mes, { $size } en total.
costm-reloaded = Recargado.
costm-key-period = periodo
costm-key-view = vista
costm-key-scroll = desplazar
costm-key-reload = recargar
costm-key-export = exportar CSV
costm-key-close = cerrar
costm-server-loading = Servidor: preguntando…
costm-server-ready = Servidor: se han sumado { $calls }.
costm-server-truncated = (solo se muestran las más recientes)
costm-server-off = Servidor: su libro está apagado, así que sus llamadas a modelos no se cuentan. El libro del servidor va encendido por defecto; un `BLAZER_LEDGER=off` lo apaga.
costm-server-failed = Servidor: no se pudo preguntar — { $why }
costm-pending = Aún sin subir: { $calls } llamadas ({ $amount }), todavía solo en este ordenador.
costm-cache-last-loss = Última pérdida de caché
costm-cache-section = Sección modificada
costm-cache-reread = Tokens releídos
costm-cache-estimated = (estimación: entrada no servida desde caché)
genapp-slot = Hueco
genapp-key-slot = hueco

# /key
cmddesc-key = Guardar una clave de API sin pegarla en el chat
help-cmd-key-title = /key, /k
help-cmd-key-summary = Guarda una clave de API en privado.
help-cmd-key-detail = `/key fal` abre un campo donde la clave se ve como puntos y se guarda solo en el almacén de credenciales (~/.blazer/auth.json, legible solo por ti). Sirve para servicios que no son un proveedor de chat — fal para generar imagen y vídeo, sobre todo. Una clave pegada en la conversación iría al proveedor del modelo y al registro de la sesión; esto nunca. La variable de entorno (FAL_KEY, OPENROUTER_API_KEY…) sigue valiendo y manda sobre el almacén.
key-usage = Uso: /key <servicio> — por ejemplo /key fal (o /gen key). La clave se escribe en un campo privado, nunca en el chat.
key-bad-id = «{ $id }» no es un nombre válido (solo letras, números, - _ .).
key-title = Clave de API · { $id }
key-intro = Escribe o pega la clave de { $id }. Se ve como puntos.
key-where = Se guarda en ~/.blazer/auth.json (privado, solo tuyo). No se vuelve a mostrar ni se manda a ningún modelo.
key-hint-save = guardar
key-hint-cancel = cancelar
key-hint-clear = borrar todo
key-empty = No has escrito nada.
key-saved = Clave de { $id } guardada. Vale desde la siguiente petición.
key-failed = No se pudo guardar la clave: { $error }
cache-lost-reopened = ⚠ caché perdida en la primera llamada tras reabrir la sesión{ $gap}: no hay una llamada anterior en esta ejecución con la que comparar, y los proveedores solo guardan la caché unos minutos
costm-fal-needs-admin = fal solo da el saldo a una clave de administrador. Pon FAL_ADMIN_KEY, o guarda una con /gen key fal-admin.
genapp-on = sí
genapp-off = no

cmddesc-todo = Listas de tareas del proyecto: verlas, soltar y borrar
help-cmd-todo-title = /todo, /todos
help-cmd-todo-summary = Las listas de tareas del proyecto.
help-cmd-todo-detail = Cada lista tiene su id (L1, L2…) y está libre o enganchada a una sesión. `/todo` las enseña con quién tiene cada una. `/todo release` suelta la de esta sesión y `/todo release L3` suelta cualquiera, por ejemplo la de una sesión que se quedó colgada; la lista se queda, libre para otra sesión. `/todo delete L3` la borra del todo. Al arrancar Blazer todas salen libres, pero cada sesión recupera la suya.
todo-strip-title = Tareas { $done }/{ $total }
todo-cmd-none = Este proyecto no tiene listas de tareas.
todo-cmd-holder-this = esta sesión
todo-cmd-holder-other = sesión { $session }
todo-cmd-holder-free = libre
todo-cmd-released = { $id } queda libre: sigue en el proyecto para la sesión que la tome.
todo-cmd-deleted = { $id } borrada.
todo-cmd-no-own = Esta sesión no tiene lista. `/todo` enseña las del proyecto.
todo-cmd-usage = Uso: `/todo`, `/todo release [Lx]`, `/todo delete Lx`.
queue-already-empty = La cola ya estaba vacía.

cmddesc-skill = Skills propuestas en esta sesión: guardar o descartar
help-cmd-skills-title = /skills
help-cmd-skills-summary = Las órdenes de skills: las propuestas y el interruptor.
help-cmd-skills-detail =
    `/skills` junta las dos cosas que había sueltas y con nombres confundibles:
    `/skills pending` (también `/skill`) enseña las skills que Blazer ha
    propuesto en esta sesión, para guardarlas o descartarlas;
    `/skills on` y `/skills off` (también `/sk on` y `/sk off`) encienden o
    apagan las skills del agente, y `/sk` sin argumentos dice cómo están.
    Una `/skills` sola enseña esta lista y no manda nada al modelo.

help-cmd-skill-title = /skill
help-cmd-skill-summary = Las skills que Blazer propone en esta sesión.
help-cmd-skill-detail = Al acabar un turno con trabajo, Blazer puede proponer guardar lo aprendido como skill. No se guarda nada hasta que aceptas: `/skill si` guarda la última propuesta tal cual, `/skill no` la descarta y `/skill` las lista con su id (`/skill si P2` para una concreta). También puedes decírselo al agente («sí, guárdala»). Si sigues sin mencionarla, no se guarda, pero queda en la lista de esta sesión.
skill-proposal-notice = 💡 Propuesta de skill { $id }: **{ $name }** — { $description }. Solo se guarda si aceptas: `/skill si` · `/skill no`, o díselo al agente.
skill-proposal-save =   [ Guardar skill ]   (igual que /skill si { $id })
skill-proposal-reject =   [ Rechazar ]   (igual que /skill no { $id })
skill-proposal-settled = 💡 Propuesta de skill { $id } ({ $name }): ya respondida.
skill-cmd-none = No hay skills propuestas en esta sesión.
skill-cmd-nothing-open = No hay ninguna propuesta pendiente. `/skill` las lista.
skill-cmd-saved = Skill { $name } guardada.
skill-cmd-rejected = Propuesta { $name } descartada; sigue en la lista de esta sesión.
skill-cmd-status-saved = guardada
skill-cmd-status-rejected = descartada
skill-cmd-status-open = sin guardar
skill-cmd-usage = Uso: `/skill`, `/skill si [Pn]`, `/skill no [Pn]`.

perm-user = Tus reglas
perm-project = Reglas de este proyecto
perm-none = (ninguna)
perm-deny = Prohibido
perm-ask = Preguntar
perm-allow = Permitido
perm-hint = Prohibido se rechaza siempre, también en YOLO. Preguntar pide permiso en cualquier modo. Permitido no pregunta (salvo gastar dinero, tocar skills, escribir fuera o comandos críticos). Gana la más estricta. Ejemplos: /permisos deny bash(rm -rf *) · /permisos allow bash(cargo test*) · /permisos proyecto ask write_file(config/**) · /permisos quitar <regla>
perm-added = Regla { $rule } añadida a { $list }. Vale desde la siguiente llamada.
perm-removed = Regla { $rule } quitada.
perm-not-found = No hay ninguna regla { $rule }.
perm-usage = uso: /permisos | /permisos [proyecto] deny|ask|allow <regla> | /permisos [proyecto] quitar <regla>
perm-no-home = No hay carpeta de usuario donde guardar los permisos.
perm-save-failed = No se pudo guardar { $path }: { $error }
cmddesc-permissions = Tus reglas de permisos: prohibir, preguntar o permitir herramientas y comandos — /permisos deny|ask|allow <regla>
help-cmd-permissions-title = /permisos, /permissions, /perm
help-cmd-permissions-summary = Tus reglas para prohibir, hacer preguntar o permitir herramientas y comandos concretos.
help-cmd-permissions-detail = Van por encima del modo de la sesión. Prohibido se rechaza siempre, también en YOLO; Preguntar pide permiso en cualquier modo; Permitido no pregunta (gastar dinero, tocar skills, escribir fuera y los comandos críticos preguntan igual). Una regla es el nombre de la herramienta (web_fetch) o el nombre con un patrón (bash(git push*), write_file(secrets/**)). /permisos las lista; /permisos deny|ask|allow <regla> añade una tuya y /permisos proyecto … una del proyecto; /permisos quitar <regla> la quita. Se guardan en ~/.blazer/permissions.json y en .blazer/permissions.json en la raíz del repo; gana la más estricta.
swarm-msg-delivered = Entregado
swarm-msg-from = De
swarm-msg-to = Para
swarm-msg-mode = Modo
swarm-msg-state = Estado
swarm-msg-mode-never-wake = recordatorio: no despierta al destinatario
swarm-msg-mode-if-idle = mensaje: despierta al destinatario si está parado
swarm-msg-mode-interrupt = aviso urgente: interrumpe lo que hace el destinatario

prompt-commands-intro = Órdenes que la persona puede escribir en la TUI. Tú no puedes ejecutarlas: si su mensaje parece una orden que no existe o está mal escrita, dile cuál quería decir y qué hace, y que la escriba para ejecutarla.
cmd-family-unknown = No conozco «{ $word }» dentro de /{ $family }. Esto es lo que hay:
cmd-family-list = Órdenes de /{ $family } (se escriben /{ $family } <orden>):
cmd-family-line =   /{ $family } { $sub } — { $desc }
prompt-commands-needs-server = solo en modo servidor
prompt-commands-next-turn = vale desde el siguiente turno
prompt-commands-modes = Modos de sesión que acepta /mode: { $modes }. Cualquier otro valor es un error y no cambia nada.
cmd-unknown-did-you-mean = `{ $command }` no es una orden. ¿Querías `{ $suggestion }`? No he enviado nada; si vuelves a pulsar Enter con esa línea, la envío tal cual.
cmd-next-turn =  ·  se aplica en el siguiente turno (la generación en curso sigue con lo anterior)
cmd-key-in-subagent = En el panel de un subagente no se ejecutan órdenes, así que no envío una clave tecleada aquí. Escribe /key <servicio> en el panel principal.
agent-delete-not-found = No existe un perfil llamado '{ $name }'.
cmd-cost-unknown-arg = /cost '{ $arg }' no existe. Uso: /cost (pantalla) | /cost session | /cost accounts | /cost csv
cmd-thinking-on = Pensamiento visible: los bloques de razonamiento se muestran en la conversación.
cmd-thinking-off = Pensamiento oculto: los bloques de razonamiento no se muestran.
cmd-lang-unknown = Idioma '{ $arg }' desconocido. Opciones: /lang es | /lang en
cmddesc-toolmode = Ver y forzar el modo de herramientas (nativo o texto) del modelo
help-cmd-toolmode-title = /toolmode, /tm
help-cmd-toolmode-summary = Ver si el modelo va en nativo o en texto, por qué, y forzarlo.
help-cmd-toolmode-detail = Sin argumentos dice el modo del modelo de la sesión y de dónde sale: un ajuste a mano en client.toml, una entrada del catálogo o el formato de API. `/toolmode native` y `/toolmode text` lo fuerzan; `/toolmode auto` devuelve la decisión al catálogo. En modo servidor el ajuste se guarda por modelo en el servidor (POST /api/backend/set-model-tool-mode) y vale desde el siguiente turno.
toolmode-status = Modo de herramientas de { $model }: { $mode } — { $why }.
toolmode-set = Modo de herramientas de { $model }: { $mode } (forzado).
toolmode-set-no-native-tools = Modo de herramientas de { $model }: { $mode } (forzado). Ojo: el catálogo dice que este modelo anuncia tool calling nativo, y en modo texto no llamará a ninguna herramienta: contesta en prosa y el turno se acaba. `/toolmode native` se las devuelve.
toolmode-error = No se pudo cambiar el modo de herramientas: { $error }
toolmode-server-error = El servidor rechazó el cambio (HTTP { $status }).
toolmode-no-model = No hay un modelo activo del que hablar.
toolmode-usage = Uso: /toolmode | /toolmode native | /toolmode text | /toolmode auto
toolmode-native = nativo
toolmode-text = texto
toolmode-auto = auto
toolmode-why-manual = ajuste a mano en client.toml ([connection] tool_mode = { $value })
toolmode-why-catalog-model = el catálogo fija este modo para el modelo
toolmode-why-catalog-yes = el catálogo dice que el modelo anuncia tool calling
toolmode-why-catalog-no = el catálogo no dice que el modelo anuncie tool calling
toolmode-why-api-format = proveedor sin catálogo; decide el formato de API { $format }
toolmode-why-server = el servidor lo resuelve para el modelo activo ({ $mode })
toolmode-why-server-metadata = el servidor lo resuelve para { $provider } y este modelo
toolmode-why-server-other = el servidor solo describe su modelo activo; para este, texto
provider-models-fetching = Consultando los modelos de { $provider } en segundo plano…
provider-server-no-active = No se pudo resolver el provider activo del servidor.
provider-server-models-failed = No se pudieron leer los modelos del servidor: { $error }
provider-models-server-header = Modelos anunciados por { $provider }\nBase URL: { $url }\n{ $preview }{ $suffix }\n\nUsa /model <id> para activar uno.
provider-server-state-failed = No se pudo leer el estado del servidor: { $error }
provider-oracle-active = Oracle provider: { $id }
provider-oracle-none = Oracle provider: no configurado (deshabilitado)
provider-oracle-help = { $status }\n\nProviders disponibles:\n{ $available }\n\n/provider oracle <id>  — activar\n/provider oracle clear — deshabilitar
provider-oracle-disabled = Oracle provider deshabilitado.
provider-oracle-disable-failed = No se pudo deshabilitar el oracle: { $error }
provider-oracle-set = Oracle provider configurado: { $id }
provider-oracle-set-failed = No se pudo configurar el oracle: { $error }
provider-oracle-usage = Usa /provider oracle <provider_id> o /provider oracle clear
provider-api-key-usage-server = Usa /provider api-key <token|clear>
provider-api-key-removed = API key eliminada del provider '{ $provider }'.
provider-api-key-updated = API key actualizada para el provider '{ $provider }'.
provider-api-key-update-failed = No se pudo actualizar la API key: { $error }
provider-disconnect-failed = No se pudo desconectar '{ $provider }': { $error }
provider-disconnect-no-provider = No se pudo resolver el provider a desconectar.
provider-add-usage = Usa /provider add <id> <base_url> <model> [label] [--api-key TOKEN | --api-key-env ENV] [--provider openai_compat|anthropic_compat]
provider-active-server = Provider activo en servidor: { $provider }\nModelo: { $model }
provider-change-server-failed = No se pudo cambiar el provider del servidor: { $error }
provider-endpoint-usage = Usa /provider endpoint <url>
provider-endpoint-saved = Endpoint directo guardado en { $path }: { $url }
provider-endpoint-failed = No se pudo guardar el endpoint: { $error }
provider-api-key-usage-direct = Usa /provider api-key <token>
provider-config-read-failed = No se pudo leer la configuración actual: { $error }
provider-key-cleared = Credencial eliminada de { $path } para { $provider }. Config actualizada en { $config }
provider-key-saved = API key guardada en { $path } bajo { $namespace }:{ $provider } y activada desde { $config }
provider-key-save-failed = No se pudo guardar la API key: { $error }
provider-key-no-provider = Configura primero /provider <id> antes de guardar la API key.
provider-key-env-saved = API key via variable de entorno { $var } guardada en { $path }
provider-key-env-failed = No se pudo guardar api_key_env: { $error }
provider-key-env-usage = Usa /provider api-key-env <ENV_VAR>
provider-remote-saved = Provider remoto { $provider } guardado en { $config } y credencial almacenada en { $path } bajo { $namespace }:{ $id }
provider-remote-failed = No se pudo guardar provider remoto: { $error }
provider-remote-usage = Usa /provider remote <provider> <api-key>
provider-local-saved = Provider local { $provider } guardado en { $path }
provider-local-failed = No se pudo guardar provider local: { $error }
provider-local-usage = Usa /provider local <provider>
provider-active-direct = Provider activo: { $provider }  —  guardado en { $path }
provider-unknown-direct = No existe el proveedor «{ $provider }»: no he cambiado nada. Escribe /provider para elegir de la lista.
provider-save-failed = No se pudo guardar el provider: { $error }
search-direct-mode = En modo directo los niveles de búsqueda aún no se configuran desde la TUI: la clave y el nivel salen de las variables de entorno. En modo servidor, /search los gestiona.
search-tier-failed = No se pudo cambiar el nivel: { $error }
search-tier-set = { $provider }: nivel { $tier }
search-read-failed = No se pudo leer la cadena de búsqueda: { $error }
search-none = No hay proveedores de búsqueda configurados.
search-header = Proveedores de búsqueda (en orden de gasto):
search-line =   { $index }. { $id } — { $state } · nivel: { $tier }{ $tiers }
search-with-key = con clave
search-without-key = SIN CLAVE
search-tier-possible =  (posibles: { $tiers })
search-change = Cambiar: /search <proveedor> <nivel>
apiformat-saved = Formato de API: { $format }  —  guardado en { $path }
apiformat-save-failed = No se pudo guardar el formato: { $error }
apiformat-unknown = Formato '{ $format }' desconocido. Opciones: openai | anthropic
apiformat-current = Formato actual: { $format }  —  Usa /apiformat openai o /apiformat anthropic
goal-replacing = Reemplazando el objetivo activo anterior.
goal-usage = Uso: /goal <objetivo>
ask-usage = Uso: /ask <perfil> <pregunta>
exa-status = Exa: { $state }.  Uso: /exa <api-key>  |  /exa clear
exa-configured = configurada
exa-not-configured = sin configurar
cmd-computer-use-enabled = Computer-use ACTIVADO en esta sesión (capturas, ratón, teclado). Se olvida al cerrarla.
cmd-computer-use-disabled = Computer-use DESACTIVADO en esta sesión (capturas, ratón, teclado).
provider-models-direct-header = Modelos disponibles en { $url }:\n{ $preview }{ $suffix }\n\nUsa /model <id> para cambiar.
provider-models-direct-failed = No se pudieron consultar modelos: { $error }
provider-not-configured-error = Configura primero el provider: { $error }

# ── Órdenes con lista cerrada: el selector que presta /effort ──────────────
picker-hint-type = escribe
picker-hint-filter = filtrar
picker-hint-move = mover
picker-hint-choose = elegir
picker-hint-close = cerrar
picker-hint-open = abrir
picker-hint-back = volver
picker-hint-launch = lanzar
picker-hint-sheet = detalle
picker-hint-save = guardar
picker-hint-cancel = cancelar
picker-hint-configure = configurar
picker-hint-add = añadir
picker-hint-key = clave
picker-hint-disconnect = desconectar
picker-hint-activate = activar
# Lote 163: la única tecla que apaga un proveedor sin borrarlo. Es un
# interruptor, así que la etiqueta dice las dos mitades.
picker-hint-enable = activar/desactivar
picker-hint-delete-twice = borrar ×2
picker-hint-mark = marcar
picker-hint-one-click = 1 clic
picker-hint-two-clicks = 2 clics
picker-hint-approve = aprobar
picker-hint-reject = rechazar
picker-hint-exit = salir
picker-hint-clear = limpiar
picker-hint-level = nivel
picker-hint-change = cambiar
picker-hint-task = tarea
picker-hint-model = modelo
picker-hint-model-and-effort = modelo/esfuerzo
picker-hint-another-model = otro modelo
picker-hint-add-from-fal = añadir de fal
picker-hint-as-default = por defecto
picker-hint-space = Espacio
# Lote 195: la tecla que destapa los modelos de otro tipo en el selector.
picker-hint-all-kinds = todos
task-models-title = Modelos por tarea
# El título de la caja de filtro de los selectores y del registry de MCP.
picker-filter = Filtrar
picker-filter-regex = Filtrar (regex)
choice-current = en uso
choice-none-match-filter = Nada coincide con el filtro.
toolmode-picker-title = Modo de herramientas
toolmode-picker-subtitle = Cómo se le piden las herramientas al modelo.
toolmode-native-hint = la API le da las herramientas al modelo
toolmode-text-hint = las herramientas viajan dentro del texto
toolmode-auto-hint = lo decide el catálogo del modelo
apiformat-picker-title = Formato de la API
apiformat-openai-hint = el /chat/completions de OpenAI
apiformat-anthropic-hint = el formato de mensajes de Anthropic
apiformat-responses-hint = el /responses de OpenAI
extras-picker-title = Conectores
extras-picker-subtitle = Lo que el agente puede usar desde esta máquina.
extras-toggle-subtitle = Elige si el agente puede usarlo.
extras-on-hint = el agente puede usarlo
extras-off-hint = el agente no lo ve
perm-picker-title = Reglas de permiso
perm-picker-subtitle = Elige una regla para cambiar en qué lista vive.
perm-kind-title = Permiso de { $rule }
perm-kind-subtitle = En qué lista vive esta regla.
perm-deny-hint = se rechaza siempre, también en YOLO
perm-ask-hint = pregunta antes de usarla
perm-allow-hint = no pregunta, salvo casos críticos

# ==============================================================================
# El Deck (deck.rs): las sesiones de esta TUI en el anfitrión
# ==============================================================================
deck-approved = Aprobado desde el Deck
deck-denied = Denegado desde el Deck
deck-answered = Contestado desde el Deck
deck-stopped = Parada desde el Deck
deck-message = Mensaje desde el Deck
deck-untitled-session = Sesión { $id }
# Las respuestas que el Deck recibe cuando una orden no se puede cumplir.
deck-session-not-found = no hay una sesión «{ $session }» en esta TUI
deck-not-waiting-question = «{ $session }» ya no espera esa pregunta
deck-not-waiting-request = «{ $session }» ya no espera esa petición
deck-unknown-decision = decisión desconocida «{ $other }»
deck-answer-needs-text = `answer` necesita un texto
cmddesc-deck = Publicar las sesiones de esta TUI para el Fenix Deck: /deck on | off
cmd-deck-status-on = Deck: ACTIVADO. Esta TUI anuncia sus sesiones al anfitrión y el Deck puede verlas y manejarlas.  Uso: /deck on | /deck off
cmd-deck-status-off = Deck: DESACTIVADO. Esta TUI no anuncia sus sesiones: el Deck no ve nada.  Uso: /deck on | /deck off
cmd-deck-on = Deck ACTIVADO. Las sesiones de esta TUI se publican en el anfitrión. Guardado en { $path }
cmd-deck-off = Deck DESACTIVADO. Las sesiones de esta TUI dejan de publicarse. Guardado en { $path }
cmd-deck-unknown-arg = Uso: /deck on | /deck off (sin argumento muestra el estado)
cmd-deck-save-failed = No se pudo guardar el ajuste del Deck: { $error }

# ==============================================================================
# Avisos del escritorio (session_handler.rs): lo que la TUI cuenta cuando no
# estás mirando, con una notificación del sistema.
# ==============================================================================
notice-needs-permission = Espera tu permiso para { $tool }{ $what }
notice-question = Te pregunta: { $question }
notice-turn-done = Ha terminado: { $answer }
notice-turn-done-bare = Ha terminado su turno
notice-error = Se ha parado con un error: { $error }

model-picker-server-fetching = Consultando los modelos de { $provider } en el servidor…
model-picker-direct-fetching = Consultando los modelos de { $url } en segundo plano…
provider-api-key-saving-server = Guardando la clave de { $provider } en el servidor…
provider-adding-on-server = Añadiendo { $provider } al servidor…
provider-removing-on-server = Quitando { $label } del servidor…

# ==============================================================================
# Fallos internos (panic_guard.rs): un panic va al registro, no a la pantalla.
# Una línea en la conversación, con el sitio y dónde están los detalles.
# ==============================================================================
panic-notice = Fallo interno en { $location }: { $message }. Los detalles, con la traza, están en ~/.blazer/tui.log. Para avisar sin datos privados: blazer report
panic-notice-no-message = Fallo interno en { $location }. Los detalles, con la traza, están en ~/.blazer/tui.log. Para avisar sin datos privados: blazer report

# ── Dictado (lote 143) ──────────────────────────────────────────────────────
cmddesc-dictation = Dictado por voz en la caja, sin enviarse
help-cmd-dictation-title = /dictation, /dic, /dictado
help-cmd-dictation-summary = Habla y el texto cae en la caja, sin enviarse.
help-cmd-dictation-detail = Enciende y apaga el dictado. El oído por defecto es el local (Parakeet por speech.cpp); /dictation api lo manda a Voxtral con tu clave y /dictation server al servidor, en modo servidor. La primera vez que la voz sale de casa se avisa. El texto entra por frases —con el oído de la API la frase se ve en gris en la caja mientras se transcribe, y aterriza al cerrarse— y nunca se envía solo: lo editas y lo mandas con Enter. Esc durante el dictado lo cancela y devuelve la caja a como estaba; después de terminar, Esc quita solo lo dictado. Si una frase falla, los últimos diez minutos de audio quedan guardados y /dictation retry la reintenta con el mismo audio. La tecla es Ctrl+Space, o Alt+M para los terminales e IBus que se quedan con la primera. /dictation doctor dice qué falta.
dictation-preparing = preparando el oído { $ear }…
dictation-listening = ● grabando { $time } { $bars } · { $key } para parar
dictation-transcribing = · transcribiendo…
dictation-transcribing-with = · transcribiendo: { $text }
dictation-done = dictado: { $words } palabras · { $hint }
dictation-esc-hint = Esc para deshacer
dictation-stopped = dictado: { $why }
dictation-stopped-by-you = lo has parado tú
dictation-no-microphone = no encuentro micrófono
dictation-no-microphone-why = no encuentro micrófono: { $why }
dictation-stopped-silence = se paró: 60 s sin oírte
dictation-stopped-long = se paró al llegar a 10 minutos
dictation-stopped-session = se paró al cambiar de sesión o de pantalla
dictation-stopped-unfocused = se paró al perder el foco la terminal
dictation-stopped-modal = se paró al abrirse una pantalla grande
dictation-source-ended = el audio se acabó
dictation-missing-binary = el dictado local no está listo: falta el binario speech ({ $file })
dictation-missing-model = el dictado local no está listo: falta el modelo ({ $file })
dictation-no-gpu = sin GPU: el dictado local iría muy lento
dictation-ear-refused = speech.cpp dijo que no: { $why }
dictation-ear-died = speech.cpp se calló: { $why }
dictation-ear-timeout = speech.cpp no contestó en { $secs } s
dictation-no-capture = esta compilación no trae micrófono (falta la opción mic)
dictation-undo-edited = no deshago el dictado: has editado ese texto
dictation-key-now = dictado: la tecla es { $key }
dictation-key-unknown = dictado: esa tecla no; son ctrl+space o alt+m
dictation-key-saved = dictado: la tecla queda en { $key }
dictation-key-not-saved = dictado: no pude guardar la tecla: { $why }
dictation-doctor = dictado (oído { $ear }) · binario: { $speech } · modelo: { $model } · estado: { $readiness } · micrófono: { $microphone } · tecla: { $key }
dictation-doctor-ready = listo
dictation-doctor-mic-ok = listo
dictation-key-stop = { $key } para parar
dictation-ear-now = dictado por el oído { $ear }
dictation-ear-not-saved = dictado por { $ear }, pero no pude guardarlo: { $why }
dictation-api-notice = tu voz va a { $provider } ({ $model }) para transcribirla; el texto se queda aquí y, si la transcripción falla, el audio se guarda diez minutos por si reintentas
dictation-server-notice = tu voz va a tu servidor ({ $url }) y la transcribe él
dictation-no-key = falta la clave de transcripción: pon { $name } en el entorno, o api_key en [dictation]
dictation-key-rejected = la clave de transcripción no vale
dictation-network = se cortó la transcripción: { $why }
dictation-api-error = no pude transcribir: { $why }
dictation-server-not-mode = el dictado por el servidor necesita modo servidor; ahora vas en directo
dictation-retry-hint = /dictation retry lo reintenta con el mismo audio
dictation-retry-none = no hay audio guardado que reintentar
dictation-retry-unreadable = no pude leer el audio guardado: { $why }
dictation-retry-done = reintentado: { $words } palabras en la caja
dictation-usage = dictado: on, off, local, api, server, retry, key o doctor; no entiendo «{ $word }»

# Lo que un modelo acepta y sabe hacer, en la fila del selector de modelos.
# El nombre va con mayúscula porque encabeza la lista de la fila.
model-capability-vision = Visión
model-capability-audio = Audio
model-capability-video = Vídeo
model-capability-tools = Herramientas
model-capability-reasoning = Razonamiento

# Lo que `blazer agents watch` pinta al empezar (la cabecera del agente y los
# últimos pasos) y la línea que se mueve mientras no llega nada.
agents-watch-name = nombre
agents-watch-state = estado
agents-watch-model = modelo
agents-watch-folder = carpeta
agents-watch-context = contexto
agents-watch-context-window = { $used } de { $window } tokens ({ $percent } %)
agents-watch-context-count = { $used } tokens
agents-watch-spend = gasto
agents-watch-now = ahora
agents-watch-recent = últimos { $count } pasos
agents-watch-finished = «{ $name }» ya terminó ({ $state }); no queda nada que seguir.
agents-watch-live = { $word }… { $seconds } s
agents-watch-nothing-new = sin novedades
agents-watch-state-queued = en cola
agents-watch-state-running = trabajando
agents-watch-state-permission = esperando permiso
agents-watch-state-question = esperando respuesta
agents-watch-state-finished = terminado
agents-watch-state-context = contexto lleno
agents-watch-state-budget = tope alcanzado
agents-watch-state-error = error
agents-watch-state-stopped = parado
agents-watch-state-crashed = caído
