# Blazer TUI — English
# ==============================================================================
# Nav / Header
# ==============================================================================
app-title = BLAZER
no-session = No session
mode-chat = 💬 chat
mode-ask = ✋ ask
mode-edit = ✍ edit
mode-auto = ⚡ auto
mode-plan = 📋 plan
exit-prompt = ⚠  Press Ctrl+C again to exit  ⚠
cancel-hint = (Esc to cancel)
queue-count = { $count } queued

# ==============================================================================
# Status
# ==============================================================================
status-starting = Starting
status-ready = Ready
status-connected = Connected
status-generating = Generating…
status-reasoning = Reasoning…
status-error = Error
status-offline = Offline mode active

# ==============================================================================
# Tool status labels (bottom bar)
# ==============================================================================
tool-editing = Editing file…
tool-writing = Writing file…
tool-reading = Reading file…
tool-listing = Listing directory…
tool-moving = Moving files…
tool-searching = Searching project…
tool-running = Running command…
tool-spawning = Launching command…
tool-terminal = Managing terminal…
tool-git = Consulting git…
tool-memory-save = Writing memory…
tool-memory-read = Reading memory…
tool-skill-write = Preparing skill…
tool-skill-refine = Refining skill…
tool-skill-read = Reading skills…
tool-web-search = Searching the web…
tool-web-fetch = Fetching page…
tool-browser-nav = Navigating…
tool-browser-screenshot = Taking screenshot…
tool-browser-type = Typing on page…
tool-browser-click = Interacting with page…
tool-browser-inspect = Inspecting page…
tool-browser-control = Controlling browser…
tool-vision = Analyzing image…
tool-oracle = Consulting oracle…
tool-plan = Planning…
tool-todos = Updating tasks…
tool-canvas = Editing canvas…
tool-artifact = Managing artifacts…
tool-coordinating = Coordinating sub-agents…
tool-ask-user = Asking…
tool-mcp = Calling MCP tool…
tool-switch-mode = Switching mode…
tool-host-capabilities = Inspecting environment…
tool-processing = Processing…

# ==============================================================================
# Session picker
# ==============================================================================
session-picker-title = Sessions
no-saved-sessions = No saved sessions. Use /new to create one.
no-title = Untitled
session-loaded = Session loaded: { $title }

# ==============================================================================
# Chat render
# ==============================================================================
you-label = You
blazer-label = Blazer
detecting-tool = Detecting tool…
allow-once = Allow once
allow-session = Allow this session
no-explain = No, explain why not
your-response = Your response
other-response = Other response
pending = Pending

# ==============================================================================
# Errors / System messages
# ==============================================================================
llm-not-configured = LLM not configured. Options:\n{ $hint }
llm-not-configured-short = LLM not configured: { $error }
server-connect-failed = Could not connect to server: { $error }
create-config-hint = Create blazer-client.toml, ~/.blazer/client.toml or blazer-server.toml
compact-failed = Auto-compaction failed: { $error }
generation-cancelled = Generation cancelled by user.
queue-emptied = Queue emptied.
queue-recovered = First queue item recovered to input for editing.
reminder-failed = Could not send reminder (agent not active).
tool-rejected = Do not use that tool. { $reason }
tool-rejected-stop = Generation stopped by tool rejection. Redirecting order…
no-active-session = No active session
no-snapshots = No snapshots for this session
snapshot-open-failed = Could not open snapshots: { $error }
revert-failed = Revert failed: { $error }
reverted-to = Reverted to snapshot from { $when }
session-resume-failed = Could not resume session '{ $id }': { $error }
session-load-failed = Could not load session '{ $id }'
shell-exited = Shell '{ $id }' exited (code { $code }).
supershell-dropped = SuperShell: { $count } events dropped (lagged)
supershell-waiting = [SuperShell '{ $id }' is waiting for input. Prompt: '{ $prompt }'. Use SuperShellWrite to respond or ask the user.]

# ==============================================================================
# Startup / Connection
# ==============================================================================
client-ready = Blazer ready.  { $hint }

