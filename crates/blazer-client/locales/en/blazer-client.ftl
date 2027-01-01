# Blazer TUI — English
# ==============================================================================
# Nav / Header
# ==============================================================================
app-title = BLAZER
bar-subscription = subscription
no-session = No session
mode-chat = 💬 chat
mode-ask = ✋ ask
mode-edit = ✍ edit
mode-auto = ⚡ auto
mode-yolo = 🔥 yolo
mode-plan = 📋 plan
# The short line under the composer: the mode in force and the key that turns it
# (07-12). In brackets, the way Claude Code's hint reads.
mode-line-hint = (Shift+Tab to cycle)
exit-prompt = ⚠  Press Ctrl+C again to exit  ⚠
cancel-hint = (Esc to cancel)
esc-again-to-clear = Esc again to clear
queue-count = { $count } queued

# ==============================================================================
# Status
# ==============================================================================
status-starting = Starting
status-ready = Ready
status-connected = Connected
status-generating = Generating…
status-queued-local = Queued for the local model
status-reasoning = Reasoning…
status-subagent-done = Sub-agent done
status-subagent-failed = Sub-agent crashed
status-error = Error
status-offline = Offline mode active

# P5 (lotes 105, 105c and 105d): the jail belongs to `auto`, the mode where the
# reviewer decides and the person hardly intervenes; `yolo` runs without one, as
# in the other harnesses, and is told nothing. When the jail cannot be there the
# session says it once and /status keeps it visible, with the reason that is
# true on the machine: on Linux bwrap is missing (or does not start); on Windows
# and macOS there is no jail on that platform, and the sentence says so instead
# of sending anybody to install something. The first two are the brief's, word
# for word.
#
# `status-jail-no-platform` is the state of a platform that has no jail at all
# (lot 197, decision 12): it is not «bwrap not found» and not a jail turned off,
# and it speaks for both modes because on that machine neither one isolates.
auto-jail-missing = bwrap not found: in AUTO commands run unsandboxed.
auto-jail-cannot-start = bwrap does not start on this machine: in AUTO commands run unsandboxed.
auto-jail-no-platform = On { $platform }, AUTO doesn't sandbox commands: they run with your permissions; the reviewer still checks risky ones.
status-auto-jail = AUTO jail: active (bwrap) · the folder is writable, the rest readable, no keys, network open; git and gh talking to a remote run outside
status-auto-jail-missing = AUTO jail: no — bwrap not found: commands run unsandboxed
status-auto-jail-cannot-start = AUTO jail: no — bwrap does not start here: commands run unsandboxed
status-jail-no-platform = No jail on { $platform }: neither auto nor yolo sandboxes commands; they run with your permissions
status-auto-jail-off = AUTO jail: turned off by hand (BLAZER_AUTO_JAIL=off)

# /status: does auto carry a reviewer, and how many blocks has this session seen?
status-auto-reviewer = Auto-mode reviewer: yes ({ $model }) · session blocks: { $blocks }
status-auto-reviewer-none = Auto-mode reviewer: no · high-risk actions ask you, as in edit · session blocks: { $blocks }

# The /status portrait (app_status_modal.rs). The column padding
# ({s:<11}, {label:<16}) is layout and lives in the code, not here.
status-modal-title = /status — session detail
status-row-model = Model
status-row-provider = Provider
# The switch of lote 163, said out loud. A session whose provider was turned
# off is refused, not moved somewhere else, so this row promises nothing that
# will not happen; a route that fell back names the provider that answered
# instead, because the fallback is the server's and it is silent otherwise.
status-provider-disabled = Provider { $provider } is disabled: the next turn is refused until you turn it on in Settings → Providers.
status-route-disabled = Route { $route }: { $provider } is disabled, so { $instead } answers instead.
status-row-mode = Mode
status-row-ws-chat = WS chat
status-row-config = Config
status-row-notices = Notices
# Off from the factory (decision 6.4, lote 219). When on, the row says what the
# three boxes cover and the threshold, and `/status notify` changes them.
status-notices-on = on · { $coder } · { $long } · { $permissions } · from {$secs} s · `/status notify` changes them
status-notices-off = off · `/status notify on` turns them on
status-notices-coder = Coder jobs
status-notices-long = long tasks
status-notices-permissions = permissions and questions
# `/status notify`
status-notify-usage = Usage: `/status notify [on|off]`, `/status notify coder|long|permissions [on|off]` or `/status notify seconds <n>`.
status-notify-changed = Notices: { $state }.
status-notify-state-on = on
status-notify-state-off = off
status-notify-unknown = I do not know that notices setting. { $usage }
status-notify-seconds = Long tasks are the ones of { $secs } s or more.
status-notify-failed = Could not save it: { $error }
status-row-person = Person
# The person's own instructions and tone (lote 156): the row says what the next
# turn will carry, read from the same place the prompt reads it.
status-person-none = no instructions and no tone
status-person-instructions = instructions written ({ $chars } characters)
status-person-instructions-none = no instructions
status-person-tone = tone: { $tone }
status-person-tone-default = default
status-person-axis-warmth = warmth
status-person-axis-enthusiasm = enthusiasm
status-person-axis-emoji = emoji
status-person-axis-structure = headings and lists
status-row-folder = Folder
status-row-session = Session
status-row-context = Context
status-source-provider = from the provider
status-source-tokenizer = the model's tokenizer
status-source-corrected = corrected
status-source-estimated = estimated
status-context-value = { $used } / { $max } ({ $pct }%) · { $source }
status-breakdown-system = system (est.)
status-breakdown-system-provider = system (provider)
status-breakdown-system-tokenizer = system (tokenizer)
status-breakdown-system-corrected = system (corrected)
status-breakdown-tools = tools (est.)
status-breakdown-conversation = conversation
status-breakdown-free = free
status-until-compaction = until compaction
status-compaction-value = { $free } (compacts at { $trigger })
status-row-windows = Windows
status-windows-none = this provider publishes no usage
status-row-cache = Cache
status-cache-read = read { $value }
status-cache-write = write { $value }
status-cache-tokens = { $tokens } tok
status-cache-unknown-full = unknown — nobody has reported it yet
status-cache-unknown-partial = unknown — some turn did not report it
status-row-calls = Calls

# The server's pieces (design of 07-12, step 2): what the server can have
# running on its own, and why one of them is not. The reason itself is the
# server's words; only the names, the states and the link live here.
status-row-pieces = Pieces
pieces-row = { $name } · { $state }
pieces-state-on = on
pieces-state-off = off
pieces-state-broken = down
pieces-state-no-key = no key
pieces-turns-on = turns on { $what }
pieces-capability-coder = the coder
pieces-capability-exec = running commands
pieces-capability-run = running snippets
pieces-capability-youtube = YouTube
pieces-capability-storage = storage
pieces-capability-contacts = contacts
pieces-capability-github = GitHub
pieces-capability-figma = Figma
pieces-restart-restarted = restarted
pieces-restart-failed = restarted and did not come back
pieces-restart-unavailable = it cannot be restarted: { $env } is not set
# P11 — early tool name announcement: the model has started streaming a
# tool call but the request hasn't fully arrived yet. The status bar
# shows "Preparando swarm_spawn…" so the user knows the agent isn't
# stuck in a long reasoning step.
tool-preparing = Preparing { $tool }…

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
tool-command-more-lines = (+{ $count } more lines)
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

# A tool's status in its card (app_tool_approval.rs).
tool-status-success = Success
tool-status-error = Error
tool-status-running = Running
tool-status-awaiting-approval = Awaiting approval
tool-status-pending = Pending
tool-status-rejected = Rejected

# Header and columns of the tool detail modal (tools_ui.rs).
tool-modal-file = File:
tool-modal-original = Original
tool-modal-new = New
tool-modal-new-file = New file

# ==============================================================================
# Clipboard
# ==============================================================================
clipboard-copied = Copied
clipboard-copy-failed = Could not copy
# Lot 138: reading the clipboard can take a while (a large image, a `wl-paste`
# starting up); past 300 ms the composer says what it is doing, and if the read
# never comes back it says so and stops waiting. Lot 205: giving up takes the
# Enter that was waiting behind it — what was written stays in the box.
paste-in-progress = Pasting…
paste-gave-up = The paste never arrived: the clipboard did not answer. What you wrote is still in the box and nothing was sent.

# ==============================================================================
# ChatGPT link (app_chatgpt_modal.rs)
# ==============================================================================
chatgpt-title = ChatGPT
chatgpt-modal-title = Link ChatGPT
chatgpt-server-line = server · { $url }
chatgpt-linked-badge = ● Account linked
chatgpt-linked-detail = The credential lives on the server and survives deploys.
chatgpt-pending-go = Go to  { $uri }
chatgpt-pending-code-intro = and enter this code:
chatgpt-pending-waiting = Waiting for you to approve it… (r to refresh)
chatgpt-assist-both = Browser opened · code copied to the clipboard.
chatgpt-assist-browser = Browser opened · press c to copy the code.
chatgpt-assist-code = Code copied · press o to open the browser.
chatgpt-assist-hint = Press c to copy and o to open the browser.
chatgpt-pending-can-close = You can close this: the server keeps waiting.
chatgpt-needs-push = This server uses the official sign-in and has no credential yet. A sign-in has to finish in this machine's browser and travel to the server:
chatgpt-needs-push-detail = Press c to copy the order and run it here. The server stamps its own machine id and renews the session from then on.
chatgpt-expired = The code expired without being approved.
chatgpt-unlinked = Not linked.
chatgpt-unlinked-detail = It is not an API key: another endpoint, another bill.
chatgpt-keys-linked = d unlink · r refresh · esc close
chatgpt-keys-pending = c copy code · o open browser · r refresh · esc close
chatgpt-keys-needs-push = c copy the command · r refresh · esc close
chatgpt-keys-unlinked = ⏎ link · r refresh · esc close
chatgpt-assist-done = Browser opened and code copied.
chatgpt-assist-no-code = Browser opened, but the code could not be copied. Press c to retry.
chatgpt-assist-no-browser = Code copied, but the browser could not be opened. Press o to retry.
chatgpt-assist-nothing = Could not open the browser or copy the code. Use c and o to retry.
chatgpt-code-copied = Code copied.
chatgpt-code-copy-failed = Could not copy the code.
chatgpt-command-copied = Command copied.
chatgpt-command-copy-failed = Could not copy the command.
chatgpt-browser-opened = Browser opened.
chatgpt-browser-failed = Could not open the browser.
chatgpt-error-unknown = unknown error
chatgpt-response-unrecognized = unrecognised server response
# The ChatGPT link in direct mode (app_chatgpt_direct.rs): browser and loopback
# callback. It is reached from /provider, the ChatGPT account row.
chatgpt-direct-callback-title = Account linked
chatgpt-direct-callback-body = You can go back to the terminal.
chatgpt-direct-callback-timeout = the browser wait timed out
chatgpt-direct-callback-no-code = the browser sent no code
chatgpt-direct-bind-failed = Could not listen on localhost:{ $port }: { $error }. If a sign-in is already half done, close it and try again.
chatgpt-direct-open-failed-copied = Could not open the browser. The URL was copied to the clipboard, but this attempt is already closed so it does not leave port { $port } busy. Try again from /provider (the ChatGPT account row); if it does not open, paste the copied URL right away.
chatgpt-direct-open-failed = Could not open or copy the URL. Try again from /provider and open this address while the attempt is still live:
chatgpt-direct-cancelled = Linking cancelled: { $error }
chatgpt-direct-callback-invalid = Invalid browser response: { $error }
chatgpt-direct-state-mismatch = The response does not belong to this request; nothing has been saved.
chatgpt-direct-exchange-failed = Could not redeem the code: { $error }
chatgpt-direct-rejected = The provider rejected the code (HTTP { $status }): { $body }
chatgpt-direct-token-unreadable = Unreadable token response: { $error }
chatgpt-direct-store-open-failed = Linked, but the store could not be opened: { $error }
chatgpt-direct-linked = ChatGPT account linked on this machine.
chatgpt-direct-save-failed = Linked, but it could not be saved: { $error }
chatgpt-official-bind-failed = Could not open a free port on 127.0.0.1: { $error }. Try again from /provider.
chatgpt-official-linked = ChatGPT account linked on this machine with your plan (official sign-in).

# ==============================================================================
# Prompt history (app_input.rs)
# ==============================================================================
history-hint-title = History
history-hint-held-up = Release ↑ and press it again to recall an earlier message. It would replace what you are typing.
history-hint-held-down = Release ↓ and press it again to move forward through the history. It would replace the current message.

# ==============================================================================
# Session picker
# ==============================================================================
session-picker-title = Sessions
session-delete-arm = Ctrl+D again to delete «{ $title }». Any other key cancels.
session-deleted = Session deleted: { $title }
session-delete-failed = Could not delete the session: { $error }
session-delete-active = You cannot delete the session you are in. Switch to another first.
session-delete-running = That session has a running agent. Let it finish or cancel it before deleting.
session-delete-elsewhere = That session is open in another Blazer window. Close it there before deleting.
session-delete-remote = That session belongs to another computer: it is deleted where it lives, not from here.
session-picker-elsewhere = in another window
session-picker-remote-away = offline
session-read-only-send = This session is running in another Blazer window. You can only read it here; your text is still in the input.
session-open-elsewhere = Session { $session } is open in another window ({ $detail }): this one does not write to it.
session-open-elsewhere-plain = Session { $session } is open in another window: this one does not write to it.
session-owner-failed = Could not lock this session: { $error }
status-session-elsewhere = In another window
status-session-on-machine = On { $machine }
session-delete-nothing = No session is selected.
session-rename-hint = rename
session-rename-save-hint = Enter save
session-rename-cancel-hint = Esc cancel
session-rename-nothing = No session is selected.
session-rename-remote = That session belongs to another computer: its title is changed there, not from here.
session-rename-empty = The title cannot be empty.
no-saved-sessions = No saved sessions. Use /new to create one.
no-saved-sessions-only-mcp = No conversations of your own: the { $count } in this project are MCP agents, and agent_list shows them.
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
# The `env_request` card (lote 223): the grant is one variable, not a tool,
# so the options speak about it.
env-allow-yes = Yes
env-allow-always = Always
# The card of a command that asks to leave the `auto` jail.
jail-exit-once = Once, outside the jail
jail-exit-always = Always in this project: { $command }
env-allowed-always = "{ $name }" will reach the agent in every conversation from now on. Saved to { $path }
env-allow-save-failed = "{ $name }" passes in this conversation, but the forever part could not be saved: { $error }
your-response = Your response
other-response = Other response
pending = Pending

# ==============================================================================
# Errors / System messages
# ==============================================================================
llm-not-configured = LLM not configured. Options:\n{ $hint }
llm-not-configured-short = LLM not configured: { $error }
server-connect-failed = Server problem: { $error }
server-auth-missing = HTTP 401: the server is reachable, but this TUI has no credentials. Run /login <user> <password>.
server-auth-rejected = HTTP 401: the server rejected the stored credential or it expired. Run /login <user> <password> to renew it.
server-toast-title = Server
server-restarting-bar = server restarting, retrying in { $secs } s
server-restarting-hold = The server is restarting. Your message is saved and will go out on its own as soon as it is back (next try in { $secs } s).
server-turn-cut = The server restarted mid-turn and the turn was cut. Whatever it had produced is above; the server comes back in about { $secs } s and your next message leaves on its own.
server-subagent-turn-cut = The server restarted mid-turn and this sub-agent was cut. Whatever it had produced is above.
server-back = Server is back after { $secs } s.
create-config-hint = Create blazer-client.toml, ~/.blazer/client.toml or blazer-server.toml
compact-failed = Auto-compaction failed: { $error }
generation-cancelled = Generation cancelled by user.
queue-goes-out = Esc stopped the turn: what was queued goes out now, in its order.
queue-recovered-all = Queued messages returned to the input box: { $count }.
queue-nothing-recoverable = Nothing of yours to recover: only commands are queued.
queue-recovered = First queue item recovered to input for editing.
queue-promoted = ⚡ Moved up: it will read it at the next step.
queue-demoted = ⏳ Back at the end: it will be delivered when the agent finishes its turn.
queue-cannot-promote = Cannot move it up: the turn is ending; it goes out right away.
reminder-failed = Could not send reminder (agent not active).
no-active-session = No active session
session-resume-failed = Could not resume session '{ $id }': { $error }
session-load-failed = Could not load session '{ $id }'
shell-exited = Shell '{ $id }' exited (code { $code }).
supershell-dropped = SuperShell: { $count } events dropped (lagged)
supershell-waiting = [SuperShell '{ $id }' is waiting for input. Prompt: '{ $prompt }'. Use SuperShellWrite to respond or ask the user.]

# ==============================================================================
# Startup / Connection
# ==============================================================================
client-ready = Blazer ready.  { $hint }
client-offline-badge = offline
client-server-no-backend = no backend: { $error }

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
# The old menu's flat `help-*` rows lived here. The help of 03-12 draws from
# `help_entries()` (modals/mod.rs) with `help-cmd-*`, `help-key-*` and
# `help-concept-*` keys, so those rows could not reach any screen.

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
agent-error-provider-not-in-runtime = Provider '{ $provider }' is not available in this runtime. Available: { $available }
agent-form-title-new = New agent profile
agent-form-title-edit = Edit agent profile
agent-form-name = Name (required)
agent-form-name-readonly = Name (read-only in edit mode)
agent-form-base = Base (required) — ←/→ to cycle
agent-form-provider = Provider (optional) — ←/→ to cycle
agent-form-model = Model (optional) — ←/→ to cycle
agent-form-model-free = Model (optional, free text — no model list)
agent-form-description = Description (optional)
agent-form-system-prompt = System prompt (optional)
agent-form-reasoning-effort = Reasoning effort (optional) — ←/→ to change
agent-form-max-iterations = Max iterations (optional integer)
agent-form-help-name = The name you will call this profile by. E.g. cheap-allrounder
agent-form-help-base = The kind of agent it starts from: its tools and its rules.
agent-form-help-provider = Who serves the model. «(inherit)» uses this session's provider.
agent-form-help-model = Which model it uses. «(inherit)» uses the provider's default model.
agent-form-help-description = What the profile is for; it shows in the list, to recognise it.
agent-form-help-system-prompt = Extra instructions this profile adds to the agent. E.g. «always answer briefly».
agent-form-help-reasoning-effort = How much it thinks before answering. «(inherit)» sets nothing.
agent-form-help-max-iterations = Work-step ceiling before it stops. Empty: no ceiling.
agent-form-footer-nav = [Tab] next · [Shift+Tab] prev
agent-form-footer-pick = [↑↓] choose · type to filter · [Esc] clear
agent-form-footer-save = [Enter] save · [Esc] cancel
agent-form-inherit = (inherit)
agent-form-none = (none)
agent-form-list-title = Agent profiles
agent-form-list-empty = No profiles defined. Press [n] to create the first one.
agent-form-list-filter = Filter
agent-form-list-no-match = No profile matches what you are looking for.
agent-form-list-count = { $count } profile(s) defined
agent-form-list-footer = [n] new  [d] delete  [e]/[Enter] edit
agent-form-list-footer-filter = type to filter  [⌫] erase  [↑↓] move  [Esc] close
agent-delete-confirm-question = Delete profile '{ $name }'?
agent-delete-confirm-body = This removes the [agents.<name>] section from your config.
agent-delete-confirm-keys = [Y] confirm    [N]/[Esc] cancel
agent-delete-confirm-title = Delete profile
agent-edit-load-failed = Could not load profile '{ $name }': { $error }
agent-list-read-failed = /agents: could not read { $path }: { $error }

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
provider-selected-without-key = Provider { $provider } activated WITHOUT an API key. You will only see what it serves without credentials; if one turns out to be needed, you will be asked on the first attempt.
provider-api-key-required-server = The server's provider needs its API key: reopen the picker and type it.
provider-needs-api-key = { $provider } does need an API key. Type /provider { $provider } to enter it.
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
provider-custom-validation-inline-key-required = Inline key mode requires an API key.
provider-custom-validation-env-required = Env mode requires an environment variable.
provider-custom-added-activated = Custom provider '{ $id }' added and activated: { $url } ({ $model })
provider-custom-added-no-model = Custom provider '{ $id }' added with no model: { $url }. Pick one with /provider and /model.
provider-custom-save-error = Could not save: { $error }
provider-no-model = no model
provider-none = no provider
provider-custom-description = Configure endpoint, model and authentication
provider-server-subtitle = Server { $url }
provider-server-backend-read-error = Could not read server backend: { $error }
provider-no-default-model = no default model
# The provider picker (modals/mod.rs): the badge a row wears, the custom
# provider form and the API key step.
provider-badge-custom = CUSTOM
provider-badge-add = ADD
provider-badge-active = ACTIVE
provider-badge-connected = CONNECTED
provider-badge-no-key = NO KEY!
# Lote 163: a provider that is switched off keeps its row here and nowhere
# else, so the switch can be found again. The badge says which row it is.
provider-badge-disabled = DISABLED
provider-disabled-toggle-off = Provider '{ $id }' switched off. Its key and every setting stay where they are.
provider-disabled-toggle-on = Provider '{ $id }' is on again.
provider-disabled-toggle-error = Could not flip the switch: { $error }
# Lot 205: the server's own rule, with the same way out. Switching off the last
# provider that is on leaves every turn on a service with no credential.
provider-disabled-toggle-last = Cannot switch off the last provider: add another one, or delete it.
provider-custom-auth-none = no key
provider-custom-auth-inline = inline key
provider-custom-auth-env = environment variable
provider-custom-format-openai = OpenAI-compatible (Chat Completions)
provider-custom-format-responses = OpenAI Responses
provider-custom-format-anthropic = Anthropic SDK
provider-custom-field-id = Provider ID (required)
provider-custom-field-label = Display name (optional)
provider-custom-field-base-url = Endpoint base URL (required)
provider-custom-field-model = Initial model (optional: pick later)
provider-custom-field-format = Format - <-/-> to cycle
provider-custom-field-auth = Auth - <-/-> to cycle
provider-custom-field-api-key = API key inline
provider-custom-field-api-key-inactive = API key inline (inactive)
provider-custom-field-api-key-env = API key env var
provider-custom-field-api-key-env-inactive = API key env var (inactive)
provider-custom-keys = [Tab] next  [Shift+Tab] prev  [<-] [->] cycle  [Ctrl+K] show key  [Enter] save  [Esc] cancel
provider-api-key-prompt = Provider: { $label }  ({ $id })\nPaste your API key and press Enter{ $env }
provider-api-key-env-alt = or else: export { $var }=<your-key>
provider-api-key-title = API Key
provider-api-key-title-visible = API Key (visible)
provider-api-key-keys = [Enter] Save and activate  [Tab] Show/hide  [Esc] Cancel
provider-chatgpt-label = ChatGPT (subscription)
provider-chatgpt-detail-link = Link your account — no API key
provider-chatgpt-detail-linked = Account linked · no API key
provider-chatgpt-detail-link-browser = Link your account — opens the browser, no API key
provider-picker-subtitle-direct = Direct mode
provider-custom-error-no-home = ~/.blazer could not be found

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
server-model-output-error = server returned { $status }
server-http-status = HTTP { $status }

