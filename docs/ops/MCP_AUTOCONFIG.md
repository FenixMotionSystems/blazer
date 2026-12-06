# MCP configuration

Blazer's main interface is the TUI, and the quickest way to configure MCP is a
slash command from it. The same `mcp.json` is read by `blazer-server` for the
web chat, so the file lives on the machine that runs the manager: the server
for the web, your own machine for the TUI.

## What the runtime does today

- `stdio`: supported end to end. Blazer starts the server as a child process
  and talks to it over the standard input and output.
- `http`: supported end to end, with the protocol's **Streamable HTTP**
  transport: one POST per message, the answer in JSON or in server-sent
  events, and the session the server opens in the handshake (`Mcp-Session-Id`)
  travelling back on every request after it.
- `sse`: the old name for the same remote transport, accepted as it is: an
  entry with `"type": "sse"` and a `url` connects exactly like `http`.

A remote server is supervised like a local one: when it stops answering the
call fails, the chat is told that it went down, and the manager retries with a
growing wait; when it comes back, the chat is told that too.

**OAuth is in, for a remote server that asks for it.** When the server answers
`401` with a `WWW-Authenticate` hint, Blazer reads the protected-resource and
authorization-server metadata (`/.well-known/oauth-protected-resource`, then
`oauth-authorization-server` or `openid-configuration`), registers itself as a
client called «Blazer» through dynamic registration (RFC 7591) when the server
allows it, and runs the authorization-code flow with PKCE and `state`. The
browser comes back to `http://127.0.0.1:<free port>/callback` in the TUI, and to
`/api/mcp/oauth/callback` in the web. Nothing has to be configured to try it.

### When a connector asks you to sign in

In the TUI the request is a line of its own above the input, where a message
you were writing cannot hide it:

```text
Connector linear needs you to sign in. Press Enter to open your browser.
```

- **Enter with the box empty** starts the login and opens the browser. With text
  in the box, Enter sends the message as always.
- When the browser comes back, the manager reconnects the server by itself and
  the line goes away; a toast says it recovered. Nothing else to press.
- Two connectors waiting are named one at a time, in the order they asked; the
  same connector three times is still one line.
- `/mcp login <name>` starts the same flow by hand, for a server that has not
  asked yet or whose notice you dismissed by reconnecting.
- In the web, Settings → MCP shows the same request and offers the same sign-in.

Where it lands on disk: the access and refresh tokens go to the credential store
(`~/.blazer/auth.json`, namespace `mcp`, one entry per server, `0600`) — not to
`mcp.json`, not to a log, not to an error. The half-finished login (PKCE
verifier, `state`, client registration) lives in `~/.blazer/mcp-oauth/`, also
`0600`, and expires after fifteen minutes, once.

A `401` in the middle of a call renews the token once with the refresh token,
opens a new connection and retries once. If that is impossible — no refresh
token, the server revoked the grant — the token is dropped and the sign-in
notice comes back. Only `401` walks this path: a `403` is a wrong key and a
`500` is a server having a bad day.

#### An `oauth` block, when the server will not register clients

Dynamic registration is not mandatory, and a server that refuses it needs to be
told which client is asking. That is the only reason for this block; it is not
what turns the login on:

```json
{
  "mcpServers": {
    "linear": {
      "type": "http",
      "url": "https://mcp.example.com/mcp",
      "oauth": { "clientId": "the-id-the-server-gave-you" }
    }
  }
}
```

`clientSecret` and `scopes` are optional and only for the servers that want
them; `"oauth": {}` is the empty form, and an entry without the block still
logs in if the server registers dynamically.

## A remote server with a key

The key is **not written into `mcp.json`**. What is written is the name of the
environment variable that holds it, and Blazer reads it when connecting:

```json
{
  "mcpServers": {
    "mail": {
      "type": "http",
      "url": "http://127.0.0.1:8081/mcp",
      "bearerTokenEnv": "BLAZER_MAIL_MCP_KEY"
    }
  }
}
```

What that means:

- when connecting, Blazer reads `BLAZER_MAIL_MCP_KEY` from the environment of
  the process that talks to the server (`blazer-server` for the web, your own
  shell for the TUI) and sends `Authorization: Bearer <value>` on every
  request;
- if the variable is not set, the connection fails at once and the error names
  it, instead of sending the request without a key and getting a bare 401;
- the value is **never** written into the file, and it reaches no log, no API
  answer and no screen: the saved configuration carries the name of the
  variable, and everything printed shows the header values masked.

In the web (Settings → MCP) the form asks for the name and, when the server is
remote, the URL and **the variable of the key** — never the key itself.

### Other headers

For a server that wants a different header instead of `Authorization`, or as
well as it:

```json
{
  "mcpServers": {
    "private": {
      "type": "http",
      "url": "https://mcp.example.com/mcp",
      "headers": { "X-Api-Key": "${BLAZER_PRIVATE_MCP_KEY}" }
    }
  }
}
```

`${VAR}` inside a header is filled in when connecting, so the value still does
not live in the file. An `Authorization` header written by hand wins over
`bearerTokenEnv`.