# ==============================================================================
# Sync modal
# ==============================================================================
pull-not-available = Pull not available: 'new' has nothing remote to pull.
no-slug-selected = No slug selected.
new-project-name-empty = New project name cannot be empty.
error-creating-project = Error creating project: { $error }
error-linking-memory = Error linking memory: { $error }
push-failed = Push of '{ $name }' to '{ $slug }' failed.
pull-failed = Pull of '{ $name }' failed.

# ==============================================================================
# Command menu / Help
# ==============================================================================
help-coder = Coder — autonomous coding agent
help-agent = Agent — custom agent from catalog
help-chat = Chat — general conversation
help-docs = Docs — documentation mode
help-session-new = New session
help-session-list = List sessions
help-session-delete = Delete session
help-compact = Compact current session
help-save = Save snapshot
help-help = Show this help
help-model-picker = Select model
help-provider-picker = Configure provider
help-mcp-picker = Select MCP tools
help-agent-config = Configure agents
help-tools = Show available tools
help-sync = Sync remote project
help-copy-last = Copy last response
help-clear = Clear screen
help-exit = Exit

# ==============================================================================
# Provider picker
# ==============================================================================
provider-custom = Custom provider…
provider-picker-title = Provider
provider-model-picker-title = Model
provider-api-key-step = API Key
provider-custom-title = Custom provider
provider-custom-base-url = Base URL
provider-custom-model = Model ID
provider-custom-api-key = API Key (optional)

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
no-active-server-model = No active server model. Select a provider/model or configure server_model.

# ==============================================================================
# Provider picker (continued — i18n migration)
# ==============================================================================
provider-http-error-with-body = HTTP { $status }: { $body }
provider-http-error = HTTP { $status }
provider-picker-no-providers = No providers available to display.
provider-disconnected-from-server = Provider '{ $label }' disconnected from server.
provider-disconnect-error = Could not disconnect '{ $label }': { $error }
provider-disconnected = Provider '{ $label }' disconnected.
provider-not-configured = Provider '{ $label }' was not configured.
provider-path-error = Could not determine providers.json path.
provider-not-configured-yet = This provider is not configured yet.
provider-custom-hint = Open the custom form with Enter.
provider-api-key-saved-server-with-model = API key saved and provider active on server: { $provider }\nModel: { $model }
provider-api-key-saved-but-select-error = API key saved but could not switch provider: { $error }
provider-api-key-save-error-server = Could not save API key on server: { $error }
provider-api-key-saved-direct = API key saved for { $provider } and provider activated.
provider-api-key-save-error-direct = Could not save API key: { $error }
provider-added-server = Provider '{ $provider }' added to server and API key saved.
provider-add-error-server = Could not add provider to server: { $error }
provider-add-server-success = Provider '{ $provider }' added to server: { $url } ({ $model })
provider-models-more-suffix = \n  … and { $count } more
provider-api-key-save-config-error = The credential was saved to { $path }, but the config could not be updated: { $error }
provider-custom-hint-from-selector = Open the custom form with Enter from the picker.
provider-custom-validation-id-required = Provider ID is required.
provider-custom-validation-id-format = Provider ID only allows lowercase, digits, '-' or '_'.
provider-custom-validation-base-url-required = Endpoint base URL is required.
provider-custom-validation-base-url-format = Endpoint must start with http:// or https://.
provider-custom-validation-model-required = Initial model is required.
provider-custom-validation-inline-key-required = Inline key mode requires an API key.
provider-custom-validation-env-required = Env mode requires an environment variable.
provider-custom-added-activated = Custom provider '{ $id }' added and activated: { $url } ({ $model })
provider-custom-save-error = Could not save: { $error }
provider-no-model = no model
provider-custom-description = Configure endpoint, model and authentication
provider-server-subtitle = Server { $url }
provider-server-backend-read-error = Could not read server backend: { $error }
provider-no-default-model = no default model