# /server — what it is connected to, and how to change it. The `ws:` URL and the
# config path live in /status.
cmd-server-connection-direct = Connection: direct
cmd-server-connection-server = Connection: server · { $url }
cmd-server-saved-unused = Saved server: { $url } (unused right now)
cmd-server-saved-none = Saved server: — (no address saved yet)
cmd-server-provider = Provider: { $provider }
cmd-server-model = Model: { $model }
cmd-server-hint-on = /server on            connect to that server
cmd-server-hint-url = /server <address>    connect to another one and save it
cmd-server-hint-direct = /server direct        go back to direct
cmd-server-hint-first = /server <address>    connect to a server for the first time
cmd-server-no-url = No server address is saved. Use /server <http://host:8080> the first time; after that /server on is enough.
cmd-server-connected = Connected to { $url }
cmd-server-connect-failed = Cannot connect to { $url }: { $error }
cmd-server-failed-saved = The address is saved, but you are still in direct mode. Once the server is up, /server on connects to it.
cmd-server-failed-kept = I changed nothing: what you had still stands. Check that the server is up and that the address is right.
cmd-server-direct-on = Connection: direct
cmd-server-direct-saved =  · server { $url } is saved and unused
cmd-server-direct-error = Could not switch to direct mode: { $error }
cmd-server-save-error = Could not save the address: { $error }
cmd-server-next-turn =  ·  applies on the next turn (the run in progress keeps the previous one)
cmd-server-access-status-off = Cloudflare Access: no service token. If the server is behind an Access application, «/server access <client-id>» sets one up: the id goes into client.toml and the secret into the credential store.
cmd-server-access-status-on = Cloudflare Access: service token in use (id { $id }). Every call to the server carries it.
cmd-server-access-status-no-secret = Cloudflare Access: id { $id } is saved, but the secret is missing. «/server access { $id }» asks for it again.
cmd-server-access-saved = Cloudflare Access: id { $id } saved in { $path }. Now type the secret into the private field; it is not written to the toml and never shown again.
cmd-server-access-intro = Type or paste the secret of the Cloudflare Access service token (the one you created with the id { $id }). It is shown as dots.
cmd-server-access-off = Cloudflare Access: token removed. Calls to the server no longer carry it.
cmd-server-access-error = Cloudflare Access: could not save: { $error }

# ==============================================================================
# Model picker (app_model_picker.rs)
# ==============================================================================
model-picker-no-models = No models yet: refresh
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
# Lote 195: every selector offers the models of its own type. A model nobody
# describes shows up in the chat one, marked, instead of being hidden.
model-picker-kind-unknown = unknown type
model-picker-hidden-by-kind = { $count } of another type · Ctrl+A shows them
model-kind-chat = chat
model-kind-image = image
model-kind-video = video
model-kind-speech = voice
model-kind-embedding = embeddings
model-kind-transcription = transcription
model-picker-effort-model = model

# ==============================================================================
# Input area
# ==============================================================================
input-title = Message
input-title-search = history: { $query }
input-title-answer = Answer to the question
input-title-reminder = Now (reminder)
input-title-while-busy = Message · Enter: at the end · Ctrl+Enter: now
input-title-while-busy-prefix = Message · Enter: at the end · !reminder: now
# Ctrl+S: the short mark beside the input while a message is parked, and the
# three notices of the shortcut (app_stash.rs).
input-stash-mark = · parked
stash-saved = Message parked. Ctrl+S on an empty box brings it back.
stash-replaced = Message parked; the one that was there has been replaced.
stash-nothing-to-park = Nothing to park and nothing parked: write something and Ctrl+S sets it aside.
reminder-label = Reminder
recap-label = Recap
recap-generating = Writing the recap with { $model }…
recap-too-short = Not enough conversation to recap yet.
recap-error = Could not generate the recap: { $error }
# `/review` (app_review.rs): the notice while the model reads the diff, and the
# failure when it could not. The answer itself arrives as a normal assistant
# message, with no card.
review-start = Reviewing the repository's diff with { $model }…
review-error = Could not review the diff: { $error }
cost-title-month = Spend for { $month }
cost-total = Total: { $cost } over { $calls } calls · input { $input } (cache { $hit }) · output { $output }
# The two table lines of /cost (app_spend.rs). The columns are padded in code
# ({:<18}, {:>6}…) so the figures never shift: only the words in between are
# here.
cost-call-line = { $time }  { $model } in { $input } cache { $hit }  out { $output }  { $latency }  { $cost }
cost-row-line = { $key } { $calls } in { $input } cache { $hit } out { $output }  { $cost }{ $unknown }
cost-by-model = By model
cost-by-day = By day
cost-empty = No calls recorded in { $month } yet. The ledger fills from now on, with every model reply.
cost-unpriced = +? { $n } calls with no known price: the real total is higher.
cost-unpriced-help = To set a manual price, edit ~/.blazer/prices.json (or BLAZER_PRICE_BOOK); format and example in docs/spending.md.
# Encargo 269: which calls have no price, and that plan or local ones do not.
cost-unpriced-which = Without a known price: { $list }
cost-unpriced-more = (and { $n } more)
cost-subscription = { $n } calls included in the subscription: no per-token price.
cost-subscription-word = included
cost-estimated = ~ { $n } calls with an estimated cost: a maximum, the provider did not say how much came from cache.
# Lot 205: the same «~» mark, but the figure is not a ceiling: this model charges
# more to write the cache than for fresh input, so a write-heavy turn can bill a
# little above it.
cost-approximate = ~ { $n } calls with an approximate cost: not a maximum, this model charges more to write the cache than for fresh input.
cost-session-title = This session: { $calls } calls · { $cost } · cache { $hit }
cost-session-empty = This session has no recorded calls yet.
cost-csv-done = Exported to { $path } ({ $rows } calls).
cost-csv-failed = Could not write { $path }: { $error }
cost-off = The spending ledger is not active in this run.
cache-note-tools = the tool definitions changed
cache-note-system = the system prompt changed
cache-note-message-changed = message { $index } ({ $role }) changed
cache-note-message-removed = message { $index } ({ $role }) disappeared
cache-lost-ours = ⚠ cache lost after a change on our side: { $why }
cache-lost-theirs = ⚠ cache lost with an identical prefix: the provider dropped it{ $gap }
probe-title = Probe of { $provider } · { $model }
probe-unknown = unknown
probe-label-literal = Provider price
probe-label-catalog = Catalogue
probe-label-measured = Measured
probe-label-cost = Call cost
probe-saved = { $n } prices saved
probe-same = matches the provider
probe-differs = differs from the provider: the provider's figure wins
probe-served-by = served by { $name }
probe-first-token = first token
probe-cost-line = the provider says { $said } · tokens × price { $calc }
probe-endpoints = Endpoints, cheapest first (input / output per million · quantisation · uptime · speed)
probe-forgot = Forgot { $n } saved prices for { $provider }. The catalogue applies again.
price-changed = A provider-published price changed: { $what }. Earlier ledger entries are left as they were.
probe-busy = A probe is already running.
probe-no-model = There is no active model to probe. Try /probe endpoints <model>.
probe-direct-only = The probe measures the active provider and only works in direct mode. /probe endpoints <model> works in any mode.
probe-started = Probing the provider… (a few seconds)
probe-label-cache = Cache
probe-cache-yes = yes: the 2nd call read { $cached } of { $prompt } tokens ({ $pct }%)
probe-cache-no = no: the 2nd call was as cold as the 1st (this provider does not cache, or does not say)
probe-cache-unknown = unknown: the provider does not report its cache
probe-price-cache = cache { $price }
probe-note-price-book-failed = could not save the price book: { $error }
probe-note-openai-only = measured call: OpenAI-compatible providers only for now
input-title-steer = Steer
queue-empty = queue empty
queue-label-at-the-end = ⏳ At the end
queue-label-at-the-end-server = ⏳ At the end · waiting for the server
queue-label-now = ⚡ Now
queue-label-now-when-answered = ⚡ Now · read once you answer
queue-edit-hint = · Alt+↑ now / at the end · Ctrl+T edit · Ctrl+Shift+T recover
queue-modal-hint = · waits for the modal to close
images-title = Attachments
esc-remove-last = Esc removes last
commands-title = Commands
no-matches = No matches
mention-title = @ Attach
mention-server-failed = The server's library did not answer
mention-too-many = A message carries at most 10 files; remove one before adding another
mode-picker-title = 🤖 Change Mode

# ==============================================================================
# Mode descriptions
# ==============================================================================
ask-desc = ✋ Ask     - UI confirmation for each tool
edit-desc = ✍ Edit    - Auto reads and edits
auto-desc = ⚡ Auto    - Autonomous; asks only for dangerous calls
yolo-desc = 🔥 YOLO    - Asks nothing (except spending and skills)
plan-desc = 📋 Plan    - Read-only and exploration
chat-desc = 💬 Chat    - Asks before writing; your /permissions rules apply

# ==============================================================================
# Chat render (continued)
# ==============================================================================
system-label = · System  { $timestamp }
system-notice-label = · System notice  { $timestamp }
thinking-collapsed = ▶ Thinking...
thinking-expanded = ▼ Thinking...
diff-label = [diff]
skill-loaded = Skill loaded
preview-hint = preview: { $shown } of { $total } lines · click tool to open full
click-diff-hint = click [diff] to see full →
edits-proposed = { $count } edit(s) proposed ↓
subagent-result-hint = result available · click [diff] to see full
click-preview = [click to preview]
view-image = view image
more-lines-hint = ... { $count } more line(s) · click [diff] to see full
action-required = ⚠ Action Required
input-required = ✋ Input Required
deny-reason-prompt = ↳ Why not?
enter-send-esc-cancel = Enter send  Esc cancel
esc-cancel = Esc Cancel
user-question-hint-options = ↑↓ or 1..9 or click to answer · Enter send · Esc cancel
user-question-hint-freeform = Type your response · Enter send · Esc cancel
user-question-hint-answering = The answer is written in the message box · Enter send · Esc back to the options
user-question-answer-in-box = write the answer in the message box below
user-question-need-answer = I need an answer before continuing.
user-question-place = { $number } of { $total }
user-question-html-preview = This drawing is HTML: the web shows it, this screen cannot
user-question-hint-several = space or the number to tick · Enter send · Esc cancel
prompt-waiting-hint = Finish typing: the prompt activates when you stop · F2 activates it now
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
startup-message = Warming up the engines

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
# /compact undo: undoes the last emergency compaction without deleting anything from the file.
compact-undo-no-session = There is no active session to recover.
compact-undo-done = Emergency compaction undone (part(s) { $parts }). Nothing has been deleted from the file: the session goes back to the full history the next time you load it.
compact-undo-none = There is no pending emergency compaction to undo.
compact-undo-failed = Could not undo the emergency compaction: { $error }
compact-manual-summary = Manual compaction complete.\nSource session: { $source }\n\n{ $summary }
compact-session-title = Blazer Session { $time }
# Collapsed one-liner shown on the "--- compacted ---" marker, one per rung.
compact-marker-auto = Session compacted · summary · { $before } → { $after } tokens
compact-marker-micro = Session compacted · tool pruning · { $before } → { $after } tokens
compact-marker-emergency = Session compacted · emergency · { $before } → { $after } tokens
# Expanded detail shown when the marker is unfolded.
compact-marker-report = Messages: { $messages_before } → { $messages_after } · Tokens: { $tokens_before } → { $tokens_after }\n{ $dropped }
compact-marker-error = Failed: { $error }
# Compaction notices: the core sends the facts and each client words them in
# its own language (lote 260); they used to go out as one bilingual string.
compact-notice-tail = Compaction kept the person's messages whole and condensed { $count } old tool results of the kept tail to one line each; the full text stays in the session JSONL.
compact-notice-summary-cut = Compaction not applied: the summary was cut short (finish_reason = "{ $reason }") and the conversation is untouched. On a local model with reserved slots, compaction must ride the conversation's own slot, not the aux one.
# Status-bar animation while a compaction is in flight (design point 7).
compacting-label = compacting

# ==============================================================================
# Empty stream diagnostics
# ==============================================================================
turn-failed-title = The turn could not be completed

# The two marks of a cut turn. The transcript keeps them in English because the
# model reads them when the conversation comes back; the message row carries its
# `kind` and this is what the screen says.
turn-cut-provider = _[Turn cut: the provider failed.]_
turn-cut-output-limit = _[Turn cut: it ran out of output.]_

# ==============================================================================
# Provider errors, in the language of the screen (lot 205, 17.1)
# ==============================================================================
# `blazer-common` picks the keys (`provider_error::label_key` and `advice_key`):
# the short label of each failure class and what the person can do about it. The
# web translates the same keys in its `i18n.ts`.
provider-error-label-context = context window exhausted
provider-error-label-request-too-large = the request does not fit
provider-error-label-no-first-byte = the provider never started answering
provider-error-label-rate-limit = rate limit or quota
provider-error-label-subscription = subscription window spent
provider-error-label-key-limit = the key's own spend limit
provider-error-label-balance = provider balance exhausted
provider-error-label-auth = could not authenticate
provider-error-label-server = the provider's server failed
provider-error-label-other = provider error
provider-error-advice-balance = The provider account is out of balance: top it up, or pick another provider or model with /model. Retrying does not fix it.
provider-error-advice-key-limit = This key's own spend limit is spent, not the account's balance: raise or reset the key's limit in the provider's panel, or use another key or model with /model. Retrying does not fix it.
provider-error-advice-rate-limit = The provider is rate-limiting: wait a moment, or switch model with /model.
provider-error-advice-rate-limit-wait = The provider is rate-limiting: wait { $secs } s, or switch model with /model.
provider-error-advice-request-too-large = The request is too large for the provider: drop attachments (images travel inside the request and do not count as tokens, so compacting the text cannot fix it); if it still does not fit, compact with /compact.
provider-error-advice-context = The session does not fit the provider's window: compact with /compact or open another one.
empty-stream-no-output = The model returned no visible text or tools for this message.
empty-stream-duration = duration: { $duration } ms
empty-stream-chunks = chunks: text { $text } / thinking { $think } / tools { $tools }
empty-stream-diagnostic = diagnostic: stream ended without deltas or explicit provider error.

# ==============================================================================
# Tool activity summary
# ==============================================================================
tool-activity-header = Tool activity:
tool-activity-more = … { $count } more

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
reminder-saved = 📌 Reminder queued for the next safe step (current work is not interrupted).

# ==============================================================================
# Image attach
# ==============================================================================
attach-file-not-found = File not found: { $path }
attach-clipboard-no-image-linux = No image in clipboard. Copy an image and try again, or use /attach /path/image.png
attach-clipboard-no-image-macos = No image in clipboard (install pngpaste with brew).
attach-clipboard-no-image-windows = No image in the clipboard.
attach-clipboard-error = Could not read the clipboard: { $error }
attach-save-error = Could not save the pasted image: { $error }
paste-empty-hint = The paste arrived empty. To attach the clipboard image use Alt+V (Windows Terminal and VS Code keep Ctrl+V for themselves).
image-paste-terminal-hint = The terminal keeps Ctrl+V for its own paste ({ $terminal }). Use Alt+V for the image, drag the image file into this window, or /attach <path>.
image-paste-ssh-hint = This session runs over SSH: the clipboard is the remote machine's. Drag the image file into this window or use /attach <path>.
attach-not-supported = /attach is not supported on this operating system.
attach-not-an-image = /attach does not take { $path }. It takes images (png, jpg, jpeg, webp, gif), audio (mp3, wav, ogg, flac, m4a) and video (mp4, mov, webm, avi, wmv, mkv). For other files, write the path with @ and the agent will read it.
attach-too-big = { $path } is { $size } MB and /attach takes up to { $max } MB: the file travels whole inside the request to the model.

# ==============================================================================
# Welcome message
# ==============================================================================
welcome-hint = Write what you need in natural language.\nType / to see available commands.

# A variable inherited from the tool this grew out of still points the provider
# catalogue. It works, and the Blazer name wins when both are set; this says so
# once per process, because nothing on screen would ever show which file won.
providers-alias-title = Old variable name
providers-alias-body = { $name } points the provider catalogue. Its name is BLAZER_PROVIDERS_FILE, and it wins when both are set: rename yours when you can.

# ==============================================================================
# Sub-agent results
# ==============================================================================
subagent-swarm-member-result = Swarm member result
subagent-async-result = Async sub-agent result
subagent-failed = sub-agent failed
subagent-tool-failed = Sub-agent failed
subagent-finished-without-tools = finished without using any tool
provider-wait = waiting for the provider: { $secs } s
stopped-while-awaiting-approval = You stopped it while it was waiting for your permission: «{ $tool}» did not run.
provider-stall-retry = The provider did not answer within { $waited }; retry { $attempt } of { $of }…
provider-stall-retry-untimed = The provider did not answer; retry { $attempt } of { $of }…
agent-status-closing = Closing this agent…
agent-status-closed = The coordinator closed this agent
agent-status-force-closed = Someone stopped this agent