### What a server says about its tools

The MCP standard lets each tool carry annotations — `readOnlyHint`,
`destructiveHint`, `openWorldHint` — and a connector made for Blazer can add a
card in the handshake's `_meta`, under `dev.blazer/connector`, naming the tools
in `always_ask`.

Blazer treats a server's word as a hint, not an order:

- `destructiveHint`, or no annotation at all, means the call asks the person, as
  every `mcp_call` did before.
- `always_ask` in the card means a person says yes to that tool **every** time,
  YOLO and the web's blanket allow included.
- `readOnlyHint` skips the question only in the modes that let reading pass, and
  only when the person accepted the hint when switching that server on. That
  acceptance is a field of the entry, off unless it is written:

```json
{
  "mcpServers": {
    "correo": {
      "type": "http",
      "url": "http://127.0.0.1:8081/mcp",
      "bearerTokenEnv": "BLAZER_MAIL_TOKEN",
      "trustReadOnlyHints": true
    }
  }
}
```

With it off — the default — a read-only hint costs nothing and changes nothing;
the call asks like any other. The web form keeps the flag as it was when it
saves an entry, and does not offer it yet: that switch belongs to the screen
that shows what a connector asks for, which is not built.

### Checking it

Add the entry from the web (Settings → MCP: name, URL and the variable of the
key), or by hand in `~/.blazer/mcp.json` on the machine that runs the manager,
followed by `/mcp reload`. When the TUI is connected to a server,
`/mcp add http <name> <url>` writes the entry with its `url` and no key; the
variable is always added by hand (or from the web form).

```text
/mcp add http mail http://127.0.0.1:8081/mcp
/mcp connect mail
/mcp
```

`/mcp` lists the servers and their state; `/mcp connect` and `/mcp restart`
work on one of them; `/mcp file` prints the path of the file being read.

## MCP topologies we want to support

Not every MCP belongs in the same place:

- **Server-side MCP**: good for shared, headless, light services. Examples:
  docs, GitHub, search engines, indexers, backend automations, server
  utilities.
- **Client-side / app-local MCP**: better when they depend on heavy software or
  a local UI. Examples: KiCad, CAD, DCC, creative tools, local browser
  automation, integration with apps installed on the machine.

Rule of thumb:

- if the MCP depends on a binary or service that makes sense on the shared
  host, it can live in `blazer-server`;
- if the MCP depends on large software installed on the person's machine, or on
  a local graphical session, it belongs in the **core embedded in the client**
  (TUI/Tauri), not in the remote server.

Today both sides are covered:

- `stdio` local for client-side MCPs;
- `stdio` headless for server-side MCPs that install their binary;
- `http` for a server that already runs somewhere else (another container, a
  public endpoint), which is the shape a connector takes.

## Config path

The persistent configuration lives in:

`~/.blazer/mcp.json`

## Recommended commands

- `/mcp`
- `/mcp registry`
- `/mcp file`
- `/mcp reload`
- `/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]`
- `/mcp add http <name> <url>`
- `/mcp add sse <name> <url>`
- `/mcp remove <name>`
- `/mcp connect <name>`
- `/mcp disconnect <name>`
- `/mcp restart <name>`
- `/mcp login <name>` — start the OAuth sign-in of a remote server
- `/mcp resources [name]`
- `/mcp prompts [name]`

## Examples

```text
/mcp add stdio fs npx your-mcp-server /path/to/project
/mcp add stdio github uvx your-mcp-server --env GITHUB_TOKEN=xxx
/mcp add http docs https://mcp.example.com/mcp
/mcp add sse legacy https://mcp.example.com/sse
/mcp reload
```

## Guidance for agents

If the user asks you to add a new MCP:

1. Call `host_capabilities("mcp")` to see the config path, the available
   documentation and the supported syntax.
2. If the user is working in the TUI, prefer telling them about, or using,
   `/mcp add ...`.
3. If you are in an environment with file tools and the user wants it prepared
   for them, you may edit `~/.blazer/mcp.json` directly.
4. After editing the JSON by hand, apply the change with `/mcp reload`.

## Minimal format

```json
{
  "mcpServers": {
    "example": {
      "type": "stdio",
      "command": "npx",
      "args": ["your-mcp-server"]
    }
  }
}
```

`type` is the key the ecosystem writes; the older `server_type` is still
accepted, and an entry without either is a `stdio` server. For a remote
transport use `"type": "http"` (or `"sse"`, its old name) together with `url`,
and add `bearerTokenEnv` (or `headers`) when the server wants a key.
`toolTimeoutSecs` gives one server a longer limit for a single call.

## A fake server, for testing

Any server that speaks Streamable HTTP will do. For a test that depends on
nobody, twenty lines of `axum` or `express` answering `initialize`,
`tools/list` and `tools/call` are enough: it is exactly what the tests in
`crates/blazer-mcp` (`src/http_transport_tests.rs`) do — they raise theirs on a
free port inside the test itself and touch no real service.