# ==============================================================================
# Server backend (app_server_backend.rs)
# ==============================================================================
server-no-api-token = no API token available
server-sync-folders-list-error = (could not list sync folders: { $error })
server-workspace-connect-error = could not connect to { $url }: { $error }
server-workspace-non-json-response = non-JSON response from server: { $error }
server-unknown-error = unknown error
server-workspace-attached = attached
server-direct-mode-active = direct mode active
server-task-panicked = Task panicked: { $error }
server-loading-state = Loading server state...
server-model-context-error = server returned { $status }
server-http-status = HTTP { $status }

# ==============================================================================
# Model picker (app_model_picker.rs)
# ==============================================================================
model-picker-no-models = Current provider has no models to display.
model-picker-opened-hint = Model picker opened. Use ↑↓ and Enter to select, type to filter.
model-picker-server-models-title = Models for { $provider }
model-picker-server-subtitle-cached = Server { $url }  │  { $provider }  │  cached list
model-picker-active-provider-not-found = Active provider not found in server response.
model-picker-refresh-error = { $msg }\nCould not refresh models right now: { $error }
model-picker-server-read-error = Could not read models from server: { $error } (refresh also failed: { $error2 })
model-picker-server-subtitle = Server { $url }  │  { $provider }
model-picker-no-active-provider = Could not resolve the active server provider.
model-picker-direct-title = Direct models
model-picker-fetch-models-error = Could not fetch models: { $error }
model-picker-configure-provider-first = Configure a provider first: { $error }
model-picker-no-matching-models = No models match the current filter.

# ==============================================================================
# Input area
# ==============================================================================
input-title = Message
input-title-reminder = Reminder
input-title-steer = Steer
queue-empty = queue empty
in-queue = In queue:
queue-edit-hint = · Ctrl+T edit · Ctrl+Shift+T clear
images-title = Images
esc-remove-last = Esc removes last
commands-title = Commands
no-matches = No matches
mention-title = @ File
mode-picker-title = 🤖 Change Mode

# ==============================================================================
# Mode descriptions
# ==============================================================================
ask-desc = ✋ Ask     - UI confirmation for each tool
edit-desc = ✍ Edit    - Auto reads and edits
auto-desc = ⚡ Auto    - Autonomous execution (no asking)
plan-desc = 📋 Plan    - Read-only and exploration
chat-desc = 💬 Chat    - Per tool_permissions

# ==============================================================================
# Chat render (continued)
# ==============================================================================
system-label = · System  { $timestamp }
thinking-collapsed = ▶ Thinking...
thinking-expanded = ▼ Thinking...
diff-label = [diff]
preview-hint = preview: { $shown } of { $total } lines · click tool to open full
click-diff-hint = click [diff] to see full →
edits-proposed = { $count } edit(s) proposed ↓
subagent-result-hint = result available · click [diff] to see full
click-preview = [click to preview]
more-lines-hint = ... { $count } more line(s) · click [diff] to see full
action-required = ⚠ Action Required
input-required = ✋ Input Required
deny-reason-prompt = ↳ Why not?
enter-send-esc-cancel = Enter send  Esc cancel
esc-cancel = Esc Cancel
user-question-hint-options = ↑↓ or 1..9 to choose · Enter send · Esc cancel
user-question-hint-freeform = Type your response · Enter send · Esc cancel
user-question-need-answer = I need an answer before continuing.
user-question-from-agent = Agent question: { $question }
agent-fallback = agent
subagent-type-fallback = sub-agent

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
startup-message = Starting anti-gravity engines

# ==============================================================================
# Status (continued)
# ==============================================================================
status-connecting = Connecting...
status-waiting-user = Question
approval-hint = ↑↓ navigate · Enter confirm · 1/2/3 shortcut · Esc cancel
user-input-hint = ↑↓ options · Enter respond · 1..9 · Esc cancel