# ==============================================================================
# Session picker
# ==============================================================================
session-picker-subtitle = { $count } saved for this project
session-picker-mcp-agents = { $count } from the MCP, kept apart (agent_list)
session-picker-no-preview = No preview
session-picker-read-error = Could not read sessions: { $error }

# ==============================================================================
# Duration formatting
# ==============================================================================
# `humanize_age` (utils.rs): how old a session in the picker is.
duration-now = just now
duration-unknown = unknown
duration-seconds-ago = { $seconds } s ago
duration-minutes-ago = { $minutes } min ago
duration-hours-ago = { $hours } h ago
duration-days-ago = { $days } d ago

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
rewind-modal-title = Go back to a message
rewind-subtitle = The conversation, newest first: choose where you go back to
rewind-nav-hint = ↑↓ navigate · Enter choose · Esc close
rewind-role-user = you
rewind-role-assistant = agent
rewind-scope-title = What goes back?
rewind-scope-summary = Going back in the conversation removes this message and the ones after it ({ $count } in all).
rewind-scope-conversation = Only the conversation
rewind-scope-conversation-and-files = The conversation and the files
rewind-scope-files-only = Only the files (the conversation stays as it is)
rewind-scope-hint = ↑↓ choose · Enter apply · Esc back to the list
rewind-cut = Conversation cut: { $count } message(s) removed.
rewind-files-restored = Files restored to the point of "{ $file }".
rewind-files-none = This session has not touched any file: nothing to restore.
rewind-files-too-early = There is no file snapshot that far back: the files stay as they are.
rewind-files-failed = The files could not be restored: { $error }
rewind-nothing = There are no messages to go back to.
rewind-not-saved = Nothing was cut: the session file could not be marked ({ $error }).
fork-done = Session forked: { $title } ({ $id }). The original is as it was.
fork-default-title = Copy of a session
fork-failed = The session could not be forked: { $error }
cmddesc-btw = Ask aside without touching the conversation: it inherits the context and is discarded on return
btw-name = Aside
btw-title = Aside · { $title }
btw-opened = Aside opened over “{ $title }”. Ask anything; Esc (or Ctrl+C) goes back and discards it.
btw-already-open = An aside is already open: Esc (or Ctrl+C) goes back and discards it. Type your question to carry on in it.
btw-needs-conversation = The aside inherits this conversation, and there is nothing to inherit yet: say something to it first and try again.
btw-open-failed = The conversation could not be copied into the aside.
btw-mode-line = In the aside · Esc goes back and discards it
btw-mode-line-busy = In the aside · one slot: the main waits while this answers
help-cmd-btw-title = /btw
help-cmd-btw-summary = Ask something aside: it inherits this conversation and is discarded when you go back.
help-cmd-btw-detail = Opens a side conversation that inherits this one's history as it stands now. What came along is reference material: the aside reads, searches and answers, and changes nothing unless you ask for it inside it, with the session's permission mode. `/btw <question>` asks it right away; without an argument you type it, and it can go several rounds. Esc (or Ctrl+C) goes back to the main conversation and throws the aside away: it never appears in the session list, leaves nothing in the main transcript and spends none of its context. With a local model it shares the main's slot — the prefix is already in its cache — so the main waits while the aside answers; with an API provider they run in parallel.
tools-title = Tool switches
tools-subtitle = Enter turns the highlighted one on or off · Esc closes · browser and computer use belong to this session and are forgotten when it closes
tools-nav-hint = ↑↓ move · Enter change · Esc close
tools-state-on = on
tools-state-off = off
tools-line = { $mark } { $label } — { $state }
tools-label-computer-use = Computer-use (mouse, keyboard, screenshots)
tools-label-browser = Browser (Chromium)
tools-label-script = Code mode (run_script)
tools-label-extras = Connectors (YouTube)
tools-label-thinking = Thinking block
tools-label-coauthor = Sign commits as Blazer
coauthor-on = This session's commits are signed as Blazer.
coauthor-off = This session's commits are no longer signed as Blazer.
coauthor-status-on = Commit signing as Blazer: on.
coauthor-status-off = Commit signing as Blazer: off.
coauthor-status-usage = Usage: /coauthor on | off.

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
sync-title-overwrite = Sync — that one is already here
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
sync-overwrite-question = { $count } conversation(s) you are pulling already exist here:
sync-overwrite-replace = Replace them with the pulled ones
sync-overwrite-rename = Keep them and save the pulled ones under another name
sync-overwrite-cancel = Cancel: bring nothing
sync-overwrite-footer = [↑/↓] choose   [Enter] confirm   [Esc] cancel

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
sync-pull-cancelled = Cancelled: nothing was pulled and no conversation here was touched.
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

# Ctrl+click on a marker (`[Image 1]`, `[Audio 2]`) or a chip: the file, with the
# system's own program. The plain click keeps opening the TUI's preview
# (lote 152, 07-12).
open-no-program = there is no program to open { $path }
open-file-missing = the file of { $path } is not on this machine
# The attachments box's own footer, beside «Esc removes last»: the gesture that
# opens the file outside the TUI.
open-ctrl-click-hint = Ctrl+click: open with the system's program

help-key-ctrl-click-title = Ctrl+click
help-key-ctrl-click-summary = Open an attachment's file with the system's program.
help-key-ctrl-click-detail =
    With Ctrl held, a click on `[Image 1]`, `[Audio 2]` or `[Video 3]` — in the composer or in a message — and on the chip of an attachment or a capture opens the file with whatever program the system has for it: the image viewer, the player, whichever it is. The plain click does not change: it opens the preview inside the TUI. An attachment that lives on the server is downloaded to a temporary file first, and that copy is what opens. When there is nothing to open it with, the footer says so. In a terminal that understands links (kitty, Windows Terminal, WezTerm) the marker is also a `file://` link, and the terminal itself can open it.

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
cmd-mode-invalid = Invalid mode '{ $mode }'. Options: { $modes }
cmd-mode-desc-chat = 💬 chat: reads freely, asks for the rest; your /permissions rules apply
cmd-mode-desc-ask = ✋ asks UI confirmation for each tool
cmd-mode-desc-edit = ✍ automatic reads and edits; bash/git with UI review
cmd-mode-desc-auto = ⚡ autonomous; asks only for dangerous calls
cmd-mode-desc-yolo = 🔥 asks nothing. Still refused outright: deleting your home or the project, touching ~/.ssh, /etc or .git, formatting disks. Spending and skills still ask
cmd-mode-desc-plan = 📋 read-only and planning
cmd-lang-changed-en = Language changed to English.
cmd-lang-changed-es = Idioma cambiado a español.
cmd-lang-current = Current language: { $lang }. Usage: /lang en | /lang es

# ── Remote control (/remote) ─────────────────────────────────────────────────
cmddesc-remote = Remote control from the web: /remote live | off | all | all off
cmddesc-take = Take this session over for this window or this computer (/take)
cmd-remote-status-off = Remote: off. «/remote live» offers this session; «/remote all» offers every one.
cmd-remote-status-live = Remote: this session is live.
cmd-remote-status-kept = Remote: with a copy. This session is saved to the server at the end of every turn.
cmd-remote-status-all = Global setting: every session is offered («/remote all off» clears it).
cmd-remote-status-link = Link: { $link } · { $url }
cmd-remote-link-up = connected
cmd-remote-link-retrying = retrying
cmd-remote-now-live = Remote: live. This session now shows up on the web.
cmd-remote-already-live = This session was already live.
cmd-remote-now-off = Remote: off. The session no longer shows up on the web.
cmd-remote-was-off = This session was not remote.
cmd-remote-all-on = Remote: every open session ({ $count }) is live, and so is every one you open. Saved to the config.
cmd-remote-all-off = Remote: stopped offering every session.
cmd-remote-save-failed = Could not save the setting: { $error }
cmd-remote-no-server = No server configured with a URL and a credential («/login»): nothing is offered. Direct mode works too, when a server is configured.
cmd-remote-no-session = No session is open.
cmd-remote-not-owner = Another window owns this session: here you can only watch it.
cmd-remote-now-kept = Remote: with a copy. The session is on the web, and its copy is saved at the end of every turn.
cmd-remote-copy-refused = Copy not uploaded: { $reason }. This session stops being uploaded.
cmd-remote-usage = Usage: /remote [live | keep | off | all | all off | folder | archive | delete]
remote-take-usage = Usage: /take  (the yes that confirms is /take yes)
remote-released = Another computer has taken this session. It is read-only here now; what there was is uploaded.
remote-lost-ownership = { $machine } has this session now: you can only read it here. What never made it to the server is still on this PC: `/fork` saves it as a new session, never mixed with the other one.
remote-copy-opened = Copy of { $machine } brought here (last upload: { $uploaded }). Open read-only: `/take` to continue here.
remote-copy-opened-no-date = Copy of { $machine } brought here. Open read-only: `/take` to continue here.
remote-copy-local-kept = There was already a copy of this session on this PC: it opens read-only and the one from { $machine } is not downloaded, so what never uploaded is not overwritten. `/fork` saves what is here as a new session; after that, `/take` brings the server's.
remote-copy-download-failed = Could not bring the copy from { $machine }: { $error }
remote-copy-ask-folder = The folder { $folder } does not exist on this computer. Which one do we continue in? `/remote folder <path>` with a folder that exists. None is created on its own.
remote-copy-ask-folder-proposed = The folder { $folder } does not exist on this computer. The proposal is { $proposed } (`/remote folder` uses it); or name another with `/remote folder <path>`. None is created on its own.
remote-copy-folder-missing = That folder does not exist on this computer: { $folder }. It is not created; name one that exists.
remote-copy-nothing-pending = No copy is waiting for a folder.
remote-copy-open-failed = Could not open the copy: { $error }
remote-take-taken = Session taken: it continues here under owner number { $epoch }.
remote-take-away = { $machine } is not connected. The last thing it uploaded is from { $uploaded }. If it had work it never uploaded, it will stay there, apart. To continue here: `/take yes`.
remote-take-away-no-date = { $machine } is not connected, and there is no record of when it last uploaded. To continue here: `/take yes`.
remote-take-no-answer = { $machine } did not let go in time. If it is working, wait for it to finish and ask again.
remote-take-busy = Another computer is already asking for this session.
remote-take-waiting = Taking the session from { $machine }… waiting for the server.
remote-take-inflight = This session is already being taken; wait for the server to answer.
remote-take-not-a-copy = This session is not a copy from another computer: there is nothing to take.
remote-take-not-open = Open the copy from the picker first: `/sessions`.
remote-take-nothing = There is no session to take here.
remote-take-failed = Could not ask for the session: { $error }
remote-prompt-take-title = Take the session
remote-prompt-take-question = The other computer is not there to let go. If it had work it never uploaded, that stays there on its own.
remote-prompt-take-yes = Yes, bring it here (`/take yes`)
remote-prompt-take-no = No, leave it where it is
remote-prompt-take-left = Nothing moved: the session stays on { $machine }.
remote-prompt-folder-title = Which folder do we continue in?
remote-prompt-folder-question = The folder { $folder } is not on this PC. Pick one that exists; none is created on its own.
remote-prompt-folder-here = Continue in { $folder }
remote-prompt-folder-manual = Another folder, typed (`/remote folder <path>`)
remote-prompt-keys = ↑↓ choose · Enter confirm · Esc close. The orders still work.
remote-prompt-closed = Nothing changed. The same answer, typed: `/take yes` or `/remote folder <path>`.
peer-held-notice-title = A message from another machine
peer-held-notice-body = { $from } wants to talk to «{ $session }». `/peers` to see it and decide.
peer-held-notice-more = { $count } messages from other machines are waiting for your yes. `/peers` shows them one by one.
shared-folder-title = Another session in this folder
shared-folder-body = «{ $name }» has a live session in this same git folder: there may be changes that are not yours.

cmddesc-peers = Messages from other machines waiting for your yes (/peers)
peer-held-title = A message from another machine
peer-held-from = From { $from } · for «{ $session }»
peer-held-accept = Accept and hand it over
peer-held-reject = Reject and tell the sender
peer-held-keys = ↑↓ choose · Enter confirm · PgUp/PgDn read · Esc close and leave it waiting
peer-held-keys-more = ↑↓ choose · Enter confirm · PgUp/PgDn read · Esc close. And { $count } more waiting.
peer-held-accepted = Handed to «{ $session }»: it will read it between two tools.
peer-held-accepted-woken = Handed to «{ $session }», which was stopped: a turn starts.
peer-held-refused = It did not enter: { $reason }
# Why a message was refused, one key per reason: the core hands over the facts
# (and the English the model reads), and the sentence on screen is built here.
peer-refused-empty = the message was empty
peer-refused-no-live-session = no live session is called «{ $target }»
peer-refused-ambiguous = «{ $target }» does not name a single session: use its id
peer-refused-no-local-session = no session of this instance is called «{ $target }»; another machine's carries its machine in front, and `list_sessions` says what each one is called
peer-refused-several = more than one session is called «{ $target }»: use its id
peer-refused-itself = a session does not write to itself: that would be a loop
peer-refused-disconnected = «{ $address }» is disconnected
peer-refused-remote-off = this instance does not take messages from other machines (peers.remote = off)
peer-refused-queue-full = «{ $address }» has { $max } unread messages: no more are taken until it reads them
peer-refused-gone = the session it was for is gone
peer-refused-held-full = { $max } messages from other machines are waiting for a yes: no more are taken until they are read
peer-refused-no-answer = the Blazer window that runs «{ $address }» did not take it: { $why }
peer-woke-title = Another session wrote
peer-woke-body = { $from } wrote to «{ $session }», which is answering in the background.
peer-held-gone = That message was no longer waiting.
peer-held-rejected = Rejected. Telling { $from } it did not enter.
peer-held-reply = I rejected your message for «{ $session }»: nothing enters here without the person saying yes. Do not send it again.
peer-held-told = { $from } now knows its message did not enter.
peer-held-not-told = I could not tell { $from }: { $reason }. The message did not enter anyway.
peer-held-no-server = there is no server to tell it through
peer-held-closed = It is still waiting: `/peers` opens it again.
peers-none = No message from another machine is waiting for your yes.
peers-unknown = No waiting message has that id.
peers-usage = Usage: `/peers` to see them, `/peers accept [id]` or `/peers reject [id]`.

local-take-waiting = Asking the other window for the session… waiting for it to let go.
local-take-taken = Session taken: this window continues it, reading from disk what was already done.
local-take-given = Another window has taken the session. It is read-only here now.
local-take-no-answer = The other window is not answering. Close it to continue here.
local-take-already-owner = This window already owns the session: there is nothing to ask for.
local-take-nothing = There is no open session to take here.
local-take-failed = Could not ask for the session: { $error }
remote-archive-done = Copy archived: it no longer appears in the server's list. Nothing was deleted; `/remote archive off` brings it back.
remote-archive-restored = Copy recovered: it appears in the server's list again.
remote-archive-failed = Could not archive the copy: { $status }
remote-delete-confirm = This deletes session { $id }'s copy from the server for good, with no undo and no other copy. To confirm: `/remote delete yes`.
remote-delete-done = Copy deleted from the server: no file is left behind.
remote-delete-failed = Could not delete the copy: { $status }
cmd-remote-attachment-failed = Could not save the attachment that came from the web: { $error }
cmd-remote-attachment-too-big = The attachment «{ $name }» is past the { $limit } MB cap and was not saved. Copy it to the PC another way.
remote-untitled-session = untitled
remote-status-live = remote: live
remote-status-offline = remote: offline
remote-message-label = remote
peer-message-label = from { $origin }
cmd-theme-changed = Theme changed to "{ $name }".
cmd-theme-unknown = Unknown theme: { $name }. Use /theme to list available themes.
cmd-theme-list-title = Available themes:
cmd-theme-active = (active)
theme-picker-title = Theme picker
theme-picker-subtitle = ↑/↓ previews live · Enter keeps · Esc restores
settings-watch-theme = { $file } switches the theme to "{ $theme }".
settings-watch-lang = { $file } switches the language to { $lang }.
# The warnings the permission card shows beside a change the agent proposes
# (lote 135b). One key per warning, named by the registry in
# `blazer-common/src/config_keys.rs`.
config-note-spends = It spends a model call every time you come back to a session that was closed.
config-note-notices = With desktop notices off, the agent's questions stay in the TUI only.
config-note-skills = With skills off the index is not in the prompt and the tool that loads them answers that you have them off; switching them on works at once. This is the switch, not a filter.
config-preview-title = Change in { $file }
approval-message-more = { $count ->
    [one] … and 1 more line
   *[other] … and { $count } more lines
}
config-applied = { $key } = { $value } · saved to { $file }
config-applied-removed = { $key } removed from { $file }: the default value is back
config-applied-now = { $key } applied now
config-applied-next-turn = { $key } applies from the next turn
config-applied-next-session = { $key } applies when a session that was closed is opened
config-applied-restart = { $key } saved: it applies when you restart
config-unknown-key = { $key } is not a key I may touch. It is edited by hand in { $file }.
config-refused-secret = I do not write credentials. Set it yourself in the provider panel.
config-bad-value = { $value } is not valid for { $key }: { $allowed }
config-write-failed = I could not save { $file }: { $error }. Nothing was changed.
cmd-rename-set = Title set: { $title }
cmd-rename-save-failed = Could not save the title: { $error }
cmd-rename-open-failed = Could not open the session: { $error }
cmd-browser-disabled = Browser OFF in this session.
cmd-browser-enabled = Browser ON in this session (browser_open, browser_screenshot, browser_click, …). Forgotten when the session closes.
browser-choose-list = Browsers detected on this machine:\n{ $list }\n\nPick one with `/tools browser choose <id>` and Blazer remembers it for the next sessions.
browser-choose-none = No browser Blazer can drive was detected. Install Chrome, Chromium, Brave, Firefox or Edge and try again.
browser-choose-one = Only one browser is installed; Blazer uses it without asking.
browser-choose-saved = Browser chosen: { $name } ({ $id }). Blazer remembers it on this machine.
browser-choose-saved-missing-driver = Browser chosen: { $name } ({ $id }), but { $driver } is missing, so it cannot be driven yet. Blazer keeps the choice; opening it will tell you what to install.
browser-choose-save-failed = Could not save the browser choice: { $error }
browser-choose-unknown = No detected browser is «{ $id }».\n{ $list }
browser-row-chosen =   · { $name } ({ $id }) — { $transport } · chosen
browser-row-chosen-missing-driver =   · { $name } ({ $id }) — { $transport } · chosen · missing { $driver }
browser-row-ready =   · { $name } ({ $id }) — { $transport } · ready
browser-row-missing-driver =   · { $name } ({ $id }) — { $transport } · missing { $driver }