# ==============================================================================
# Compaction
# ==============================================================================
compact-busy = Cannot compact while a response is in progress.
compact-no-history = Not enough history to compact.
compact-no-accumulated = Not enough accumulated conversation to compact yet.
compact-invalid-response = Compaction response was invalid: { $error }
compact-previous-session = previous session
compact-divider = ----------- context compacted -----------
compact-auto-summary = Auto-compaction triggered ({ $current }/{ $max } tokens, threshold { $threshold }).\nSource session: { $source }\n\n{ $summary }
compact-manual-summary = Manual compaction complete.\nSource session: { $source }\n\n{ $summary }
compact-micro-no-history = Not enough history to micro-compact.
compact-micro-done-sysmsg = Micro-compaction complete (no LLM call).
compact-micro-done = Micro-compaction complete.
compact-emergency-no-history = Not enough history for emergency compaction.
compact-emergency-done-sysmsg = Emergency compaction complete (old messages dropped, full history on disk).
compact-emergency-done = Emergency compaction complete.
compact-session-title = Blazer Session { $time }

# ==============================================================================
# Empty stream diagnostics
# ==============================================================================
empty-stream-provider-error = Provider error
empty-stream-no-output = The model returned no visible text or tools for this message.
empty-stream-duration = duration: { $duration } ms
empty-stream-chunks = chunks: text { $text } / thinking { $think } / tools { $tools }
empty-stream-diagnostic = diagnostic: stream ended without deltas or explicit provider error.

# ==============================================================================
# Tool activity summary
# ==============================================================================
tool-activity-header = Tool activity:\n-
tool-activity-more = \n- … { $count } more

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
connected-to-server = ✓ Connected to server — provider: { $provider }, model: { $model }
shell-watch-matched = ⚡ Shell '{ $id }' matched watch pattern '{ $pattern }': { $line }
reminder-saved = 📌 Reminder saved — will be applied on the agent's next step (does not interrupt what is currently running).

# ==============================================================================
# Image attach
# ==============================================================================
attach-file-not-found = File not found: { $path }
attach-clipboard-no-image-linux = No image in clipboard. Copy an image and try again, or use /attach /path/image.png
attach-clipboard-no-image-macos = No image in clipboard (install pngpaste with brew).
attach-clipboard-no-image-windows = No image in clipboard or PowerShell not available.
attach-not-supported = /attach is not supported on this operating system.

# ==============================================================================
# Welcome message
# ==============================================================================
welcome-hint = Write what you need in natural language.\nType / to see available commands.

# ==============================================================================
# Sub-agent results
# ==============================================================================
subagent-swarm-member-result = Swarm member result
subagent-async-result = Async sub-agent result
subagent-failed = sub-agent failed

# ==============================================================================
# Session picker
# ==============================================================================
session-picker-subtitle = { $count } saved for this project
session-picker-read-error = Could not read sessions: { $error }

# ==============================================================================
# Duration formatting
# ==============================================================================
duration-seconds-ago = { $seconds }s ago
duration-minutes-ago = { $minutes }min ago
duration-hours-ago = { $hours }h ago
duration-days-ago = { $days }d ago

# ==============================================================================
# LLM config hints
# ==============================================================================
llm-config-hint-detail =   • CODEX_LLM_ENDPOINT + CODEX_LLM_MODEL (+ CODEX_LLM_API_KEY)\n  • blazer-client.toml or ~/.blazer/client.toml with [connection]\n  • ~/.blazer/tui.toml with [llm] or [providers.*]\n  • blazer-server.toml in the project directory (active_provider + providers)\n  • .env.local / .env next to the TOML for secrets and overrides

# ==============================================================================
# Session open error
# ==============================================================================
session-open-failed = Could not open session '{ $id }': { $error }

# ==============================================================================
# Revert picker modal
# ==============================================================================
revert-confirm-title = Confirm revert
revert-confirm-summary = This will restore files and truncate history to message #{ $count }.
revert-confirm-hint = Press Y/Enter to confirm, Esc to cancel.
revert-modal-title = Revert to snapshot
revert-no-snapshots = No snapshots for this session
revert-snapshots-available = { $count } snapshots available (most recent first)
revert-nav-hint = ↑↓ navigate · Enter select · Esc cancel

# ==============================================================================
# Sync modal (screens & labels)
# ==============================================================================
sync-category-memory = Memory
sync-category-sessions = Sessions
sync-category-both = Memory + Sessions
sync-diff-nuevo = new
sync-diff-editado = edited
sync-diff-eliminado = deleted
sync-diff-sin-cambios = unchanged
sync-action-push = Push
sync-action-pull = Pull
sync-action-none = (none)
sync-title-target = Sync — target
sync-title-sessions = Sync — sessions
sync-title-confirm = Sync — confirm
sync-title-bindmemo = Sync — bind memory
sync-label-category = Category:
sync-label-action = Action:
sync-label-target = Target:
sync-tab-to-change = [Tab] to change
sync-btn-push = [P] Push
sync-btn-pull = [U] Pull
sync-btn-pull-unavailable = [U] Pull (not available for 'new')
sync-memory-bind-label = Memory link:
sync-memory-bind-own = own
sync-btn-change = [B] Change
sync-target-prompt = Target (↑/↓ to choose):
sync-new = + new
sync-new-typing = + new: { $name }_
sync-slug-sessions = { $slug }  ({ $count } sessions)
sync-target-footer = [↑/↓] choose  [Tab] category  [P] Push  [U] Pull  [B] Binding  [Enter] continue  [Esc] close
sync-sessions-label-focused = ▸ Sessions
sync-sessions-label = Sessions
sync-memory-label-focused = ▸ Memory
sync-memory-label = Memory
sync-list-none-marked = { $label } — { $count } in the diff, none marked = all
sync-sessions-marked = { $label } — { $count } marked for { $action }
sync-memory-marked = { $label } — { $count } marked
sync-tab-change-list = [Tab] switch list
sync-sessions-footer = [↑/↓] move  [Space] mark/unmark{ $hint } [Enter] continue  [Esc] close
sync-target-new-unnamed = (new — unnamed)
sync-summary-sessions-all = Sessions: ALL ({ $count } in the diff)
sync-summary-sessions-marked = Sessions: { $count } marked
sync-summary-sessions-none = Sessions: (not included)
sync-summary-memory-all = Memory: ALL ({ $count } in the diff)
sync-summary-memory-marked = Memory: { $count } marked
sync-summary-memory-none = Memory: (not included)
sync-confirm-footer = [Enter] Confirm   [Esc] Cancel
sync-bindmemo-prompt = Bind memory from an existing project?
sync-bindmemo-none-focused =  ▸ None (own memory)
sync-bindmemo-none =    None (own memory)

# ==============================================================================
# /sync and /workspace command handlers (app_session_state.rs)
# ==============================================================================
sync-folders-empty = No folders on the server yet. Push sessions with /sync push <slug> all.
sync-folders-header = Folders on the server ({ $count }):
sync-folders-item =   • { $slug }  ({ $count } sessions)
sync-no-slug = No slug linked. Use /link <slug> to bind this project to a group of sessions on the server.
sync-list-empty = Remote slug '{ $slug }' has no sessions yet. Use /sync push all to upload the local ones.
sync-list-header = Remote sessions on '{ $slug }' ({ $count }):
sync-list-item =   • { $id }  { $title }  ({ $size } KB)
sync-untitled = (untitled)
sync-list-usage = Usage: /sync pull <ids|all> · /sync push <ids|all>
sync-list-error = Could not list the sync: { $error }
sync-pull-empty = No session arrived.
sync-pull-success = Pull OK from '{ $slug }': { $count } session(s) brought to local ({ $ids }). Open them with /sessions.
sync-pull-unpack-error = Pull failed while unpacking: { $error }
sync-pull-error = Pull failed: { $error }
sync-push-empty = No local sessions to send.
sync-push-preview-item =   • { $id }  { $label }
sync-push-preview = Pushing { $count } session(s) to '{ $slug }':\n{ $list }\nProcessing...
sync-push-success = Push OK to '{ $slug }': { $written } written, { $unchanged } unchanged, { $skipped } older (of { $total } sent).
sync-push-conflicts = \nConflicts (server is newer): { $ids }
sync-push-error = Push failed: { $error }
sync-push-pack-error = Push failed while packing: { $error }
sync-unknown-subcommand = Unknown subcommand '{ $sub }'. Usage: /sync [list | folders | pull <ids|all> | push <ids|all>]
workspace-list-empty = No workspaces on the runner. They're created automatically when commands run.
workspace-list-header = Workspaces ({ $count }):
workspace-unnamed = (unnamed)
workspace-status-busy = running
workspace-status-idle = idle
workspace-list-item =   • { $id }  { $name }  [{ $kind }]  ({ $status })
workspace-attach-usage = Usage: /workspace attach <id>
workspace-list-error = Could not list workspaces: { $error }
workspace-attach-success = Workspace attached: { $output }. It will apply on the next tool call.
workspace-attach-error = Could not attach workspace: { $error }
workspace-unknown-subcommand = Unknown subcommand '{ $sub }'. Usage: /workspace [list | attach <id>]