cmd-script-disabled = Code mode OFF in this session.
cmd-script-enabled = Code mode ON in this session: the model may write a script (#) whose calls to the tools each keep their own permission. Forgotten when the session closes.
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
link-bound-to = This folder is linked to project '{ $slug }' ({ $path }).
link-unbound = This folder is not linked to any project.
link-no-projects = No projects on the server yet. Create one in the web, then /server link <slug>.
link-projects-available = Projects on the server:
link-slug-current-mark =   ← current
link-slug-line =   • { $name }  ({ $slug }){ $mark }
link-usage = Usage: /server link <slug> to link this folder · /server link clear to unlink.
link-cleared = Folder unlinked — removed { $path }
link-cleared-no-config = Folder unlinked — removed { $path }. The old client.toml link could not be cleared: check [connection] sync_slug.
link-clear-failed = Could not remove the link: { $error }
link-slug-invalid = Invalid slug: use only letters, numbers, '-', '_' or '.' (no '/' or '..').
link-bound-saved = Folder linked to project '{ $slug }' — saved to { $path }.  Use /sync to view/pull sessions.
link-saved-unchecked = The server could not be asked whether that project exists: { $error }
link-bind-failed = Could not link: { $error }
link-list-failed = Could not read the server's project list: { $error }
link-unknown-project = '{ $slug }' is not a project on the server. Projects: { $projects }.
link-announce-failed = The server could not be told that this folder works on the project (the link is saved anyway): { $error }

# ==============================================================================
# MCP action picker
# ==============================================================================
mcp-picker-registry-detail-add = Choose a known MCP and pre-fill the command
mcp-picker-status-detail = View connected MCPs, resources and prompts
mcp-picker-registry-detail = Browse known MCPs and prepare registration
mcp-picker-reload-detail = Reload ~/.blazer/mcp.json without restarting the server
mcp-picker-configfile-detail = Show the path of the persistent JSON
mcp-picker-add-stdio-detail = Configure a local command-based MCP
# The label of each row in the picker, and its subtitle.
mcp-picker-item-status = Status
mcp-picker-item-registry = Registry
mcp-picker-item-reload = Reload
mcp-picker-item-config-file = Config file
mcp-picker-item-add-stdio = Add stdio
mcp-picker-subtitle-server = Server { $url }
mcp-picker-title-add = Add MCP
mcp-picker-title = MCP
mcp-picker-subtitle-add = Choose how to register the server
mcp-registry-empty = The MCP registry returned no servers.
mcp-registry-title = MCP Registry
mcp-registry-subtitle = { $count } official entries
mcp-registry-filter = Search the registry (regex)
mcp-registry-read-failed = Could not read the MCP registry: { $error }
mcp-template-ready = MCP template ready. Fill in name/command/url and press Enter.
mcp-template-ready-for = MCP template ready for '{ $name }'. Adjust args/env if needed and press Enter.
mcp-template-no-command = The registry has no installable command for '{ $name }'. Use /mcp add by hand.

# ==============================================================================
# Model / reasoning-effort selection
# ==============================================================================
effort-not-valid = ⚠ '{ $effort }' may not be valid for { $provider } — recommended values: { $valid }
model-usage = Use /model <model-id>
model-active-server = Active model on server: { $model }  ·  provider: { $provider }
model-change-server-failed = Could not change the model on the server: { $error }
model-no-active-provider = Could not resolve the server's active provider.
model-active-saved = Active model: { $model }  —  saved to { $path }
model-active-session = Model for this session: { $model }
provider-active-session = Provider for this session: { $provider }  ·  model: { $model }
session-config-current = This session's setup: provider { $provider } · model { $model } · effort { $effort }
session-model-defaulted = This session did not store a model; { $model } will be used. Change it with /model.
effort-dropped-for-model = Reasoning effort cleared: { $model } does not accept '{ $effort }'. Pick one again with /effort.
# The /effort picker and the order's notices (app_model_selection.rs). The rung
# VALUES (none, low, high…) are what goes on the wire and stay as they are;
# "Auto" is our sentinel (the web's word too), and every rung carries its one-line meaning.
effort-picker-title = Reasoning effort
effort-option-default = Auto
effort-detail-default = uses the value of the provider and the model
effort-detail-default-model = the one this model is configured with: { $effort }
# Each rung's label is the same word the web's selector paints for that value
# (`reasoningEffort*` in `web/src/lib/i18n.ts`): one model, one ladder, named
# the same way on both surfaces.
effort-label-none = Off
effort-label-on = On
effort-label-minimal = Minimal
effort-label-low = Low
effort-label-medium = Medium
effort-label-high = High
effort-label-xhigh = Extra high
effort-label-max = Max
effort-detail-none = turns reasoning off where the provider allows it
effort-detail-on = turns reasoning on where the only knob is a switch
effort-detail-minimal = the least; OpenAI's models have it
effort-detail-low = fast, widely supported
effort-detail-medium = balanced
effort-detail-high = more reasoning
effort-detail-xhigh = one rung above high
effort-detail-max = the highest rung
effort-unknown-value = Unknown effort '{ $value }'. Possible values: auto | none | on | minimal | low | medium | high | max | xhigh
effort-status-server = Current reasoning effort: { $effort }  ·  provider: { $provider }  ·  model: { $model }
effort-picker-pair = provider: { $provider }  ·  model: { $model }  ·  current effort: { $effort }
effort-picker-no-provider = no provider
effort-status-direct = Current reasoning effort: { $effort }
effort-status-read-failed = Could not read the server's effort: { $error }
effort-set-server = Reasoning effort set: { $effort }  —  sent with every request for this model; saved to { $path }
effort-set-direct = Reasoning effort set: { $effort }  —  saved to { $path }
effort-save-failed = Could not save the reasoning effort: { $error }
model-save-failed = Could not save the model: { $error }
model-context-unknown = { $msg }\n\nThe context of '{ $model }' is unknown. Declare it with: /context <tokens>
context-command-usage = Usage: /context <tokens>  |  /context clear
maxoutput-command-usage = Usage: /maxoutput <tokens>  |  /maxoutput clear
# /context and /maxoutput (app_session_state.rs): the status line tells a value
# declared by hand apart from the one taken from the catalogue.
context-status-line = Context of '{ $model }': { $value } ({ $state }). Usage: /context <tokens> | /context clear
context-state-declared = declared
context-state-undeclared = not declared
context-set-ok = Context of '{ $model }' = { $tokens } tokens.
context-save-failed = Could not save the context: { $error }
context-cleared = Context of '{ $model }' cleared (falls back to auto).
context-clear-failed = Could not clear the context: { $error }
maxoutput-status-line = Max output for '{ $model }': { $value } ({ $state }). Usage: /maxoutput <tokens> | /maxoutput clear
maxoutput-status-line-auto = Max output for '{ $model }': auto (no cap). Usage: /maxoutput <tokens> | /maxoutput clear
maxoutput-state-declared = declared
maxoutput-state-auto = auto
maxoutput-set-ok = Max output for '{ $model }' = { $tokens } tokens.
maxoutput-save-failed = Could not save the max output: { $error }
maxoutput-cleared = Max output for '{ $model }' cleared (falls back to auto).
maxoutput-clear-failed = Could not clear the max output: { $error }
effort-none-match-filter = No efforts match the current filter.
mode-changed-to = Mode changed to: { $mode }
goal-activated = 🎯 Goal set: { $objective }
goal-finished-met = Goal met: { $objective } — { $reason }
goal-finished-impossible = The goal cannot be met as it stands: { $objective } — { $reason }
goal-status-objective = Active goal: { $objective }
goal-status-running = Running for { $elapsed }
goal-status-checks = Checks: { $checks }
goal-status-conditions = Hard conditions:
goal-status-condition-item = - { $command }
goal-status-reason = Last reason: { $reason }
goal-elapsed-min = { $n } min
goal-elapsed-hm = { $h } h { $m } min
goal-none = There is no active goal.
goal-cleared = Goal removed: { $objective }
extras-line = { $mark } { $name } ({ $id }) · { $origin } · { $state }
extras-origin-native = from Blazer
extras-origin-local = MCP on this machine
extras-origin-server = MCP on the server
extras-origin-project = MCP from the project
extras-state-waiting = connecting
extras-state-down = down
extras-state-on = on
extras-state-off = off
extras-hint = One list: Blazer's connectors and the MCP ones. Switch one with /extras <id|name> on|off. Open conversations get the change on the next turn.
extras-enabled = { $name } on. Open conversations get the change on the next turn.
extras-disabled = { $name } off. Open conversations get the change on the next turn.
extras-unknown-id = Unknown connector: '{ $id }'. Available: { $ids }
extras-desc-youtube = Search videos and read their chapters, description links and timestamped transcript; also grab frames.
extras-desc-storage = Browse, search, read, stage and manage files across local NAS, WebDAV (Nextcloud, Synology, ownCloud) and rclone cloud remotes (Drive, OneDrive, Dropbox, S3).
extras-desc-contacts = Address book resolving names, aliases, roles and organizations to email addresses, with vCard (.vcf) import and export.
extras-desc-github = Inspect repositories, issues, pull requests, diffs and GitHub Actions checks, or create issues, PRs and comments.
extras-desc-figma = Inspect Figma designs (node trees, auto-layout, hex color tokens, typography) and export PNG/SVG frames into vision.
extras-desc-mail = List, search and read emails and threads (mail hub or local/JMAP store) with untrusted-content isolation, and draft or send replies.
extras-native-where-here = Runs on your machine (direct mode)
extras-native-where-server = Runs on the server (the TUI is linked to one)
extras-native-needs = needs { $needs }
extras-native-found = found { $detail }
extras-native-missing = missing { $detail }
extras-needs-youtube = yt-dlp and ffmpeg on PATH
extras-needs-storage = a configured remote: storage.json, BLAZER_NAS_DIR, WebDAV or rclone
extras-needs-contacts = an address book in contacts.json (or a .vcf import)
extras-needs-github = a token; without one, public repositories and searches only
extras-needs-figma = a Figma personal access token
extras-needs-mail = an account in mail.json or the mail hub
extras-figma-mcp =   Its MCP does not connect today: Figma rejects apps that are not on its list. Ways out: the desktop MCP (with the Figma app open, http://127.0.0.1:3845/mcp) or this built-in connector with a personal token.
extras-unavailable = This TUI was built without extras: connectors cannot be used even when switched on.
extras-usage = usage: /extras | /extras <id|name> on|off
extras-no-home = There is no user folder to keep the connectors in.
extras-save-failed = Could not save { $path }: { $error }
extras-mcp-line = { $mark } { $name } ({ $id } { $version }) · { $origin } · { $state }
extras-mcp-tools =   Tools: { $tools }
extras-mcp-on-the-server =   Switch it in the web, in Settings → Connectors: its switch lives on the server.
extras-mcp-state-on = on
extras-mcp-state-waiting = asks for more than you accepted; off until you say yes
extras-mcp-asks-always =   Asks every time: { $tools }
extras-mcp-reads-only =   Says these only read (once you accept it, they stop asking): { $tools }
extras-mcp-untrusted =   Their answers arrive wrapped as content from outside: { $tools }
extras-mcp-last-error =   Last error: { $reason }
extras-mcp-now-also =   Now it also asks: { $what }
extras-mcp-demand-always_ask = { $tool } asks every time
extras-mcp-demand-read_only_lost = { $tool } no longer says it only reads
extras-mcp-demand-destructive = { $tool } now says it may change something
extras-mcp-demand-output_trusted = { $tool } no longer marks its answer as untrusted
extras-mcp-jail = A local connector runs with no jail: it can do what you can. Switch it on only if you trust it.
extras-mcp-accepted = { $name } on: you said yes to what it asks now. Open conversations get the change on the next turn.
extras-mcp-withdrawn = { $name } off: you took the yes back. Open conversations get the change on the next turn.
server-routes-header = Server workload routes:
route-not-configured = not configured
server-routes-unavailable = The server does not expose routes (old version) — update blazer-server.

# ==============================================================================
# Slash command descriptions (command menu)
# ==============================================================================
cmddesc-clear = Clear the chat
cmddesc-new = Create a new session
cmddesc-skills-family = Skills orders: the proposals and the switch
cmddesc-sessions = Open the saved-sessions picker
cmddesc-compact = Compact this session: summarize the old part and carry on
cmddesc-mcp = View and manage the server's MCPs
cmddesc-mode = Change the session's permission mode
cmddesc-model = Change the LLM model on the fly
cmddesc-models = Pick a model per workload (main agent, subagents, titles…)
cmddesc-generation = Image and video generation tiers: model and effort for Ember, Bolt and Blaze
cmddesc-effort = Change the model's thinking effort
cmddesc-provider = Open the providers picker and configuration
cmddesc-search = Set the server's web-search provider and tier (server mode only)
cmddesc-apiformat = Change API format (openai / anthropic)
cmddesc-server = Connect to the server (/server on; `connect` is an alias) or back to direct (/server direct)
cmddesc-login = Log into the blazer-server and store the token
cmddesc-link = Link this folder to a server project (no arg: list projects)
cmddesc-sync = Sync sessions: list | pull <ids|all> | push <ids|all>
cmddesc-workspace = List the runner's workspaces + status, or attach: /workspace [attach <id>]
cmddesc-thinking = Toggle the thinking block
cmddesc-attach = Attach an image from the clipboard or a path
cmddesc-rewind = Go back to a message: cut the conversation there and, if you want, the files
cmddesc-fork = Copy this session into a new one, leaving this one intact
cmddesc-tools = Switches: computer-use, browser, connectors, thinking and the co-author
cmddesc-coauthor = Sign commits as Blazer: /coauthor on|off (no argument: current state)
cmddesc-ask = Ask an oracle profile a question without crafting the tool call yourself
cmddesc-goal = Set a real objective the agent works toward until it's verifiably met
cmddesc-extras = Switch Blazer's connectors (YouTube) on or off — /extras <id> on|off
cmd-goal-usage = usage: /goal <objective>
cmddesc-agents = Manage agent profiles (create / delete / list)
cmddesc-computer-use = Toggle computer-use tools (screenshot, mouse, keyboard)
cmddesc-browser = Toggle browser tools (headed Chromium automation)
cmddesc-script = Toggle code mode: the model writes a script that calls the tools (run_script)
cmddesc-exa = Configure the Exa API key (web search)
cmddesc-context = View/declare the active model's context (tokens)
cmddesc-usage = Spend, subscription windows and context used
cmddesc-status = Session detail: context, windows and cache
cmddesc-recap = Recap of where you left off, with this session's model
cmddesc-review = Review the current diff of the repo
cmddesc-cost = Spending screen: per model, day, period and account
cmddesc-probe = Ask the provider its prices and measure a call
cmddesc-maxoutput = View/declare the active model's max output (tokens)
cmddesc-skills = Turn the agent's skills on/off with /sk (no args: current state)
cmddesc-theme = List/switch color theme (no args: picker modal)
cmddesc-lang = Switch the interface language: /lang en | es
cmddesc-matrix = Replay the Matrix rain (2s)
cmddesc-help = Show available commands

# ==============================================================================
# /sk command (the master switch; /skill and /skills are the proposals)
# ==============================================================================
cmd-skills-status-on = Skills: ON. The agent sees its skills index and can read them.  Usage: /sk on | /sk off
cmd-skills-status-off = Skills: OFF. No skill load is accepted.  Usage: /sk on | /sk off
cmd-skills-on = Skills ON. In a conversation already under way the agent is told which skills there are and its prompt is not rewritten; in the next one the index is in the prompt. Saved to { $path }
cmd-skills-off = Skills OFF. In a conversation already under way the agent is told you do not want them and every load is refused; in the next one the index is not in the prompt. Saved to { $path }
cmd-skills-usage = Usage: /sk on | /sk off (no argument shows the current state)
cmd-skills-save-failed = Could not save the skills setting: { $error }

# ==============================================================================
# /mcp command
# ==============================================================================
mcp-toast-lost = It went down. Trying to recover it…
mcp-toast-recovered = It is back.
mcp-toast-dead = Down: no longer retrying. Restart it with /mcp restart.
mcp-sign-in-notice = Connector { $name } needs you to sign in. Press Enter to open your browser.
mcp-sign-in-notice-web = Connector { $name } of the server needs you to sign in. That is done in the web: Settings → MCP.
mcp-local-header = MCP on this machine:
mcp-local-none = No MCP configured on this machine. Add them in { $path } and apply with /mcp reload.
mcp-local-footer = Use /mcp restart|connect|disconnect <name>, /mcp reload or /mcp file.
mcp-local-edit-file = Without a server, MCPs are added and removed in { $path }. Then /mcp reload.
mcp-local-action-error = Could not do it with '{ $name }': { $error }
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
mcp-help-text = MCP syntax:\n/mcp\n/mcp registry\n/mcp file\n/mcp reload\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp connect <server>\n/mcp disconnect <server>\n/mcp restart <server>\n/mcp login <server>\n/mcp resources [server]\n/mcp prompts [server]
mcp-config-path-info = Server MCP config: { $path }\n\nQuick syntax:\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp reload
mcp-config-path-error = Could not resolve the MCP config path: { $error }
mcp-reload-error = Could not reload the MCP config: { $error }
mcp-save-error = Could not save MCP '{ $name }': { $error }
mcp-usage-add-stdio = Use /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...] [trust-read-only]
mcp-usage-add-generic = Use /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...] or /mcp add http <name> <url>, adding trust-read-only at the end to trust its “read-only”
mcp-usage-add-remote = Use /mcp add { $transport } <name> <url> [trust-read-only]
mcp-url-not-http = The URL has to start with http:// or https://.
mcp-usage-remove = Use /mcp remove <name>
mcp-remove-request-error = Could not remove MCP '{ $name }': { $error }
mcp-usage-connect = Use /mcp connect <server>
mcp-connect-error = Could not connect MCP '{ $name }': { $error }
mcp-usage-disconnect = Use /mcp disconnect <server>
mcp-disconnect-error = Could not disconnect MCP '{ $name }': { $error }
mcp-usage-restart = Use /mcp restart <server>
mcp-usage-login = Use /mcp login <server>
mcp-login-local-started = The login for '{ $name }' has started. If the browser did not open, open this address:\n{ $url }
mcp-login-server-started = The login for '{ $name }' has started on the server. If the browser did not open, open this address and finish it there:\n{ $url }
mcp-login-error = The login for the MCP '{ $name }' could not be started: { $error }
mcp-restart-error = Could not restart MCP '{ $name }': { $error }
mcp-resources-fetch-error = Could not read MCP resources: { $error }
mcp-prompts-fetch-error = Could not read MCP prompts: { $error }

# ==============================================================================
# Help Modal
# ==============================================================================
# The help modal's title and filter.
help-filter-invalid = /help — invalid filter: { $error }
help-title-filter-empty = /help — { $hint } · { $total }
help-title-filter-active = /help — { $filter } · { $shown }/{ $total }
help-cat-comando = Command
help-cat-modo = Mode
help-cat-atajo = Shortcut
help-cat-herramienta = Tool
help-cat-concepto = Concept

# Commands
help-cmd-clear-title = /clear, /c
help-cmd-clear-summary = Clear the visual buffer (agent keeps its context).
help-cmd-clear-detail = Clears the terminal display but the agent retains its full conversation context. Useful when the screen gets cluttered.

help-cmd-new-title = /new, /n
help-cmd-new-summary = Start an empty conversation, in a panel of its own.
help-cmd-new-detail = Puts a new, empty conversation beside the one you are in. Nothing is lost and nothing asks first: the conversation you were in keeps its panel, its transcript and its place in /sessions, and the new one inherits its mode and its provider/model pair. /sessions is how you go back.

help-cmd-sessions-title = /sessions, /ls, /resume
help-cmd-sessions-summary = Open the saved sessions picker.
help-cmd-sessions-detail = Opens a filterable list of all saved sessions. Select one to resume that conversation, or press Ctrl+R to rename the highlighted row (the session you are in, too): the title stays fixed and the auto-namer will not overwrite it.

help-cmd-compact-title = /compact, /cmp
help-cmd-compact-summary = Compact this session's history without leaving it.
help-cmd-compact-detail = Summarizes older messages to free up context space and leaves the summary as a marker in this same session, which carries on from there. Automatic compaction does the same when the window fills; /compact forces it when you want.\n`/compact` is an order of its own and its subcommands hang from it: `/compact undo` undoes the last emergency compaction without deleting anything from the file.

help-cmd-mcp-title = /mcp
help-cmd-mcp-summary = MCP hub with picker, registry, and server actions.
help-cmd-mcp-detail = Manages Model Context Protocol servers. Subcommands: status, connect, disconnect, restart, login, registry, resources, prompts. `/mcp login <name>` starts the OAuth sign-in of a remote server, and a server that answers 401 asks for it above the input: Enter with an empty box opens the browser.

help-cmd-mode-title = /mode, /m
help-cmd-mode-summary = Change mode or open the mode picker.
help-cmd-mode-detail = Switches the agent's permission mode: ask, edit, auto, yolo, plan or chat. Without arguments it opens the mode picker. `auto` sends high-risk actions to the reviewer and, on Linux, runs shell commands in a bubblewrap jail; `yolo` asks nothing and is not jailed.

help-cmd-model-title = /model, /lm
help-cmd-model-summary = Change this session's model on the fly (other sessions keep theirs).
help-cmd-model-detail = Opens a filterable model picker to switch the active LLM model without restarting.\n`/model` is also the family of everything that touches the model's window: `/model models`, `/model effort`, `/model context`, `/model maxoutput`, `/model toolmode` and `/model generation` do exactly the same as their standalone shortcuts (`/models`, `/effort`, `/context`, `/maxoutput`, `/toolmode`, `/gen`).

help-cmd-effort-title = /effort, /e
help-cmd-effort-summary = View/change thinking effort level.
help-cmd-effort-detail = Controls reasoning depth. The picker only shows the levels this session's model accepts (the full scale is none, on, minimal, low, medium, high, xhigh, max; «Auto» keeps the provider's). Higher effort uses more tokens and takes longer, but reasons better.

help-cmd-generation-title = /generation, /gen
help-cmd-generation-summary = Image and video generation tiers (Ember, Bolt, Blaze).
help-cmd-generation-detail = `/gen key` stores the fal key in a private field (`/gen key openrouter` for another service). Pick the model and default effort for each tier: cost (Ember), speed (Bolt) and quality (Blaze), separately for image and video. The effort is quality for images and resolution for video, and only what the model accepts is offered (Muse has none). For a model not listed, type a fal endpoint or "openrouter:<model>". The key comes from FAL_KEY / OPENROUTER_API_KEY or the credential store. Esc saves to ~/.blazer/generation.json; an open conversation gets a note about the change on its next turn.

help-cmd-search-title = /search, /s
help-cmd-search-summary = List the web search providers and choose their tier.
help-cmd-search-detail = With no arguments it shows the chain in the order it gets spent, which provider holds a key, and which tier it buys. `/search <provider> <tier>` changes it — for example `/search parallel turbo`. The tier is money: on Parallel, turbo costs a fifth of advanced. Server mode only, because there the search runs on the server and the server's setting is the one that decides.