# ==============================================================================
# Provider picker modal (help & separator)
# ==============================================================================
provider-picker-separator =   ── Providers available to add ──────────────────────
provider-picker-help-custom = [Enter] Configure custom endpoint  [Esc] Close
provider-picker-help-addable = [Enter] Add/configure  [Ctrl+K] API key  [Esc] Close
provider-picker-help-default = [Enter] Activate  [Ctrl+K] Change API key  [Del] Disconnect  [Esc] Close

# ==============================================================================
# Image preview modal
# ==============================================================================
image-preview-title = Image preview
image-preview-unknown-size = unknown
image-preview-file = File:
image-preview-size = Size:
image-preview-hint = Esc close  ·  [o]/[Enter] open in external viewer

# ==============================================================================
# Commands — misc messages
# ==============================================================================
cmd-buffer-cleared = Visual buffer cleared. The agent keeps its context.
cmd-new-session-ready = New session ready.
cmd-mode-activated = Mode activated: { $mode }  —  { $desc }
cmd-mode-invalid = Invalid mode '{ $mode }'. Options: chat | ask | edit | auto | plan
cmd-mode-desc-chat = 💬 chat with auto-approval per tool_permissions
cmd-mode-desc-ask = ✋ asks UI confirmation for each tool
cmd-mode-desc-edit = ✍ automatic reads and edits; bash/git with UI review
cmd-mode-desc-auto = ⚡ bypass permissions
cmd-mode-desc-plan = 📋 read-only and planning
cmd-lang-changed-en = Language changed to English.
cmd-lang-changed-es = Idioma cambiado a español.
cmd-lang-current = Current language: { $lang }. Usage: /lang en | /lang es
cmd-rename-usage = Usage: /rename <new title>
cmd-rename-set = Title set: { $title }
cmd-rename-save-failed = Could not save the title: { $error }
cmd-rename-open-failed = Could not open the session: { $error }
cmd-browser-disabled = Browser tools DISABLED.
cmd-browser-enabled = Browser tools ENABLED (browser_open, browser_screenshot, browser_click, …).
cmd-exa-key-deleted = Exa key deleted.
cmd-exa-key-saved = Exa key saved ({ $mask }). Applies on the next turn.
cmd-exa-key-save-failed = Could not save the Exa key: { $error }
cmd-exa-key-clear-failed = Could not delete the Exa key: { $error }

# ==============================================================================
# /login command
# ==============================================================================
login-usage = Usage: /login <user> <password>. Logs into the blazer-server and stores the token (JWT) for the following turns.
login-cred-api-key = API key
login-cred-session-token = session token
login-success = Logged in as '{ $user }'. { $kind } stored ({ $mask }). Applies from the next turn.
login-store-failed = Login OK but the credential could not be stored: { $error }
login-failed = Login failed: { $error }