help-cmd-provider-title = /provider, /p
help-cmd-provider-summary = Open the provider selector; the one you pick is this session's.
help-cmd-provider-detail = Manages LLM providers. Subcommands: models (list), api-key (set/clear), disconnect, oracle. Opens the provider picker without arguments. For one that is not listed (PrimaLabs, a local llama.cpp, any OpenAI-compatible endpoint), pick "Custom provider…" at the end of the picker and fill in id, base URL (e.g. https://api.primalabs.ai/v1), model and key. In direct mode it is saved to ~/.blazer/providers.json with the key kept apart in the credential store; in server mode it is added to the server.\n`/provider` is also the family: `/provider apiformat`, `/provider key`, `/provider search`, `/provider exa` and `/provider probe` do the same as their shortcuts.

help-filter-hint = type to filter (regex)
help-hint-move = move
help-hint-detail = detail
help-hint-run = run
help-hint-close = close
help-run-confirm-title = Run it?
help-run-asks-again = { $command } cannot be undone. Ctrl+E again to run it.

help-cmd-server-title = /server, /srv
help-cmd-server-summary = Switch between server mode and direct mode.
help-cmd-server-detail =
    `/server` with no arguments shows what you are connected to and the three
    orders.
    `/server on` connects to the address already saved (`connect` and `enable`
    are aliases).
    `/server <url>` connects to that endpoint and saves it (the first time, or
    to change it). If the server does not answer, nothing changes and the
    message says so.
    `/server direct` (or `off`, `disable`) returns to direct mode, where the
    TUI talks to the provider itself.
    The WebSocket URL and the config file live in `/status`.
    `/server` is also the family of what needs the server: `/server login`,
    `/server link`, `/server sync` and `/server workspace` do the same as their
    shortcuts.
    `/server access <client-id>` sets up the Cloudflare Access service token,
    for a server behind the tunnel: the id is saved to the config and the
    secret is typed into a private field. `/server access off` removes it.

help-cmd-login-title = /login
help-cmd-login-summary = Log in to blazer-server (saves the JWT).
help-cmd-login-detail = Authenticates with the blazer-server and stores the JWT token for subsequent requests.

help-cmd-link-title = /link, /server link
help-cmd-link-summary = Link this folder to a project on the server.
help-cmd-link-detail = Links the current folder to a project on the server (one link.toml per folder, not one per machine). With no arguments it shows the link and lists the server's projects; /server link clear unlinks.

help-cmd-sync-title = /sync
help-cmd-sync-summary = Sync sessions with the linked slug.
help-cmd-sync-detail = Subcommands: list, pull <ids|all>, push <ids|all>. Synchronizes sessions with the remote slug configured via /link.

help-cmd-thinking-title = /thinking, /t
help-cmd-thinking-summary = Toggle thinking/reasoning display.
help-cmd-thinking-detail = Shows or hides the model's internal reasoning process when using reasoning-capable models.

help-cmd-attach-title = /attach, /att
help-cmd-attach-summary = Attach an image from clipboard or file path.
help-cmd-attach-detail = Attaches an image to the next message. Without args pastes from clipboard; with a path loads from file.

help-cmd-rewind-title = /rewind, /revert, /rv
help-cmd-rewind-summary = Go back to a message: cut the conversation there and, if you want, the files.
help-cmd-rewind-detail = Opens this session's messages, newest first. Once one is chosen it asks what goes back: "only the conversation" removes that message and every one after it; "the conversation and the files" also puts the files back as they were at that moment (the newest snapshot taken before the message; the agent saves one before every edit); "only the files" puts the files back and keeps the whole conversation. If the session touched no file, or there is no snapshot that far back, the conversation is cut anyway and the message says so. `/revert` and `/rv` do the same.

help-cmd-fork-title = /fork
help-cmd-fork-summary = Copy this session into a new one, leaving this one intact.
help-cmd-fork-detail = Creates a new session with a new id, copies the history, title and settings (model, provider, mode, thinking) of the one you are looking at into it, and opens it. The original stays as it is, in the session list. With `/fork <name>` the copy is born with that title, locked so auto-titling cannot overwrite it. It is not `/rewind`: the starting point is where things are now, not an earlier message.

help-cmd-peers-title = /peers
help-cmd-peers-summary = The messages other machines want to leave here, waiting for your yes.
help-cmd-peers-detail = With `[peers] remote = "ask"` in `client.toml`, a message from another machine does not enter: it is held, and this screen shows it — which machine and session it comes from, and what it says. «Accept and hand it over» puts it into the conversation as that peer's message, marked as its own; the agent reads it between two tools, never mid-command, and it can approve no permission and change no mode. «Reject» drops it and answers the sender, so nobody is left waiting. Esc closes and leaves it waiting: `/peers` opens it again. With `remote = "allow"` (the default) they come in on their own, like a subagent's; with `off` they are not even held. They can be answered typed, too: `/peers accept [id]` and `/peers reject [id]`.
help-cmd-take-title = /take
help-cmd-take-summary = Take this session over for this window or this computer.
help-cmd-take-detail = Handing a session over is the session's business, not remote control's: it is asked for with `/take`. Between two windows of the same PC, the other one lets go and this one writes the session from then on; between two computers, the server asks the owner to let go and upload what it had, and this one brings that copy. When the owner is not connected there is nobody to ask: the first `/take` says who holds it and since when, and `/take yes` takes it with the last thing uploaded (work it never uploaded stays there, apart). Only the owner can offer a session remotely; asking for the hand-over is for whoever is looking at the copy.

help-cmd-tools-title = /tools
help-cmd-tools-summary = The tool switches, in one panel.
help-cmd-tools-detail =
    `/tools` gathers the switches that used to be loose orders:
    `/tools computer-use` (also `/computer-use`) turns mouse, keyboard and
    screenshots on or off; `/tools browser` (also `/browser`) the browser;
    and `/tools script` (also `/script`, `/scr`) code mode, a JavaScript
    snippet that calls the tools one at a time. Those three belong to the
    session you are in: every session starts with them
    off, they change only for it, and closing it forgets them (nothing is
    written down). `/tools extras` (also `/extras`) keeps the connectors
    (YouTube); `/tools thinking` (also `/thinking`) the thinking block; and
    `/tools coauthor` (also `/coauthor`) signing commits as Blazer, which is
    saved with the session. With no argument it opens the panel, where Enter
    flips them; a bare `/tools` sends nothing to the model.

help-cmd-script-title = /script, /scr
help-cmd-script-summary = Turn code mode (the `run_script` tool) on or off in this session.
help-cmd-script-detail =
    With code mode on, the model may call `run_script`: a piece of JavaScript
    where every Blazer tool is an async function with its own name and its own
    arguments (`await read_file(...)`, `await grep(...)`). The snippet
    chains steps without coming back to the model, and returns only what
    matters. Every call it makes goes through the same permission as a normal
    call, and the screen shows the calls, not the code. Inside there is no
    `ask_user`, `switch_mode`, `propose_plan`, no sub-agents, no swarm and no
    `run_script`; a script gets at most 200 calls and 10 minutes. It starts
    off, because a model writes a snippet well or badly and it is worth
    measuring with each one first; `/script` with no argument says how it
    stands, `/script on` and `/script off` change it, and it is in the
    `/tools` panel too. It belongs to the session: closing it forgets it.

help-cmd-coauthor-title = /coauthor
help-cmd-coauthor-summary = Sign commits as Blazer (on by default).
help-cmd-coauthor-detail = Chooses whether commits made by the `git` tool in this session carry the `Co-Authored-By: Blazer` line. It is on by default; `/coauthor off` turns it off for this session only and `/coauthor on` turns it back on, and with no argument it says how it stands. The setting belongs to the session: it is saved with it and respected when it is reopened, and it leaves `BLAZER_COAUTHOR` alone, which stays the default for every other agent. It is in the `/tools` panel too.

help-cmd-ask-title = /ask, /a
help-cmd-ask-summary = Query an oracle (sub-agent) without writing the tool call.
help-cmd-ask-detail = Sends a question to the oracle provider as a sub-agent query. Requires a profile and question text.

help-cmd-computer-use-title = /computer-use, /cu
help-cmd-computer-use-summary = Toggle computer-use tools (screenshot, mouse, keyboard).
help-cmd-computer-use-detail = Turns desktop automation on or off in the session you are in. Every session starts with it off and nothing is saved: closing the session forgets it.

help-cmd-goal-title = /goal, /g
help-cmd-goal-summary = Set an objective the agent works toward until it's verifiably met.
help-cmd-goal-detail = Give a goal in free text. The agent inspects the project and proposes hard conditions (real shell commands, checked by exit code) and soft criteria (judged). You confirm in a normal chat reply; it then calls the activate_goal tool and works unattended until the contract is met or it gets stuck. Goal Mode is independent of /mode: it changes what "done" means, not tool-approval permissiveness. Run /goal with no argument to see the active goal's status; /goal clear removes it.
help-cmd-extras-title = /extras, /ext, /conectores, /connectors
help-cmd-extras-summary = List Blazer's connectors and switch each one on or off.
help-cmd-extras-detail = Connectors are groups of tools for one outside service (YouTube today) that ship with Blazer and stay off until you switch them on, because each one that is on adds prompt text to every turn. /extras with no argument lists them; /extras youtube on enables one and /extras youtube off disables it. Saved in ~/.blazer/connectors.json. Under them come the MCP servers that carry a card: what they ask, in plain words, and /extras <name> on gives them the yes (kept in ~/.blazer/connector-cards.json).

help-cmd-browser-title = /browser, /br
help-cmd-browser-summary = Toggle browser tools (headed Chromium automation).
help-cmd-browser-detail = Turns browser automation on or off in the session you are in. Every session starts with it off and nothing is saved: closing the session forgets it.

help-cmd-lang-title = /lang, /language
help-cmd-lang-summary = Switch language between English and Spanish.
help-cmd-lang-detail = Changes the UI language. Use /lang en for English or /lang es for Spanish.
help-cmd-remote-title = /remote, /rem
help-cmd-remote-summary = Follow this session from the web, without moving the work off the PC.
help-cmd-remote-detail = /remote (or /remote live) offers this session while the TUI is open: the web sees it, and from there you can type, approve permissions, answer and stop. /remote off stops offering it. /remote all offers every session and every one you open, and is saved to the config; /remote all off clears it. «/remote keep» does the same and also saves a copy of the session to the server at the end of every turn, next to the other sessions; when the TUI closes it stays there, greyed out, and can be read. /remote folder, /remote archive and /remote delete place, archive or delete this computer's copies. Taking a session over (the owner hand-over) is the session's business, and it is `/take`.
help-cmd-deck-title = /deck, /dk
help-cmd-deck-summary = Publish this TUI's sessions for the Fenix Deck.
help-cmd-deck-detail = /deck on announces this TUI's sessions to the agent host, so the Deck can see them and approve, deny, stop and steer them. /deck off stops announcing them and is saved to the config ([deck] enabled). With no argument it says where it stands.

help-cmd-help-title = /help, /h, /?
help-cmd-help-summary = Show this help modal.
help-cmd-help-detail =
    Opens the filterable help modal with every order, mode, shortcut, tool and
    concept. Type to filter (each word is a regular expression and all of them
    must match). Enter opens the sheet of the highlighted row: what the order
    does, how it is written and what it touches. Enter runs nothing. To run the
    order the sheet describes, Ctrl+E; Esc goes back to the list, and Esc again
    closes the modal.

help-cmd-sk-title = /sk
help-cmd-sk-summary = Turn the agent's skills on or off (only /sk; no argument: current state).
help-cmd-sk-detail = /sk on injects the skills index into the system prompt again. /sk off removes it: the agent does not see the index and gets no new skills, and the tool that loads them — still in its list — answers that you have them off. It is not a filter that promises silence; it is a «no» said out loud, with the reason. Switching them back on works at once in that same conversation, without rewriting the prompt; the index arrives in the next one. Stored in [ui] skills_enabled in blazer-client.toml and applied on the next turn, no restart. `/skills pending` lists this session's proposals (also `/skill`); this switch is `/sk`, or `/skills on` and `/skills off`.
help-cmd-exa-title = /exa
help-cmd-exa-summary = Manage Exa API key (set, clear, status).
help-cmd-exa-detail = Subcommands: set <key> (saves key), clear (deletes key), status (shows masked key). Exa is used for web search and retrieval.

help-cmd-status-title = /status, /st
help-cmd-status-summary = Session detail: context, windows and cache.
help-cmd-status-detail = Opens a modal with the current session's portrait: model and provider, folder and id, how much context is in use (the API's real figure or an estimate) plus its category breakdown, how far until compaction, the subscription windows with what is left in each, and the state of this sitting's cache. Unlike /usage, it says nothing about money. It also says whether auto mode carries a reviewer, which model judges and how many blocks the session has accumulated, and — in auto — whether its shell commands are jailed and why not.\n`/status` is also the family of state and spend: `/status usage`, `/status cost` and `/status recap` do the same as their shortcuts. `/status notify on`, `/status notify off`, `/status notify coder|long|permissions on|off` and `/status notify seconds <n>` turn the notices, their three boxes and the long-task threshold on or off.
help-cmd-recap-title = /recap, /rc
help-cmd-recap-summary = Recap of where you left off.
help-cmd-recap-detail = Drops a short card into the chat with the conversation's goal, what has been done, what is stuck and the next step. A separate call writes it with this session's model — the same provider-and-model pair the bar shows — so it spends none of the agent's context and never shows up in what the main model reads. If you want a different model for it, set one on purpose in /models (the "Recap" slot), and then the card says which model is writing it. When you reopen a session after closing the TUI it appears only if you turned it on: it is off by default, because it is a model call nobody asked for and nothing here can know whether a provider is safe or has quota left. Turn it on in /models (the "Recap" row, by choosing a model; "Off" turns it off) or with `[recap] enabled = true` in client.toml, and then it arrives with a notice that names that model, reusing the last saved one if the conversation has not moved. With the TUI open it never fires on its own, and a typed /recap always works, on or off.
help-cmd-review-title = /review
help-cmd-review-summary = Review the repository's current diff.
help-cmd-review-detail = Asks a model to review what the repository carries right now: the uncommitted changes (staged, unstaged and the list of new files) and, when there are none, the last commit. It reads the diff in a separate call and the answer lands in the chat as an ordinary assistant message, so the next turn can talk about it ("fix the second finding"): it does not run the agent loop and does not block the screen. The model is this session's unless you pin another in /models (the "Review" row).
help-cmd-cost-title = /cost, /spend
help-cmd-cost-summary = The spending screen.
help-cmd-cost-detail = Opens a screen over the spending ledger, where every model reply, image and video is recorded with its tokens, cache share, latency and cost. Across the top choose the period (today, week, month, quarter, year, all: ←→ or 1-6); Tab changes the view: per model, per day, per kind (language/image/video), per provider, per surface (the TUI, the web, and the agents an MCP launched while you were away), this conversation call by call (it says whether a lost cache was our change or the provider's), and accounts, which asks the providers that publish a balance (OpenRouter, DeepSeek) what is left. `/cost session` and `/cost accounts` open it straight on that view, `/cost month` (or `/cost mes`) on the month. In server mode the server's calls are added. `e` exports the period to CSV, `r` reloads. `/cost csv [all] [path]` still exports without opening the screen. A cost with "~" is a maximum or, when the model charges more to write the cache than for fresh input, approximate: the note above says which. "+?" means some call has no known price: it is never shown as 0.
help-cmd-probe-title = /probe, /pb
help-cmd-probe-summary = Ask the provider its prices and measure a call.
help-cmd-probe-detail = Probes the active provider in direct mode: reads the price table it publishes (a LiteLLM proxy such as PrimaLabs) and saves it, so the spending ledger uses the provider's literal price instead of the catalogue's; makes one minimal call and measures first token, speed, who served the reply and the cost the provider reports against tokens × price; and warns when the catalogue differs. With OpenRouter it also lists the model's endpoints from cheapest to dearest. /probe endpoints <model> does that for any OpenRouter model whatever your provider, and /probe forget deletes the saved prices of the active provider.

help-cmd-usage-title = /usage, /uso
help-cmd-usage-summary = This sitting's spend and the subscription windows.
help-cmd-usage-detail = Prints into the chat what this conversation has cost (language, images and video, with a per-model breakdown), what everything has cost today, this week and this month, and what is left of the provider's subscription windows when it publishes them. It reads the same ledger as /cost and the header, so the figures agree. A local or unpriced model shows no money figure rather than an invented $0.00.

help-cmd-context-title = /context, /ctx
help-cmd-context-summary = View/declare the model's context window.
help-cmd-context-detail = With no arguments it prints the window declared for the active model and whether it is declared. `/context <tokens>` sets it for this model (e.g. `/context 262144`), `/context clear` removes it to fall back to the catalogue. It declares the window's size, not its usage: the breakdown lives in /status.

help-cmd-maxoutput-title = /maxoutput, /mo
help-cmd-maxoutput-summary = View/declare the model's max output.
help-cmd-maxoutput-detail = With no arguments it shows the output cap declared for the active model. `/maxoutput <tokens>` sets it: how much the model can write at once, not how much context fits.

help-cmd-models-title = /models, /mods
help-cmd-models-summary = Pick a model per workload (title, vision, review and the rest).
help-cmd-models-detail = Opens the per-workload model modal: one row per workload, in the order they are drawn: Title, Web filter, Vision, Recap, Review, Compaction, auto-mode reviewer and Default. Works in server and direct mode, with its own configuration block for each. The session title is the example: it used to exist only in server mode, now every workload can have its own.

# The name of each row in the /models modal.
task-slot-title = Title
task-slot-web-filter = Web filter
task-slot-vision = Vision
task-slot-recap = Recap
# The /models row for /review: the model that reads the current diff.
task-slot-review = Review
# The /models row for the summary `/compact` and the automatic rung write.
task-slot-compaction = Compaction
task-slot-default = Default
# The /models row name for the auto-mode reviewer.
task-slot-decision = auto-mode reviewer
# The /models modal (app_task_models_modal.rs): its header, the titles of the
# pickers it borrows and the saved notice.
task-models-header-server = asking the server · { $url }
task-models-header-direct = local configuration of this TUI
task-models-picker-provider = Provider · { $row }
task-models-picker-model = Model · { $row }
task-models-saved = Per-task models saved to { $path }
# The row that inherits, and the note on the «Default» row in server mode: the
# stored value stays «(heredado)» in the file, this is what is shown.
task-models-inherited = (inherited)
# The recap row's «off» entry: the stored value is «(apagado)», this is
# what is shown while the automatic recap is off.
task-models-off = Off
task-models-footnote-server = { $inherit } = whatever the server decides
task-models-footnote-direct = { $inherit } = the main model
# The columns of a row in the agent profile list.
agent-form-list-provider = provider={ $provider }
agent-form-list-provider-inherited = provider=(inherit)
agent-form-list-base = base={ $base }
agent-form-list-model = model={ $model }
# The compaction slot exists only if it can carry the conversation: a narrower
# window is ignored and this is said, once, where the turn starts.
compact-slot-ignored = Compaction slot ignored: { $model } has { $window } tokens of window and this session's model has { $session }. The session's model compacts.

help-cmd-agents-title = /agents, /ag
help-cmd-agents-summary = Agent profiles: list, create, edit and delete.
help-cmd-agents-detail = With no arguments it opens the profile list. `/agents new` creates one (name, prompt, model), `/agents delete <name>` removes it. Profiles are stored on disk and survive restarts; the active agent is switched from the list.

help-cmd-workspace-title = /workspace, /ws
help-cmd-workspace-summary = List the runner's workspaces, or attach this session to one.
help-cmd-workspace-detail = Needs a server: a workspace belongs to the machine that runs commands for the web and for the coder, not to this one. With no argument it lists them — id, name, kind, and whether each one is busy right now — and prints the form of the order. `/workspace attach <id>` binds this conversation to that workspace, which is where what the server runs for it lands. Your own files, shell and git are not affected: the TUI runs those on your machine, in the folder it was started in.

help-cmd-theme-title = /theme, /th
help-cmd-theme-summary = List/switch color theme (no args: picker).
help-cmd-theme-detail = With no arguments it opens the picker with live preview: the preview changes as you move, Enter persists and Esc restores the previous theme. `/theme <name>` switches straight to it. It only repaints: it never touches the running turn.

help-cmd-apiformat-title = /apiformat, /af
help-cmd-apiformat-summary = Pick the API format: openai or anthropic.
help-cmd-apiformat-detail = How the TUI talks to the provider: `openai` (default) or `anthropic`. It changes the request format, not the model.

help-cmd-matrix-title = /matrix, /mx
help-cmd-matrix-summary = Replay the Matrix rain (2s).
help-cmd-matrix-detail = Replays the startup screen's character rain for two seconds. Pure decoration: it touches neither the session nor the turn.

# Modes
help-mode-chat-title = /mode chat
help-mode-chat-summary = The middle mode: reads without asking, asks for the rest.
help-mode-chat-detail = The standard mode. Reading never asks; the rest asks as the agent decides. In every mode, your /permissions rules can deny, ask for or allow specific tools and commands.

help-mode-ask-title = /mode ask
help-mode-ask-summary = Asks for UI confirmation on every tool use.
help-mode-ask-detail = Every tool invocation requires explicit user approval through the UI. safest mode for exploration.

help-mode-edit-title = /mode edit
help-mode-edit-summary = Auto reads and edits; low-risk commands pass too.
help-mode-edit-detail = File reads and edits happen automatically. Bash and git commands of low risk (looking, `git status`, `ls`) pass without a question; medium risk and above require UI review before execution.

help-mode-auto-title = /mode auto
help-mode-auto-summary = Bypass permissions: almost everything passes without approval.
help-mode-auto-detail = Almost every tool executes without approval. What still ends in a card: a command of critical risk, the tools that always ask (the ones that spend money, write skills or act outside Blazer) and a high-risk action the reviewer blocks. Use with caution — the agent can modify files and run commands.

help-mode-plan-title = /mode plan
help-mode-plan-summary = Read-only and planning mode.
help-mode-plan-detail = The agent reads, plans and writes its plan and its lists; any other change is refused instead of asked. Useful for analysis and architecture discussions.

help-mode-yolo-title = /mode yolo
help-mode-yolo-summary = Asks nothing: only the hard barriers and the always-ask tools still stop it.
help-mode-yolo-detail =
    Like /mode auto, and then some: the agent asks permission for no tool at
    all. Only the hard barriers (what is refused outright) and the tools that
    always ask — the ones that spend money or write skills — still stop a call.
    Only you can put the session here: the agent cannot switch itself into this
    mode. If in doubt, do not use it.

# Shortcuts
footer-keys-cancel = Esc cancel
footer-keys-subagents = Ctrl+Tab sub-agents

help-key-enter-title = Enter
help-key-ctrl-d-title = Ctrl+D
help-key-ctrl-d-summary = In the session picker: delete the highlighted session (Ctrl+D twice).
help-key-ctrl-d-detail =
    Inside /sessions, Ctrl+D arms the highlighted session and a second Ctrl+D
    on that same row deletes it: its folder and its index entry both go.
    Moving row or typing in the filter cancels. Four cases are refused, and the
    notice says why: the session you are in, one with an agent working, one
    open in another Blazer window, and one that belongs to another computer (it
    is deleted where it lives).
help-key-enter-summary = Send the input, or answer a pending question or approval.
help-key-enter-detail = Submits the input text to the agent. If a modal is open, confirms the selection. When the agent asks you something, answers with the highlighted option; when it asks to approve a tool, applies the highlighted option (approve, approve for the session, or deny).

help-key-shift-enter-title = Shift+Enter
help-key-shift-enter-summary = Insert a newline in the input.
help-key-shift-enter-detail = Adds a line break without sending. Useful for multi-line messages.

help-key-ctrl-enter-title = Ctrl+Enter
help-key-ctrl-enter-summary = Send now (non-interrupting).
help-key-ctrl-enter-detail = Sends the text and attached images as a «now» message: it waits in the queue and the agent reads it at the next safe step, without cutting the current generation. If the agent is not working, it is sent as an ordinary message. With Enter, instead, the message waits for the end of the turn.

help-key-ctrl-shift-enter-title = Ctrl+Shift+Enter
help-key-ctrl-shift-enter-summary = Steer: cancel and reorient the current task.
help-key-ctrl-shift-enter-detail = Cancels the current generation and injects your new text as an explicit direction change. If the agent is not working, it is sent as a message still marked as a direction change. Requires a terminal that supports the Kitty keyboard protocol; in VSCode's integrated terminal it may not register — use "!steer <text>" as normal text instead, which always works.

help-key-alt-up-title = Alt+↑
help-key-alt-up-summary = Switch a queued message between «at the end» and «now».
help-key-alt-up-detail =
    Acts on the first message of yours waiting in the queue. If it was going «at the end», it becomes «now» and the agent reads it at the next opening (when the running tool or answer finishes), without cutting anything. If it has not read it yet, the same key puts it back «at the end», so it goes out when the agent finishes its turn. Orders and the app's own notices do not change kind.

help-key-bang-steer-title = !steer <text>
help-key-bang-steer-summary = Prefix your message to steer the agent's current task.
help-key-bang-steer-detail = Wraps your text in a direction-change marker. The agent stops its current approach and follows your new instruction. Works even when the agent is busy.

help-key-bang-reminder-title = !reminder <text>
help-key-bang-reminder-summary = Prefix your message to send a non-interrupting reminder.
help-key-bang-reminder-detail = Sends the text and attached images as a visible, subdued reminder message. The agent reads it at the next safe step without interrupting its current work.

help-key-esc-title = Esc
help-key-esc-summary = Close modal/menu, cancel approval, or clean the message with two presses.
help-key-esc-detail =
    Context-dependent: closes open modals, cancels tool approvals, dismisses an
    open notice or menu, cancels the Ctrl+C exit warning, or in the help modal
    goes back from the sheet to the list before closing. While the agent is
    working, cancels the current generation and what you had queued goes out
    now, in its order, as if the turn had ended by itself; nothing comes back
    to the input box (Ctrl+T and Ctrl+Shift+T are for that).
    Esc never wipes what you have written. Two Escs in a row clean the message,
    and Ctrl+Z brings it back: the clean goes on the undo stack like any other
    delete.

help-key-ctrl-c-title = Ctrl+C
help-key-ctrl-c-summary = Quit the application (press twice).
help-key-ctrl-c-detail = If text is selected, in the input or in the chat, copies it instead of quitting. Otherwise, the first press shows an exit confirmation and a second press within 2 seconds exits the application.

help-key-up-down-title = Up/Down arrows
help-key-up-down-summary = Move the input cursor; at the edges, history.
help-key-up-down-detail = With a menu or picker open, they move the selection. In the input they move the cursor between the lines of what you are writing; past the top they recall the previous message, past the bottom the next one. They never move the screen — that is Ctrl+arrows. Holding Up with an unsent draft stops short of the history so it cannot replace what you were writing: release and press again.
help-key-ctrl-up-down-title = Ctrl+Up/Down arrows
help-key-ctrl-up-down-summary = Move the screen one line at a time.
help-key-ctrl-up-down-detail = Scrolls the transcript a line at a time, leaving the cursor and the history alone. For bigger jumps use PageUp / PageDown.

help-key-ctrl-r-title = Ctrl+R
help-key-ctrl-r-summary = Search your input history backwards.
help-key-ctrl-r-detail = Opens a search over what you have already typed. Type to filter; Ctrl+R or the up arrow go to an older match, Enter takes the line into the input, and Esc gives back the draft you had. Any other key keeps the match and does there what it always does. In /sessions the same key renames the highlighted session instead, and the picker's own footer says so.
help-key-ctrl-s-title = Ctrl+S
help-key-ctrl-s-summary = Park the message and empty the box.
help-key-ctrl-s-detail = With text in the box it keeps it aside, whole — the cursor where it was, the images and the cited files — and leaves the box empty for something else. When that other message leaves, what was parked comes back on its own, exactly as it was. Ctrl+S on an empty box with something parked brings it back early. One slot per session: parking another message replaces the earlier one, and the notice says so. The «· parked» mark beside the box says something is waiting.

help-key-1-2-3-title = 1 / 2 / 3
help-key-1-2-3-summary = Approve / Approve session / Deny tool, or choose an option of a question.
help-key-1-2-3-detail = During tool approval: 1 allows once, 2 allows for the entire session, 3 denies and optionally sends an explanation. During an agent question, the option's number answers at once; if the option is free text, the number is typed into the text. If you are typing a message, the number goes into the text and does not answer: a notice that appears while you type waits until you pause for two seconds.

help-key-alt-w-title = Alt+W
help-key-alt-w-summary = Toggle sub-agent grid view / go back.
help-key-alt-w-detail = Opens or closes the sub-agent panel grid. When in a sub-agent panel, returns to the coordinator.

help-key-tab-title = Tab
help-key-tab-summary = Complete the menu's command, or move focus to the next sub-agent.
help-key-tab-detail = With the `@` popup open, Tab accepts the highlighted file and Shift+Tab walks that list backwards. With the command menu open, completes the highlighted command; the right arrow does the same when the cursor is at the end of the line. In pickers it moves the selection, and in forms it moves to the next field. With sub-agents: in the grid it moves focus to the next live panel; from the coordinator it moves to the next sub-agent without changing view. Full-screen, it does nothing.

help-key-shift-tab-title = Shift+Tab
help-key-shift-tab-summary = Rotate the session's mode; in a list or a form, go back one.
help-key-shift-tab-detail = Turns the wheel of the session's modes: ask → edit → auto → yolo → plan → ask… It changes at once, along the same path /mode takes, and it works for a focused sub-agent too, which is a session of its own. The line under the composer always says which mode is in force. In a modal, a list or a form the old meaning stands: it walks the selection or the field backwards, and the mode does not change behind a dialog. The mode picker is still Ctrl+M, and the mode can still be typed: /mode plan.

help-key-alt-digit-title = Alt+0 … Alt+9
help-key-alt-digit-summary = Go to the coordinator (Alt+0) or to sub-agent number N (Alt+1 to Alt+9).
help-key-alt-digit-detail = Alt+0 shows the main agent. Alt+1 to Alt+9 open the live sub-agent with that number full screen, counting in the same order as the grid. If there is no such sub-agent, nothing happens.

help-key-ctrl-t-title = Ctrl+T
help-key-ctrl-t-summary = Bring the next queued message back into the input.
help-key-ctrl-t-detail = Takes the next message or command waiting in the queue and puts it in the input to edit. Whatever you had typed goes to the back of the queue, so pressing Ctrl+T repeatedly walks the whole queue without losing your draft. With an empty queue, nothing happens.

help-key-ctrl-shift-t-title = Ctrl+Shift+T
help-key-ctrl-shift-t-summary = Recover all your queued messages into the input box.
help-key-ctrl-shift-t-detail = Puts every message you typed that is still queued back into the input box, in the order they were going to leave and separated by a blank line, with their images, ahead of whatever you had typed. Nothing is lost. Commands and internal wake-ups stay queued. Tells you if the queue was already empty.

help-key-ctrl-a-title = Ctrl+A
help-key-ctrl-a-summary = Select all the text in the input.
help-key-ctrl-a-detail = Selects everything typed, to copy it with Ctrl+C, cut it with Ctrl+X, or replace it by typing over it. With an empty input, nothing happens.

help-key-ctrl-x-title = Ctrl+X
help-key-ctrl-x-summary = Cut the selected text from the input.
help-key-ctrl-x-detail = Copies the input selection to the clipboard and removes it from the box; Ctrl+Z brings it back. With no selection, nothing happens.

help-key-ctrl-z-title = Ctrl+Z
help-key-ctrl-z-summary = Undo the last change in the input.
help-key-ctrl-z-detail = Reverts the last edit to the input text: typing, deleting, pasting or cutting.

help-key-ctrl-y-title = Ctrl+Y / Ctrl+Shift+Z
help-key-ctrl-y-summary = Redo the change you just undid.
help-key-ctrl-y-detail = Reapplies the edit that Ctrl+Z just undid in the input.

help-key-ctrl-v-title = Ctrl+V
help-key-ctrl-v-summary = Paste: text wins; with no text, the clipboard image.
help-key-ctrl-v-detail = With text on the clipboard, pastes it at the cursor: in the composer and in the text field of any open modal (the selectors' filters, the forms, the provider key, a session title). Ctrl+Shift+V pastes the same: it is the paste chord of nearly every Linux terminal. If the text is one or more image paths that exist (quoted or not, one per line), it attaches them instead of typing them. With no text, it attaches the clipboard image. Note: Windows Terminal and VS Code's terminal keep Ctrl+V for themselves; there Ctrl+Shift+V arrives as the terminal's own paste, and Ctrl+Alt+V or Alt+V work too (the last one, the image).

help-key-alt-v-title = Alt+V
help-key-alt-v-summary = Attach the clipboard image, without depending on Ctrl+V.
help-key-alt-v-detail = Attaches the clipboard image to the next message even when the clipboard also holds text. It is the shortcut that works in Windows Terminal and in VS Code's terminal, which keep Ctrl+V for themselves (Ctrl+Alt+V arrives there too): with a screenshot and no text, the terminal sends no paste at all and this shortcut still arrives.

help-key-ctrl-w-title = Ctrl+W / Ctrl+Backspace
help-key-ctrl-w-summary = Delete the word before the cursor.
help-key-ctrl-w-detail = Deletes the word to the left of the cursor in the input. Ctrl+Backspace does the same and also deletes the last word of filters and modal fields.

help-key-ctrl-delete-title = Ctrl+Delete
help-key-ctrl-delete-summary = Delete the word after the cursor.
help-key-ctrl-delete-detail = Deletes from the cursor to the end of the next word. Delete, without Ctrl, deletes only the next character.

help-key-ctrl-arrows-title = Ctrl+← / Ctrl+→
help-key-ctrl-arrows-summary = Move the cursor word by word.
help-key-ctrl-arrows-detail = Jumps to the previous or next word in the input. With Shift, the selection extends to there.

help-key-shift-arrows-title = Shift+arrows, Home and End
help-key-shift-arrows-summary = Select text in the input.
help-key-shift-arrows-detail = With Shift, the left and right arrows, Home and End extend the input selection. Any text key replaces it.

help-key-ctrl-m-title = Ctrl+M
help-key-ctrl-m-summary = Open the mode picker.
help-key-ctrl-m-detail = Opens the mode picker (chat, ask, edit, auto, yolo, plan), the same as /mode without arguments. To turn the mode without opening anything, Shift+Tab.

help-key-ctrl-tab-title = Ctrl+Tab / Alt+→
help-key-ctrl-tab-summary = Walk the sub-agents, and open them full screen.
help-key-ctrl-tab-detail = What Shift+Tab did with the sub-agents until 07-12: from the coordinator or the grid, opens the first sub-agent full screen; full screen, it moves to the next one, and after the last one it goes back to the grid. Tab still steps between panels and Alt+0…9 still goes where it says. Many terminals never deliver Ctrl+Tab (Windows Terminal keeps it for its own tabs): Alt+→ and Alt+← do exactly the same and always arrive.

help-key-ctrl-k-title = Ctrl+K
help-key-ctrl-k-summary = In the provider picker: edit the highlighted provider's key.
help-key-ctrl-k-detail = Opens the API key field of the highlighted provider, or the form if it is a custom one. Inside that field, Ctrl+K shows or hides the key. Outside the picker it does nothing.

help-key-ctrl-l-title = Ctrl+L
help-key-ctrl-l-summary = Repaint the screen.
help-key-ctrl-l-detail = Redraws the whole screen, in case remnants of another window are left or the drawing has gone out of step. Does not touch the session.

help-key-ctrl-shift-n-title = Ctrl+Shift+N
help-key-ctrl-shift-n-summary = Open a new session next to the others.
help-key-ctrl-shift-n-detail = Creates a new session and makes it active, without asking for confirmation even if the current one has messages. The previous one is not deleted.

help-key-backslash-enter-title = \ + Enter
help-key-backslash-enter-summary = Line break without sending, an alternative to Shift+Enter.
help-key-backslash-enter-detail = If a backslash is right before the cursor and you press Enter, the backslash becomes a line break and nothing is sent. Useful in terminals that cannot tell Shift+Enter apart, such as VSCode's integrated terminal. It does not work while the agent is asking a question or requesting an approval.

help-key-mouse-wheel-title = Mouse wheel
help-key-mouse-wheel-summary = Scroll whatever is under the pointer.
help-key-mouse-wheel-detail = Over a modal, scrolls its list or content. Over a sub-agent panel, scrolls that panel. Anywhere else, scrolls the conversation.

help-key-mouse-click-title = Click
help-key-mouse-click-summary = Open a tool's result, or choose an option.
help-key-mouse-click-detail = Clicking a tool's line opens its full result. Clicking an option of an agent question chooses it and answers at once. In pickers, it selects the clicked row. On the scrollbar, it jumps to that position.

help-key-mouse-drag-title = Drag
help-key-mouse-drag-summary = Select chat text; releasing copies it.
help-key-mouse-drag-detail = Drag over the conversation to select. When you release the button, any selected text is copied to the clipboard. Near the top or bottom edge of the chat, the selection keeps scrolling. Dragging the scrollbar moves the view.

help-key-pageup-pagedown-title = PageUp/PageDown
help-key-pageup-pagedown-summary = Scroll the conversation view.
help-key-pageup-pagedown-detail = Scrolls the chat transcript up or down. To go to the start or end of the input text, use Home and End.

# Tools
help-tool-read-file-title = read_file
help-tool-read-file-summary = Read file contents with optional offset/limit.
help-tool-read-file-detail = Reads a file from the workspace. Supports offset and limit parameters for large files. Read-only and safe to auto-execute.

help-tool-write-file-title = write_file
help-tool-write-file-summary = Write/create a file (full content replacement).
help-tool-write-file-detail = Creates or overwrites a file with the given content. Destructive operation — replaces the entire file.

help-tool-edit-file-title = edit_file
help-tool-edit-file-summary = Edit a file by exact string replacement or line ranges.
help-tool-edit-file-detail = Precise file editing using string replacement or explicit line ranges. Safer than write_file as it only changes what's specified.

help-tool-list-dir-title = list_dir
help-tool-list-dir-summary = List directory contents with metadata.
help-tool-list-dir-detail = Shows directory contents including name, size, modified date, and file/dir type. Read-only.

help-tool-move-file-title = move_file
help-tool-move-file-summary = Move or rename a file or directory.
help-tool-move-file-detail = Moves or renames a filesystem entry from source to destination. Destructive — changes filesystem structure.

help-tool-copy-file-title = copy_file
help-tool-copy-file-summary = Copy a file to a new path.
help-tool-copy-file-detail = Creates a copy of a file at a new location. May overwrite the destination if it exists.

help-tool-grep-title = grep
help-tool-grep-summary = Search file contents using regex patterns.
help-tool-grep-detail = Uses ripgrep for fast content search with regex support. Read-only.

help-tool-glob-title = glob
help-tool-glob-summary = Find files by glob pattern.
help-tool-glob-detail = Finds files matching patterns like "**/*.rs" or "src/**/mod.rs". Read-only.

help-tool-bash-title = bash
help-tool-bash-summary = Execute a shell command with timeout.
help-tool-bash-detail = Runs a shell command. Danger level varies by command. Supports timeout configuration.

help-tool-git-title = git
help-tool-git-summary = Execute git operations.
help-tool-git-detail = Read operations (status, log, diff) are safe. Write operations (commit, push) need approval.

help-tool-web-fetch-title = web_fetch
help-tool-web-fetch-summary = Fetch a URL and process its content.
help-tool-web-fetch-detail = Downloads and processes a URL. Content is returned as text. Requires network access.

help-tool-web-search-title = web_search
help-tool-web-search-summary = Search the web and return results.
help-tool-web-search-detail = Performs a web search and returns structured results. Requires network access.

help-tool-sub-agent-title = sub_agent
help-tool-sub-agent-summary = Spawn a specialized sub-agent for complex tasks.
help-tool-sub-agent-detail = Creates a sub-agent with the same model for focused work. Uses a volatile session with structured output.

help-tool-swarm-spawn-title = swarm_spawn
help-tool-swarm-spawn-summary = Propose a new specialized sub-agent (requires approval).
help-tool-swarm-spawn-detail = Available to coordinator only when swarm mode is active. Each spawn requires user approval.

help-tool-swarm-message-title = swarm_message
help-tool-swarm-message-summary = Peer-to-peer inter-agent message.
help-tool-swarm-message-detail = Sends a message between agents in a swarm with coordinator notification. Available to all swarm agents.

help-tool-lsp-title = lsp
help-tool-lsp-summary = Query LSP for hover, definitions, references.
help-tool-lsp-detail = Language Server Protocol queries. Read-only — provides code intelligence without modifications.

help-tool-ask-user-title = ask_user
help-tool-ask-user-summary = Ask the user a question.
help-tool-ask-user-detail = Allows the LLM to ask questions without breaking its chain of thought.

help-tool-oracle-call-title = oracle_call
help-tool-oracle-call-summary = Consult a powerful cloud oracle model.
help-tool-oracle-call-detail = Consults a powerful cloud model when stuck on a complex problem. Always requires user approval — costs tokens/money.

help-tool-todo-create-title = todo_create
help-tool-todo-create-summary = Add new items to the todo list.
help-tool-todo-create-detail = Creates new todo items with text, priority, and status.

help-tool-todo-read-title = todo_read
help-tool-todo-read-summary = Read the current todo list state.
help-tool-todo-read-detail = Returns the current state of all todo items. Read-only.

help-tool-memory-save-title = memory_save
help-tool-memory-save-summary = Write or update a memory file.
help-tool-memory-save-detail = Writes markdown content to a memory file in workspace, platform, or global scope.

help-tool-memory-read-title = memory_read
help-tool-memory-read-summary = Read a memory file.
help-tool-memory-read-detail = Reads content from a memory file, optionally scoped to a specific section.

help-tool-skill-write-title = skill_write
help-tool-skill-write-summary = Write or overwrite a skill file.
help-tool-skill-write-detail = Creates or updates a skill procedural markdown file.

help-tool-mcp-call-title = mcp_call
help-tool-mcp-call-summary = Call an external tool provided by an MCP server.
help-tool-mcp-call-detail = Invokes a tool from a connected Model Context Protocol server.

help-tool-activate-goal-title = activate_goal
help-tool-activate-goal-summary = Activate Goal Mode with a verifiable objective.
help-tool-activate-goal-detail = Sets the agent's active goal and starts the completion-check/stagnation loop. The agent works until hard conditions are met or stagnation is detected.

help-tool-ocr-title = ocr
help-tool-ocr-summary = Run OCR on an uploaded PDF attachment.
help-tool-ocr-detail = Extracts text from PDF documents using OCR and returns it as Markdown.

help-tool-super-shell-spawn-title = super_shell_spawn
help-tool-super-shell-spawn-summary = Spawn an interactive PTY-backed shell.
help-tool-super-shell-spawn-detail = Creates a new interactive bash shell behind a pseudo-terminal for persistent command execution.

help-tool-screenshot-title = screenshot
help-tool-screenshot-summary = Capture a screenshot of the entire screen.
help-tool-screenshot-detail = Takes a screenshot of the desktop. Requires the computer-use feature.

help-tool-browser-open-title = browser_open
help-tool-browser-open-summary = Open a headed Chromium browser.
help-tool-browser-open-detail = Launches a Chromium browser session. Requires the browser feature. Session persists across calls.

# Concepts
help-concept-goal-mode-title = Goal Mode
help-concept-goal-mode-summary = A verifiable completion contract, not just a single prompt.
help-concept-goal-mode-detail = Instead of responding once, the agent iterates until hard conditions (commands with exit codes) and soft criteria (judged by a reviewer with limited context) are met. Activated with /goal. Stops when the contract is fulfilled or stagnation is detected (same tool repeated, diff unchanged, recurring error). Doesn't change tool permissions.

help-concept-mode-vs-goal-title = /mode vs /goal
help-concept-mode-vs-goal-summary = Orthogonal axes: tool permissions vs work objective.
help-concept-mode-vs-goal-detail = /mode (chat/ask/edit/auto/plan) controls how much tool approval is needed. /goal sets a work objective with a completion contract. They are independent: you can have a goal in ask mode (asked for every tool but the loop doesn't stop until done) or in auto (unsupervised).

help-concept-swarm-title = Swarm / Sub-agents
help-concept-swarm-summary = Multiple parallel agents coordinated, each with its own session.
help-concept-swarm-detail = The agent can spawn sub-agents (or a coordinated swarm) that work in parallel, each with its own session and context. Alt+W shows the sub-agent grid; Tab steps between panels and Ctrl+Tab (or Alt+→) walks them full screen. Useful for splitting large tasks or exploring multiple approaches simultaneously.

help-concept-compaction-title = Session Compaction
help-concept-compaction-summary = When context fills up, old messages are summarized and work continues.
help-concept-compaction-detail = When context approaches the model's limit, blazer automatically summarizes older messages into a summary while keeping recent ones, leaving a persistent "Session compacted" marker. The original is not lost on disk (linked to the parent session). This allows conversations to continue without hitting the model's context limit.

help-concept-providers-routing-title = Providers and Routing
help-concept-providers-routing-summary = Different models/endpoints per role (chat, oracle, OCR, titles...).
help-concept-providers-routing-detail = A provider is a model endpoint (local, LAN, or cloud). Routing assigns which provider/model is used for each role: main chat, oracle (queries), OCR, title generation, embeddings. Configured with /provider and in Settings→Routing. Model context (e.g. 262k for a local model) is declared by the user and persists.

help-concept-projects-memory-title = Projects and Memory
help-concept-projects-memory-summary = Group sessions by project; shared or separate memory.
help-concept-projects-memory-detail = A project groups related sessions and can have its own agent (instructions, tools, knowledge) and memory. A session created within a project is linked to it. Memory can be project-specific or shared with another (e.g. "zorro").

# Generation approval card (image / video)
genapp-title-image = Generate image · { $operation }
genapp-title-video = Generate video · { $operation }
genapp-will-do = What it will do
genapp-no-description = The agent asks to run { $tool } (it gave no reason).
genapp-prompt = Prompt
genapp-model = Model
genapp-quality = Quality
genapp-resolution = Resolution
genapp-aspect = Aspect ratio
genapp-duration = Duration
genapp-count = How many
genapp-file = Save to
genapp-material = Attached
genapp-default = model default
genapp-cost = Cost
genapp-cost-loading = fetching the price…
genapp-cost-failed = unknown: could not fetch the price ({ $why })
genapp-cost-unknown = unknown: fal publishes no price for this model
genapp-cost-not-published = known only after it runs: this provider does not publish a price up front
genapp-background = Background
genapp-reasoning-effort = Reasoning effort
genapp-cost-price-page-one = 1 image at { $quality } quality, { $width }×{ $height } per fal's price page — bigger images, longer prompts and higher reasoning cost more
genapp-cost-price-page = { $count } images at { $quality } quality, { $width }×{ $height } per fal's price page — bigger images, longer prompts and higher reasoning cost more
genapp-cost-price-page-unknown = unknown: fal's price page publishes no { $quality } price for { $width }×{ $height }
genapp-cost-from = from
genapp-material-dropped = { $model } has no field for «{ $slot }» ({ $count }); it will not reach the model and you are charged either way
genapp-cannot = Cannot run: { $reason }
genapp-rejected-invalid = Not run: the call was not valid ({ $reason }). Correct it and ask again.
genapp-background-title = A generation needs your permission
genapp-background-body = “{ $name }” wants to generate an image or a video. Open that session to see the cost and decide.
genapp-always-asks = Generating costs money, so it always asks, in every mode.
genapp-cannot-stop = Once it is sent, this generation can no longer be stopped; you are charged either way.
genapp-key-generate = generate
genapp-key-cancel = cancel
genapp-key-next = next field
genapp-key-prev = previous field
genapp-key-change = change

# ==============================================================================
# /generacion — this TUI's generation tiers (app_generation_tiers_modal.rs)
# ==============================================================================
generation-tiers-title = Generation · tiers
generation-tiers-subtitle = What the agent uses when generating from this TUI · effort means quality (image) or resolution (video)
generation-kind-image = Image
generation-kind-video = Video
generation-tier-line = { $kind } · { $family } { $model } effort { $effort }
generation-no-effort = (none)
generation-no-effort-adjust = no effort setting
generation-accepts = accepts { $efforts }
generation-options-at-call = options are checked by the provider on the call
generation-typing-hint = Type a fal endpoint (with «/») or «openrouter:<model>» to use one that is not in the list.
generation-tiers-saved = Generation tiers saved to { $path }. Open conversations get a note about the change on their next turn.
generation-add-hint = «+» pastes a model's fal id to add it: it downloads its schema (which is free), reads what it can do and writes it into generation-models.json.
generation-add-prompt = fal model:
generation-add-keys = [Enter] import · [Esc] cancel
generation-add-downloading = Downloading the schema of { $id }…
generation-model-added = Added { $id }: { $operations }. It can be picked in the tiers now.
generation-model-add-failed = Could not add it: { $error }
gen-op-t2i = create image
gen-op-edit = edit image
gen-op-t2v = text to video
gen-op-i2v = image to video
gen-op-ref = references to video
gen-op-v2v = edit video
gen-op-continue = continue video

# /usage
usage-title = Usage — { $provider } · { $model }
usage-no-windows = This provider does not publish subscription usage, so there are no allowance windows to show. That is not a fault: it just does not say.
usage-context = Context
usage-conversation = This conversation
usage-conversation-empty = nothing spent yet
usage-call-one = 1 call
usage-calls = { $n } calls
usage-images = images { $cost }
usage-video = video { $cost }
usage-all = All conversations: today { $today } · this week { $week } · this month { $month }
usage-more = /cost opens the full breakdown (per model, per day, per period).
usage-tokens = Tokens this session: { $input } in · { $output } out
# Spend when the catalogue cannot price it, and the quota windows.
usage-spend-header = Spend
usage-spend-tokens = { $input } in tok · { $output } out tok
usage-spend-no-price = no published rate for this model
usage-spend-no-rate = no published rate
usage-caveat-upper-bound = Upper bound: how many tokens came from cache is not recorded, and those are billed cheaper.
usage-caveat-approximate = Approximate: the cache split is not recorded, and on this model writing the cache costs more than reading fresh input.
usage-window-line = { $mark }{ $label } { $percent }% left   ({ $window } window){ $reset }
usage-window-resets = resets in { $time }
usage-window-unknown = unknown
usage-window-days = { $days } days
usage-window-hours = { $hours } h
usage-window-minutes = { $minutes } min

# /cost screen
costm-title = Cost · { $period }
costm-period-today = Today
costm-period-week = Week
costm-period-month = Month
costm-period-quarter = Quarter
costm-period-year = Year
costm-period-all = All
costm-view-models = Models
costm-view-days = Days
costm-view-kinds = Kinds
costm-view-providers = Providers
costm-view-surfaces = Surfaces
costm-view-conversation = Conversation
costm-view-accounts = Accounts
costm-col-calls = calls
costm-col-in = in
costm-col-cache = cache
costm-col-out = out
costm-col-cost = cost
costm-col-share = share
costm-key-model = model
costm-key-day = day
costm-key-kind = kind
costm-key-provider = provider
costm-key-surface = surface
costm-empty = Nothing recorded in this period.
costm-accounts-none = No provider to show yet.
costm-accounts-intro = Left in each account, where the provider says. "Spent" is what Blazer recorded for it in the period.
costm-accounts-server-failed = could not ask the server: { $why }
costm-account-not-published = it does not say
costm-account-no-key = no key to ask with
costm-account-loading = asking…
costm-account-failed = could not ask: { $why }
costm-account-left = { $amount } left
costm-accounts-spent-note = The first figure is what Blazer recorded spending in this period; the balance is the provider's own.
costm-disk = The ledger holds { $files } month files, { $size } in all.
costm-reloaded = Reloaded.
costm-key-period = period
costm-key-view = view
costm-key-scroll = scroll
costm-key-reload = reload
costm-key-export = export CSV
costm-key-close = close
costm-server-loading = Server: asking…
costm-server-ready = Server: { $calls } added.
costm-server-truncated = (only the newest are shown)
costm-server-off = Server: its ledger is off, so its model calls are not counted. The server's ledger is on by default; `BLAZER_LEDGER=off` turns it off.
costm-server-failed = Server: could not ask — { $why }
costm-pending = Not uploaded yet: { $calls } calls ({ $amount }), still only on this computer.
costm-cache-last-loss = Last cache loss
costm-cache-section = Changed section
costm-cache-reread = Tokens reread
costm-cache-estimated = (estimated: input not served from cache)
genapp-slot = Slot
genapp-key-slot = slot

# /key
cmddesc-key = Store an API key without pasting it in the chat
help-cmd-key-title = /key, /k
help-cmd-key-summary = Store an API key privately.
help-cmd-key-detail = `/key fal` opens a field where the key is shown as dots and saved only to the credential store (~/.blazer/auth.json, readable by you alone). Use it for services that are not a chat provider — fal for image and video generation above all. A key pasted into the conversation would go to the model's provider and into the session log; this never does. The environment variable (FAL_KEY, OPENROUTER_API_KEY…) still works and takes precedence.
key-usage = Usage: /key <service> — for example /key fal (or /gen key). The key is typed into a private field, never into the chat.
key-bad-id = «{ $id }» is not a valid name (letters, digits, - _ . only).
key-title = API key · { $id }
key-intro = Type or paste the key for { $id }. It is shown as dots.
key-where = Saved to ~/.blazer/auth.json (private to you). Never shown again, never sent to a model.
key-hint-save = save
key-hint-cancel = cancel
key-hint-clear = erase all
key-empty = Nothing typed.
key-saved = Key for { $id } saved. It takes effect on the next request.
key-failed = Could not save the key: { $error }
cache-lost-reopened = ⚠ cache lost on the first call after the session was reopened{ $gap}: there is no earlier call in this run to compare, and providers keep a cache only for minutes
costm-fal-needs-admin = fal publishes the balance only to an admin key. Set FAL_ADMIN_KEY, or store one with /gen key fal-admin.
genapp-on = on
genapp-off = off

cmddesc-todo = The project's todo lists: see, release and delete them
help-cmd-todo-title = /todo, /todos
help-cmd-todo-summary = The project's todo lists.
help-cmd-todo-detail = Each list has its id (L1, L2…) and is free or hooked to one session. `/todo` shows them and who holds each. `/todo release` lets go of this session's list and `/todo release L3` of any list, e.g. one a hung session still holds; the list stays, free for another session. `/todo delete L3` removes it for good. When Blazer starts every list is free, but each session gets its own back.
todo-strip-title = Todos { $done }/{ $total }
todo-cmd-none = This project has no todo lists.
todo-cmd-holder-this = this session
todo-cmd-holder-other = session { $session }
todo-cmd-holder-free = free
todo-cmd-released = { $id } is free: it stays in the project for whichever session takes it.
todo-cmd-deleted = { $id } deleted.
todo-cmd-no-own = This session holds no list. `/todo` shows the project's.
todo-cmd-usage = Usage: `/todo`, `/todo release [Lx]`, `/todo delete Lx`.
queue-already-empty = The queue was already empty.

cmddesc-skill = Skills proposed in this session: save or drop them
help-cmd-skills-title = /skills
help-cmd-skills-summary = The skills orders: the proposals and the switch.
help-cmd-skills-detail =
    `/skills` gathers the two things that used to be loose and confusingly
    named: `/skills pending` (also `/skill`) shows the skills Blazer has
    proposed in this session, to save or drop them; `/skills on` and
    `/skills off` (also `/sk on` and `/sk off`) turn the agent's skills on or
    off, and `/sk` with no argument says how they stand. A bare `/skills` shows
    this list and sends nothing to the model.

help-cmd-skill-title = /skill
help-cmd-skill-summary = The skills Blazer proposes in this session.
help-cmd-skill-detail = After a turn with real work, Blazer may propose saving what it learned as a skill. Nothing is saved until you accept: `/skill yes` saves the latest proposal as written, `/skill no` drops it and `/skill` lists them with their id (`/skill yes P2` for a given one). You can also tell the agent ("yes, save it"). If you go on without mentioning it, it is not saved, but it stays listed in this session.
skill-proposal-notice = 💡 Skill proposal { $id }: **{ $name }** — { $description }. Saved only if you accept: `/skill yes` · `/skill no`, or tell the agent.
skill-proposal-save =   [ Save skill ]   (same as /skill yes { $id })
skill-proposal-reject =   [ Reject ]   (same as /skill no { $id })
skill-proposal-settled = 💡 Skill proposal { $id } ({ $name }): already answered.
skill-cmd-none = No skills were proposed in this session.
skill-cmd-nothing-open = No proposal is waiting. `/skill` lists them.
skill-cmd-saved = Skill { $name } saved.
skill-cmd-rejected = Proposal { $name } dropped; it stays listed in this session.
skill-cmd-status-saved = saved
skill-cmd-status-rejected = dropped
skill-cmd-status-open = not saved
skill-cmd-usage = Usage: `/skill`, `/skill yes [Pn]`, `/skill no [Pn]`.

perm-user = Your rules
perm-project = This project's rules
perm-none = (none)
perm-deny = Deny
perm-ask = Ask
perm-allow = Allow
perm-hint = Deny is always refused, YOLO included. Ask asks in every mode. Allow never asks (except spending money, touching skills, writing outside, or critical commands). The strictest wins. Examples: /permissions deny bash(rm -rf *) · /permissions allow bash(cargo test*) · /permissions project ask write_file(config/**) · /permissions remove <rule>
perm-added = Rule { $rule } added to { $list }. It applies from the next call.
perm-removed = Rule { $rule } removed.
perm-not-found = There is no rule { $rule }.
perm-usage = usage: /permissions | /permissions [project] deny|ask|allow <rule> | /permissions [project] remove <rule>
perm-no-home = No home folder to keep the permissions in.
perm-save-failed = Could not save { $path }: { $error }
cmddesc-permissions = Your permission rules: deny, ask or allow tools and commands — /permissions deny|ask|allow <rule>
help-cmd-permissions-title = /permissions, /permisos, /perm
help-cmd-permissions-summary = Your rules to deny, ask for or allow specific tools and commands.
help-cmd-permissions-detail = They sit above the session mode. Deny is always refused, YOLO included; Ask asks in every mode; Allow never asks (spending money, touching skills, writing outside and critical commands still ask). A rule is a tool name (web_fetch) or a name with a pattern (bash(git push*), write_file(secrets/**)). /permissions lists them; /permissions deny|ask|allow <rule> adds one of yours and /permissions project … one for the project; /permissions remove <rule> removes it. Saved in ~/.blazer/permissions.json and .blazer/permissions.json at the repo root; the strictest wins.
swarm-msg-delivered = Delivered
swarm-msg-from = From
swarm-msg-to = To
swarm-msg-mode = Mode
swarm-msg-state = State
swarm-msg-mode-never-wake = reminder: does not wake the recipient
swarm-msg-mode-if-idle = message: wakes the recipient if idle
swarm-msg-mode-interrupt = urgent notice: interrupts what the recipient is doing

prompt-commands-intro = Commands the person can type in the TUI. You cannot run them: if their message looks like a command that does not exist or is misspelled, tell them which one they meant and what it does, and that they should type it to run it.
cmd-family-unknown = I don't know "{ $word }" inside /{ $family }. This is what there is:
cmd-family-list = Orders of /{ $family } (written /{ $family } <order>):
cmd-family-line =   /{ $family } { $sub } — { $desc }
prompt-commands-needs-server = server mode only
prompt-commands-next-turn = takes effect from the next turn
prompt-commands-modes = Session modes /mode accepts: { $modes }. Any other value is an error and changes nothing.
cmd-unknown-did-you-mean = `{ $command }` is not a command. Did you mean `{ $suggestion }`? Nothing was sent; press Enter again with that line and it goes as you typed it.
cmd-next-turn =  ·  takes effect on the next turn (the generation in flight keeps the previous setting)
cmd-key-in-subagent = Commands do not run in a sub-agent panel, so a key typed here is not sent. Type /key <service> in the main panel.
agent-delete-not-found = There is no profile named '{ $name }'.
cmd-cost-unknown-arg = /cost '{ $arg }' does not exist. Usage: /cost (screen) | /cost session | /cost accounts | /cost csv
cmd-thinking-on = Thinking shown: reasoning blocks are displayed in the conversation.
cmd-thinking-off = Thinking hidden: reasoning blocks are not displayed.
cmd-lang-unknown = Unknown language '{ $arg }'. Options: /lang es | /lang en
cmddesc-toolmode = See and force the model's tool-calling mode (native or text)
help-cmd-toolmode-title = /toolmode, /tm
help-cmd-toolmode-summary = See whether the model uses native or text tool calling, why, and force it.
help-cmd-toolmode-detail = With no argument it reports the session model's mode and where it comes from: a manual client.toml setting, a catalog entry, or the API format. `/toolmode native` and `/toolmode text` force it; `/toolmode auto` hands the decision back to the catalog. In server mode the setting is stored per model on the server (POST /api/backend/set-model-tool-mode) and takes effect on the next turn.
toolmode-status = Tool mode for { $model }: { $mode } — { $why }.
toolmode-set = Tool mode for { $model }: { $mode } (forced).
toolmode-set-no-native-tools = Tool mode for { $model }: { $mode } (forced). Careful: the catalogue says this model declares native tool calling, and in text mode it will not call a tool — it answers in prose and the turn ends. `/toolmode native` gives it its tools back.
toolmode-error = Could not change the tool mode: { $error }
toolmode-server-error = The server rejected the change (HTTP { $status }).
toolmode-no-model = There is no active model to talk about.
toolmode-usage = Usage: /toolmode | /toolmode native | /toolmode text | /toolmode auto
toolmode-native = native
toolmode-text = text
toolmode-auto = auto
toolmode-why-manual = manual setting in client.toml ([connection] tool_mode = { $value })
toolmode-why-catalog-model = the catalog fixes this mode for the model
toolmode-why-catalog-yes = the catalog says the model advertises tool calling
toolmode-why-catalog-no = the catalog does not say the model advertises tool calling
toolmode-why-api-format = provider not in the catalog; the API format decides ({ $format })
toolmode-why-server = the server resolves it for the active model ({ $mode })
toolmode-why-server-metadata = the server resolves it for { $provider } and this model
toolmode-why-server-other = the server only describes its active model; text for this one
provider-models-fetching = Fetching the models from { $provider } in the background…
provider-server-no-active = Could not resolve the server's active provider.
provider-server-models-failed = Could not read the server's models: { $error }
provider-models-server-header = Models announced by { $provider }\nBase URL: { $url }\n{ $preview }{ $suffix }\n\nUse /model <id> to activate one.
provider-server-state-failed = Could not read the server state: { $error }
provider-oracle-active = Oracle provider: { $id }
provider-oracle-none = Oracle provider: not configured (disabled)
provider-oracle-help = { $status }\n\nAvailable providers:\n{ $available }\n\n/provider oracle <id>  — enable\n/provider oracle clear — disable
provider-oracle-disabled = Oracle provider disabled.
provider-oracle-disable-failed = Could not disable the oracle: { $error }
provider-oracle-set = Oracle provider configured: { $id }
provider-oracle-set-failed = Could not configure the oracle: { $error }
provider-oracle-usage = Use /provider oracle <provider_id> or /provider oracle clear
provider-api-key-usage-server = Use /provider api-key <token|clear>
provider-api-key-removed = API key removed from provider '{ $provider }'.
provider-api-key-updated = API key updated for provider '{ $provider }'.
provider-api-key-update-failed = Could not update the API key: { $error }
provider-disconnect-failed = Could not disconnect '{ $provider }': { $error }
provider-disconnect-no-provider = Could not resolve the provider to disconnect.
provider-add-usage = Use /provider add <id> <base_url> <model> [label] [--api-key TOKEN | --api-key-env ENV] [--provider openai_compat|anthropic_compat]
provider-active-server = Active server provider: { $provider }\nModel: { $model }
provider-change-server-failed = Could not change the server provider: { $error }
provider-endpoint-usage = Use /provider endpoint <url>
provider-endpoint-saved = Direct endpoint saved in { $path }: { $url }
provider-endpoint-failed = Could not save the endpoint: { $error }
provider-api-key-usage-direct = Use /provider api-key <token>
provider-config-read-failed = Could not read the current config: { $error }
provider-key-cleared = Credential removed from { $path } for { $provider }. Config updated in { $config }
provider-key-saved = API key saved in { $path } under { $namespace }:{ $provider } and activated from { $config }
provider-key-save-failed = Could not save the API key: { $error }
provider-key-no-provider = Configure /provider <id> before saving the API key.
provider-key-env-saved = API key via environment variable { $var } saved in { $path }
provider-key-env-failed = Could not save api_key_env: { $error }
provider-key-env-usage = Use /provider api-key-env <ENV_VAR>
provider-remote-saved = Remote provider { $provider } saved in { $config } and credential stored in { $path } under { $namespace }:{ $id }
provider-remote-failed = Could not save the remote provider: { $error }
provider-remote-usage = Use /provider remote <provider> <api-key>
provider-local-saved = Local provider { $provider } saved in { $path }
provider-local-failed = Could not save the local provider: { $error }
provider-local-usage = Use /provider local <provider>
provider-active-direct = Active provider: { $provider }  —  saved in { $path }
provider-unknown-direct = There is no provider «{ $provider }»: nothing changed. Type /provider to pick from the list.
provider-save-failed = Could not save the provider: { $error }
search-direct-mode = In direct mode search tiers are not configured from the TUI yet: the key and the tier come from environment variables. In server mode /search manages them.
search-tier-failed = Could not change the tier: { $error }
search-tier-set = { $provider }: tier { $tier }
search-read-failed = Could not read the search chain: { $error }
search-none = No search providers are configured.
search-header = Search providers (in spending order):
search-line =   { $index }. { $id } — { $state } · tier: { $tier }{ $tiers }
search-with-key = with a key
search-without-key = NO KEY
search-tier-possible =  (possible: { $tiers })
search-change = Change: /search <provider> <tier>
apiformat-saved = API format: { $format }  —  saved in { $path }
apiformat-save-failed = Could not save the format: { $error }
apiformat-unknown = Unknown format '{ $format }'. Options: openai | anthropic
apiformat-current = Current format: { $format }  —  Use /apiformat openai or /apiformat anthropic
goal-replacing = Replacing the previous active objective.
goal-usage = Usage: /goal <objective>
ask-usage = Usage: /ask <profile> <question>
exa-status = Exa: { $state }.  Usage: /exa <api-key>  |  /exa clear
exa-configured = configured
exa-not-configured = not configured
cmd-computer-use-enabled = Computer use ON in this session (screenshots, mouse, keyboard). Forgotten when the session closes.
cmd-computer-use-disabled = Computer use OFF in this session (screenshots, mouse, keyboard).
provider-models-direct-header = Models available at { $url }:\n{ $preview }{ $suffix }\n\nUse /model <id> to change.
provider-models-direct-failed = Could not query models: { $error }
provider-not-configured-error = Configure the provider first: { $error }

# ── Orders with a closed list: the selector /effort lends ──────────────────
picker-hint-type = type
picker-hint-filter = to filter
picker-hint-move = move
picker-hint-choose = choose
picker-hint-close = close
picker-hint-open = open
picker-hint-back = back
picker-hint-launch = launch
picker-hint-sheet = sheet
picker-hint-save = save
picker-hint-cancel = cancel
picker-hint-configure = configure
picker-hint-add = add
picker-hint-key = key
picker-hint-disconnect = disconnect
picker-hint-activate = activate
# Lote 163: the one key that switches a provider off without deleting it. It is
# a switch, so the label says both halves.
picker-hint-enable = turn on/off
picker-hint-delete-twice = delete ×2
picker-hint-mark = mark
picker-hint-one-click = 1 click
picker-hint-two-clicks = 2 clicks
picker-hint-approve = approve
picker-hint-reject = reject
picker-hint-exit = exit
picker-hint-clear = clear
picker-hint-level = level
picker-hint-change = change
picker-hint-task = task
picker-hint-model = model
picker-hint-model-and-effort = model/effort
picker-hint-another-model = another model
picker-hint-add-from-fal = add from fal
picker-hint-as-default = as default
picker-hint-space = Space
# Lote 195: the key that uncovers the models of another type in the picker.
picker-hint-all-kinds = all
task-models-title = Models per task
# The title of a picker's filter box.
picker-filter = Filter
picker-filter-regex = Filter (regex)
choice-current = in use
choice-none-match-filter = Nothing matches the filter.
toolmode-picker-title = Tool mode
toolmode-picker-subtitle = How the model is asked for tool calls.
toolmode-native-hint = the API hands the tools to the model
toolmode-text-hint = the tools travel inside the text
toolmode-auto-hint = the model's catalogue decides
apiformat-picker-title = API format
apiformat-openai-hint = OpenAI's /chat/completions
apiformat-anthropic-hint = Anthropic's messages format
apiformat-responses-hint = OpenAI's /responses
extras-picker-title = Connectors
extras-picker-subtitle = What the agent may use from this machine.
extras-toggle-subtitle = Choose whether the agent may use it.
extras-on-hint = the agent may use it
extras-off-hint = the agent cannot see it
perm-picker-title = Permission rules
perm-picker-subtitle = Pick a rule to change the list it lives in.
perm-kind-title = Permission for { $rule }
perm-kind-subtitle = Which list this rule lives in.
perm-deny-hint = always refused, YOLO included
perm-ask-hint = asks before using it
perm-allow-hint = never asks, barring critical cases

# ==============================================================================
# The Deck (deck.rs): this TUI's sessions on the host
# ==============================================================================
deck-approved = Approved from the Deck
deck-denied = Denied from the Deck
deck-answered = Answered from the Deck
deck-stopped = Stopped from the Deck
deck-message = Message from the Deck
deck-untitled-session = Session { $id }
# The answers the Deck gets when an order cannot be carried out.
deck-session-not-found = there is no session «{ $session }» in this TUI
deck-not-waiting-question = «{ $session }» is no longer waiting for that question
deck-not-waiting-request = «{ $session }» is no longer waiting for that request
deck-unknown-decision = unknown decision «{ $other }»
deck-answer-needs-text = `answer` needs a text
cmddesc-deck = Publish this TUI's sessions for the Fenix Deck: /deck on | off
cmd-deck-status-on = Deck: ON. This TUI announces its sessions to the host and the Deck can see and drive them.  Usage: /deck on | /deck off
cmd-deck-status-off = Deck: OFF. This TUI announces nothing: the Deck sees nothing.  Usage: /deck on | /deck off
cmd-deck-on = Deck ON. This TUI's sessions are published to the host. Saved to { $path }
cmd-deck-off = Deck OFF. This TUI's sessions stop being published. Saved to { $path }
cmd-deck-unknown-arg = Usage: /deck on | /deck off (no argument shows the current state)
cmd-deck-save-failed = Could not save the Deck setting: { $error }

# ==============================================================================
# Desktop notices (session_handler.rs): what the TUI says when you are not
# looking, through a system notification.
# ==============================================================================
notice-needs-permission = Waiting for your permission for { $tool }{ $what }
notice-question = Asking you: { $question }
notice-turn-done = Done: { $answer }
notice-turn-done-bare = Turn finished
notice-error = It stopped with an error: { $error }

model-picker-server-fetching = Fetching { $provider }'s models from the server…
model-picker-direct-fetching = Fetching the models from { $url } in the background…
provider-api-key-saving-server = Saving { $provider }'s key on the server…
provider-adding-on-server = Adding { $provider } to the server…
provider-removing-on-server = Removing { $label } from the server…

# ==============================================================================
# Internal failures (panic_guard.rs): a panic goes to the log, not to the
# screen. One line in the conversation, with the place and where the rest is.
# ==============================================================================
panic-notice = Internal failure in { $location }: { $message }. The details, with the trace, are in ~/.blazer/tui.log. To report it without private data: blazer report
panic-notice-no-message = Internal failure in { $location }. The details, with the trace, are in ~/.blazer/tui.log. To report it without private data: blazer report

# ── Dictation (lote 143) ────────────────────────────────────────────────────
cmddesc-dictation = Dictation into the box, unsent
help-cmd-dictation-title = /dictation, /dic, /dictado
help-cmd-dictation-summary = Speak and the text lands in the box, unsent.
help-cmd-dictation-detail = Turns dictation on and off. The ear is the local one by default (Parakeet through speech.cpp); /dictation api sends it to Voxtral with your key and /dictation server to the server, in server mode. The first time the voice leaves the machine it says so. The text arrives by phrases — with the API ear the phrase is painted in the box in grey while it is transcribed, and it lands when the phrase closes — and never sends itself: you edit it and send it with Enter. Esc while dictating cancels it and gives the box back as it was; after it ends, Esc removes only the dictated text. If a phrase fails, the last ten minutes of audio are kept and /dictation retry hears the same audio again. The key is Ctrl+Space, or Alt+M for the terminals and IBus that keep the first one. /dictation doctor says what is missing.
dictation-preparing = preparing the { $ear } ear…
dictation-listening = ● recording { $time } { $bars } · { $key } to stop
dictation-transcribing = · transcribing…
dictation-transcribing-with = · transcribing: { $text }
dictation-done = dictated: { $words } words · { $hint }
dictation-esc-hint = Esc to undo
dictation-stopped = dictation: { $why }
dictation-stopped-by-you = you stopped it
dictation-no-microphone = no microphone found
dictation-no-microphone-why = no microphone found: { $why }
dictation-stopped-silence = stopped: 60 s without hearing you
dictation-stopped-long = stopped at the 10-minute limit
dictation-stopped-session = stopped when you changed session or screen
dictation-stopped-unfocused = stopped when the terminal lost focus
dictation-stopped-modal = stopped when a full screen opened
dictation-source-ended = the audio ran out
dictation-missing-binary = local dictation is not ready: the speech binary is missing ({ $file })
dictation-missing-model = local dictation is not ready: the model is missing ({ $file })
dictation-no-gpu = no GPU: local dictation would be too slow
dictation-ear-refused = speech.cpp said no: { $why }
dictation-ear-died = speech.cpp went quiet: { $why }
dictation-ear-timeout = speech.cpp did not answer in { $secs } s
dictation-no-capture = this build has no microphone (the mic feature is off)
dictation-undo-edited = not undoing the dictation: you edited that text
dictation-key-now = dictation: the key is { $key }
dictation-key-unknown = dictation: not that key; it is ctrl+space or alt+m
dictation-key-saved = dictation: the key is now { $key }
dictation-key-not-saved = dictation: could not save the key: { $why }
dictation-doctor = dictation ({ $ear } ear) · binary: { $speech } · model: { $model } · state: { $readiness } · microphone: { $microphone } · key: { $key }
dictation-doctor-ready = ready
dictation-doctor-mic-ok = ready
dictation-key-stop = { $key } to stop
dictation-ear-now = dictating with the { $ear } ear
dictation-ear-not-saved = dictating with { $ear }, but I could not remember it: { $why }
dictation-api-notice = your voice goes to { $provider } ({ $model }) to be transcribed; the text stays here and, if the transcription fails, the audio is kept for ten minutes in case you retry
dictation-server-notice = your voice goes to your server ({ $url }) and it transcribes it
dictation-no-key = no transcription key: set { $name } in the environment, or api_key in [dictation]
dictation-key-rejected = the transcription key is not accepted
dictation-network = the transcription dropped: { $why }
dictation-api-error = it could not be transcribed: { $why }
dictation-server-not-mode = dictation by the server needs server mode; you are in direct mode
dictation-retry-hint = /dictation retry tries again with the same audio
dictation-retry-none = there is no saved audio to retry
dictation-retry-unreadable = the saved audio could not be read: { $why }
dictation-retry-done = retried: { $words } words in the box
dictation-usage = dictation: on, off, local, api, server, retry, key or doctor; I do not know «{ $word }»

# What a model takes and can do, in the model picker's row. Capitalised because
# it heads the row's list.
model-capability-vision = Vision
model-capability-audio = Audio
model-capability-video = Video
model-capability-tools = Tools
model-capability-reasoning = Reasoning

# What `blazer agents watch` paints when it opens (the agent's header and its
# last steps) and the line that moves while nothing arrives.
agents-watch-name = name
agents-watch-state = state
agents-watch-model = model
agents-watch-folder = folder
agents-watch-context = context
agents-watch-context-window = { $used } of { $window } tokens ({ $percent }%)
agents-watch-context-count = { $used } tokens
agents-watch-spend = spend
agents-watch-now = now
agents-watch-recent = last { $count } steps
agents-watch-finished = «{ $name }» has already finished ({ $state }); there is nothing left to follow.
agents-watch-live = { $word }… { $seconds } s
agents-watch-nothing-new = nothing new
agents-watch-state-queued = queued
agents-watch-state-running = working
agents-watch-state-permission = waiting for permission
agents-watch-state-question = waiting for an answer
agents-watch-state-finished = finished
agents-watch-state-context = context full
agents-watch-state-budget = budget reached
agents-watch-state-error = error
agents-watch-state-stopped = stopped
agents-watch-state-crashed = crashed