# ==============================================================================
# /link command
# ==============================================================================
link-bound-to = Bound to remote slug '{ $slug }'.
link-unbound = Not bound.
link-no-slugs = No slugs on the server yet. Create one with /link <slug> then /sync push all.
link-slugs-available = Slugs available on the server:
link-slug-current-mark =   ← current
link-slug-line =   • { $slug }  ({ $count } sessions){ $mark }
link-usage = Usage: /link <slug> to bind · /link clear to unbind.
link-cleared = Sync binding cleared — saved to { $path }
link-clear-failed = Could not clear the binding: { $error }
link-slug-invalid = Invalid slug: use only letters, numbers, '-', '_' or '.' (no '/' or '..').
link-bound-saved = Project bound to remote slug '{ $slug }' — saved to { $path }.  Use /sync to view/pull sessions.
link-bind-failed = Could not bind: { $error }

# ==============================================================================
# MCP action picker
# ==============================================================================
mcp-picker-registry-detail-add = Choose a known MCP and pre-fill the command
mcp-picker-status-detail = View connected MCPs, resources and prompts
mcp-picker-registry-detail = Browse known MCPs and prepare registration
mcp-picker-reload-detail = Reload ~/.blazer/mcp.json without restarting the server
mcp-picker-configfile-detail = Show the path of the persistent JSON
mcp-picker-add-stdio-detail = Configure a local command-based MCP
mcp-picker-add-http-detail = Configure a remote MCP over HTTP
mcp-picker-add-sse-detail = Configure a remote MCP over SSE
mcp-picker-title-add = Add MCP
mcp-picker-title = MCP
mcp-picker-subtitle-add = Choose how to register the server
mcp-registry-empty = The MCP registry returned no servers.
mcp-registry-title = MCP Registry
mcp-registry-subtitle = { $count } official entries

# ==============================================================================
# Model / reasoning-effort selection
# ==============================================================================
effort-not-valid = ⚠ '{ $effort }' may not be valid for { $provider } — recommended values: { $valid }
model-usage = Use /model <model-id>
model-active-server = Active model on server: { $model }  ·  provider: { $provider }
model-change-server-failed = Could not change the model on the server: { $error }
model-no-active-provider = Could not resolve the server's active provider.
model-active-saved = Active model: { $model }  —  saved to { $path }
model-save-failed = Could not save the model: { $error }
model-context-unknown = { $msg }\n\nThe context of '{ $model }' is unknown. Declare it with: /context <tokens>
context-command-usage = Usage: /context <tokens>  |  /context clear
effort-none-match-filter = No efforts match the current filter.
mode-changed-to = Mode changed to: { $mode }
goal-activated = 🎯 Goal set: { $objective }
server-routes-header = Server workload routes:
route-not-configured = not configured
server-routes-unavailable = The server does not expose routes (old version) — update blazer-server.

# ==============================================================================
# Slash command descriptions (command menu)
# ==============================================================================
cmddesc-clear = Clear the chat
cmddesc-new = Create a new session
cmddesc-sessions = Open the saved-sessions picker
cmddesc-compact = Compact and jump to a new session
cmddesc-mcp = View and manage the server's MCPs
cmddesc-mode = Change mode (chat / ask / edit / auto / plan)
cmddesc-model = Change the LLM model on the fly
cmddesc-effort = Change the model's thinking effort
cmddesc-provider = Open the providers picker and configuration
cmddesc-apiformat = Change API format (openai / anthropic)
cmddesc-server = Save the server URL for remote apps
cmddesc-login = Log into the blazer-server and store the token
cmddesc-link = Bind this project to a remote slug (no arg: list slugs)
cmddesc-sync = Sync sessions: list | pull <ids|all> | push <ids|all>
cmddesc-workspace = List the runner's workspaces + status, or attach: /workspace [attach <id>]
cmddesc-thinking = Toggle the thinking block
cmddesc-attach = Attach an image from the clipboard or a path
cmddesc-paste = Attach an image from the clipboard
cmddesc-revert = Restore files to a previous snapshot and truncate messages
cmddesc-ask = Ask an oracle profile a question without crafting the tool call yourself
cmddesc-goal = Set a real objective the agent works toward until it's verifiably met
cmd-goal-usage = usage: /goal <objective>
cmddesc-agents = Manage agent profiles (create / delete / list)
cmddesc-computer-use = Toggle computer-use tools (screenshot, mouse, keyboard)
cmddesc-browser = Toggle browser tools (headed Chromium automation)
cmddesc-exa = Configure the Exa API key (web search)
cmddesc-context = View/declare the active model's context (tokens)
cmddesc-help = Show available commands

# ==============================================================================
# /mcp command
# ==============================================================================
mcp-server-only = MCP is only available in server mode. Use /server <url> first.
mcp-subcommand-invalid = Invalid MCP subcommand '{ $sub }'. Options: /mcp, /mcp registry, /mcp file, /mcp reload, /mcp add ..., /mcp remove <name>, /mcp connect <server>, /mcp disconnect <server>, /mcp restart <server>, /mcp resources [server], /mcp prompts [server]

# ==============================================================================
# /mcp command (continued — app_mcp_client.rs hardcoded strings migration)
# ==============================================================================
mcp-env-missing-value = Missing KEY=VALUE after --env
mcp-env-invalid-format = Environment variables must use KEY=VALUE
mcp-env-empty-key = The environment variable key cannot be empty
mcp-name-list-more = { $preview } (+{ $count } more)
mcp-not-configured-with-path = This server doesn't have MCP configured yet.\nMCP config: { $path }\n\nOpen /mcp or /mcp add to use the picker.\nYou can also use /mcp registry, /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...], /mcp add http <name> <url> or /mcp add sse <name> <url>.\nThen apply changes with /mcp reload.
mcp-not-configured = This server doesn't have MCP configured.
mcp-active-no-servers = MCP is active, but no servers are configured.
mcp-overview-header = Server MCP:
mcp-overview-footer = \nUse /mcp to open the hub, /mcp registry for templates, /mcp add|remove|reload|file, /mcp connect|disconnect|restart <server>, /mcp resources [server] or /mcp prompts [server].
mcp-action-summary = MCP { $action }: { $name }\nState: { $display }\nTools: { $tools } · Resources: { $resources } · Prompts: { $prompts }
mcp-action-saved = saved
mcp-remove-state-active = active
mcp-remove-state-inactive = no active manager
mcp-remove-success = MCP removed: { $removed }\nconfig: { $config_path }\nMCP state: { $state }
mcp-remove-response-failure = Could not remove MCP '{ $removed }'.\nconfig: { $config_path }
mcp-resources-empty = No MCP resources available.
mcp-resources-available = MCP resources available: { $count }
mcp-prompts-empty = No MCP prompts available.
mcp-prompts-available = MCP prompts available: { $count }
mcp-prompt-no-arguments = no arguments
mcp-overview-fetch-error = Could not read MCP from the server: { $error }
mcp-help-text = MCP syntax:\n/mcp\n/mcp registry\n/mcp file\n/mcp reload\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp connect <server>\n/mcp disconnect <server>\n/mcp restart <server>\n/mcp resources [server]\n/mcp prompts [server]
mcp-config-path-info = Server MCP config: { $path }\n\nQuick syntax:\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp reload
mcp-config-path-error = Could not resolve the MCP config path: { $error }
mcp-reload-error = Could not reload the MCP config: { $error }
mcp-save-error = Could not save MCP '{ $name }': { $error }
mcp-usage-add-stdio = Use /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]
mcp-usage-add-typed = Use /mcp add { $server_type } <name> <url>
mcp-usage-add-generic = Use /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...], /mcp add http <name> <url> or /mcp add sse <name> <url>
mcp-usage-remove = Use /mcp remove <name>
mcp-remove-request-error = Could not remove MCP '{ $name }': { $error }
mcp-usage-connect = Use /mcp connect <server>
mcp-connect-error = Could not connect MCP '{ $name }': { $error }
mcp-usage-disconnect = Use /mcp disconnect <server>
mcp-disconnect-error = Could not disconnect MCP '{ $name }': { $error }
mcp-usage-restart = Use /mcp restart <server>
mcp-restart-error = Could not restart MCP '{ $name }': { $error }
mcp-resources-fetch-error = Could not read MCP resources: { $error }
mcp-prompts-fetch-error = Could not read MCP prompts: { $error }
