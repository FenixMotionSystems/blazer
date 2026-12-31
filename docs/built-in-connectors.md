# Built-in connectors

Blazer ships with six connectors that need no MCP server: **YouTube**,
**Storage / NAS**, **Contacts**, **GitHub**, **Figma** and **Mail**. Together
they are thirteen tools. They are compiled in, they are **off until you switch
them on**, and they run in the agent's process: your machine in direct mode, the
server when the TUI is linked to one.

This page is the catalogue: what each one does, what it needs, and how it
differs from the MCP servers you add yourself ([`connectors.md`](connectors.md)
is that contract).

## The catalogue

| Id | Name | Tools | What it is for |
|---|---|---|---|
| `youtube` | YouTube | `youtube_search`, `youtube_inspect`, `youtube_frames` | Search videos, read chapters, description links and a timestamped transcript, grab frames |
| `storage` | Storage / NAS | `storage_read`, `storage_write` | Browse, search, read and manage files on a local or mounted NAS, WebDAV, or an rclone remote |
| `contacts` | Contacts | `contacts_read`, `contacts_write` | Resolve a name, alias, role or organization to an address; import and export vCard |
| `github` | GitHub | `github_read`, `github_write` | Inspect repositories, issues, pull requests, diffs, Actions runs and files; open issues, PRs and comments |
| `figma` | Figma | `figma_inspect`, `figma_export` | Inspect a design's nodes, auto-layout, hex colours and type; export frames as PNG or SVG |
| `mail` | Mail | `mail_read`, `mail_write` | List, search and read mail and threads; draft, reply, archive, pin |

The registry is `CONNECTORS` in `crates/blazer-common/src/connectors.rs`; a tool
only ever sees the tools of the connectors that are on.

**Three of the four write tools ask a person every time.** `storage_write`,
`github_write` and `mail_write` are on the always-ask list
(`always_requires_approval` in `crates/blazer-core/src/agent/mod.rs`), which is
checked before the permission mode: they ask in `chat`, in `auto` and in YOLO,
on the TUI and on the web, and no `allow` rule skips the question.

**`contacts_write` asks in `auto` and passes in YOLO** (decided 13-12-2026:
«en YOLO no pregunta, en `auto` sí; YOLO es YOLO»). The address book is your own
`contacts.json` on your own machine, so the mode that asks nothing asks nothing
here either; the mode whose promise is that high work is looked at keeps the
question, and a sub-agent is still refused it — nobody there can say yes.

## YouTube

No API key and no account: it drives `yt-dlp`, which has to be on `PATH`
(`BLAZER_YTDLP_BIN` names another binary). Frames also need `ffmpeg`
(`BLAZER_FFMPEG_BIN`).

| Tool | What you get |
|---|---|
| `youtube_search` | Up to 5 results by default, 10 at most; a `queries` array searches up to four strings in one call, and `sort` takes `relevance` or `date` |
| `youtube_inspect` | Title, channel, dates, chapters, up to 25 links from the description, the description itself (cut at 1 200 characters) and the transcript with `[mm:ss]` marks. Past `max_chars` (12 000 by default) the whole thing is written to a file and the answer carries its path. Optional extras, off by default: `include_comments` (`max_comments`, 20 by default, 100 at most), `include_channel_videos` and `include_playlists` (caps of 10, 30 at most) list the channel around the video, `include_formats` (`max_formats`, 60 by default) lists qualities and codecs, `list_languages` lists every subtitle track and `transcript_source` (`best`/`manual`/`auto`) picks the track kind. A capped section says how much is missing and which parameter raises the cap |
| `youtube_frames` | One PNG per timestamp, one to six per call — seven is an error, not a truncation. Frames are attached to the next model that sees images |

## Storage / NAS

`storage_read` lists, searches, reads and stages files; `storage_write` saves,
uploads, creates folders, moves, copies and deletes. A remote is one of three
drivers:

```json
{
  "default_remote": "nas",
  "remotes": {
    "nas":    { "type": "local",  "path": "/mnt/nas", "read_only": false },
    "corpus": { "type": "webdav", "url": "https://cloud.example.com/dav",
                "username": "me", "password_env": "MY_DAV_PASSWORD" },
    "drive":  { "type": "rclone", "remote": "gdrive:" }
  }
}
```

The file is `~/.blazer/storage.json` (`BLAZER_STORAGE_CONFIG`). Three
environment variables register a remote with no file at all:
`BLAZER_NAS_DIR` (or `BLAZER_STORAGE_DIR`) as `nas`, `BLAZER_WEBDAV_URL` with
`BLAZER_WEBDAV_USER`, `BLAZER_WEBDAV_PASSWORD` or `BLAZER_WEBDAV_TOKEN` as
`webdav`, and `BLAZER_RCLONE_REMOTE` as `cloud`. rclone uses the person's own
rclone configuration.

A remote marked `"read_only": true` refuses every write with a sentence that
names it, and a delete of a non-empty folder needs `recursive`. Files the agent
stages come back as a `path:` line, which is what a vision model receives.

## Contacts

Reads and writes `~/.blazer/contacts.json` (`BLAZER_CONTACTS_PATH`). Search
matches every word of the query against the id, name, aliases, addresses,
phones, organization, role, tags and notes. `contacts_read` also exports vCard
3.0; `contacts_write` imports a `.vcf` file, adding and updating by id, name or
address without duplicating anybody.

## GitHub

Works without a token for public data and needs one for anything else. The
token is looked up in this order: `GITHUB_TOKEN`, `GH_TOKEN`,
`BLAZER_GITHUB_TOKEN`, then a `github`, `github_token` or `gh` entry in the
`connectors` namespace of the credential store, then `gh auth token`.
`BLAZER_GITHUB_API_URL` points the connector at another API (an enterprise
install, a test double).

`github_read` takes `limit` (15 by default, 50 at most) and a `max_chars` on the
diffs and file bodies. With no `repo`, it reads the workspace's own `origin`
remote. `github_write` refuses without a token, by name.

## Figma

Needs a personal access token: `FIGMA_TOKEN`, `FIGMA_API_KEY` or
`BLAZER_FIGMA_TOKEN`, or a `figma` / `figma_token` entry in the `connectors`
namespace of the credential store. `BLAZER_FIGMA_API_URL` overrides the
endpoint.

`figma_inspect` walks a file or a set of nodes with a `depth` of 1 to 8, and
stops at 60 children per node and 40 comments. `figma_export` renders one to six
nodes as `png`, `svg` or `jpg` at a scale of 0.5 to 4, and each render comes back
as a `path:` line for vision.

## Mail

Two drivers. A **hub** — any mail bridge that answers its API — is reached over HTTP and its
account carries `endpoint` and `token_env`; anything else is the **local JSON
store** at `~/.blazer/mail_store.json` (`BLAZER_MAIL_STORE_PATH`).
`BLAZER_MAIL_HUB_URL` alone registers an account called `hub`.

```json
{
  "accounts": [
    { "id": "hub", "driver": "hub", "email": "me@example.com",
      "endpoint": "https://mail.example.com", "token_env": "MAIL_TOKEN" },
    { "id": "local", "driver": "local" }
  ]
}
```

`~/.blazer/mail.json` is that file. `mail_read` lists, searches, reads a message
or a thread, and lists attachments with their OCR text. Every body comes wrapped
in `<untrusted_email_content …>`: mail is something a stranger wrote, and the
agent is told so.

`mail_write` drafts, replies, archives, marks read or unread, pins, unpins, asks
the hub to poll and asks for a digest. On the local store there is no outgoing
mail: `send` saves the message to `OUTBOX` and the answer says in so many words
that **it was not sent**.

The hub's token comes from `BLAZER_MAIL_HUB_TOKEN` (or the account's own
`token_env`), then from a `mail_hub`, `mail-hub` or `mail` entry in the
`connectors` namespace of the credential store.

## Where a token goes

One place, and it is the credential store: `~/.blazer/auth.json` (`BLAZER_AUTH_FILE`
moves it), under `namespaces.connectors`, one entry per connector, written
`0600` — the same shape the MCP logins use with their own `mcp` namespace. The
TUI files it for you: `/key github` and `/key figma` land there. An entry under
`namespaces.shared` is read too, because a token filed as shared belongs to
every surface of the machine. A hand-written file with a bare `"github": "…"`
at the root keeps working, but nothing writes it.

```json
{
  "namespaces": {
    "connectors": {
      "github": { "type": "api_key", "key": "ghp_…" },
      "figma":  { "type": "api_key", "key": "figd_…" }
    }
  }
}
```

Environment variables win over the store, so a shell that exports
`GITHUB_TOKEN` keeps using it.

## Switching one on

Three ways, one file:

```text
/extras                      # what is on, and what each one is
/extras youtube on           # by id, or by name
/extras mail off
```

| Where | How |
|---|---|
| TUI | `/extras` (also `/ext`, `/conectores`, `/connectors`), then `/extras <id\|name> on` or `off`. `on`/`off`, `encender`/`apagar`, `enable`/`disable`, `true`/`false` all work |
| Web | Settings → **Connectors**: one switch per row, native and MCP in one list |
| File | `~/.blazer/connectors.json` (`BLAZER_CONNECTORS_FILE`): `{"enabled": {"youtube": true}}` |

A connector missing from the file is **off**. A call to a tool of a connector
that is off is refused by name — the tool is not in the prompt, and the answer
tells the model which connector it belongs to and which file the switches were
read from. Switching one on mid-conversation reaches the agent as a note on the
next turn, listing the tools it just gained.

**Each host has its own file.** The TUI reads its own `connectors.json`, the
server reads its own, and they are never synced: a connector can be on in the
web and off in the terminal. That is why the refusal names the path it read.

## Where the tools run

| Surface | Where these tools run |
|---|---|
| TUI, direct mode | In the TUI process, on your machine |
| TUI, server mode | On the server, through `POST /api/tools/execute`: they are server-side tools (`ToolType::is_server_side`), so the keys stay there |
| Web chat | In `blazer-server`; the sandboxed shell is `blazer-runner` |
| Coder job | In `blazer-server` |

`youtube_frames` is the exception in spirit: it prefers to extract the frames
where they will be seen, so the `path:` it returns is one the vision model can
read.

## Permissions

Three of the write tools ask for your yes in **every** mode, YOLO and the web's
blanket allow included: `storage_write`, `github_write` and `mail_write`. They
change the outside world — a file on the NAS, a repository, somebody's inbox —
and nothing leaves without the person saying so.

**The address book is the fourth, with one exception** (decided 13-12-2026):
`contacts_write` asks in `auto` — the mode whose promise is that high work is
looked at — and passes in YOLO, the mode that asks nothing, because the file is
the person's own `contacts.json` on their own machine. The other modes still
ask, `plan` refuses the write, and a sub-agent is refused it because nobody
there can say yes.

The read tools are read-only tools, so the permission modes treat them as such:
they pass in Plan, and they ask in Ask. Everything else follows
[`permissions.md`](permissions.md).

A rule names the tool, with no pattern — a connector tool has no subject to
match on:

```json
{ "allow": ["github_read", "youtube_inspect"], "ask": ["storage_write"] }
```

The aliases are accepted, so `gh_read`, `nas_write`, `email_read`,
`contact_search` and `figma_render` mean the same tools.

## Built-in connectors and MCP

They are two ways to give the agent tools for an outside service, and they end
up in the same list.

| | Built-in connectors | MCP servers |
|---|---|---|
| Who wrote the tools | Blazer | You, or whoever wrote the server |
| Configured in | `~/.blazer/connectors.json` | `~/.blazer/mcp.json` |
| How the model calls them | One tool per action (`github_read`, `mail_write`…) | One tool, `mcp_call`, with `server_name`, `tool_name` and `arguments` |
| What they may do | Fixed, compiled in, annotated by Blazer | Whatever the server says, read from its MCP annotations and its card ([`connectors.md`](connectors.md)) |
| Credentials | The environment or the config file of the host that runs them | The server's own, wherever it lives |
| Switched on and off | The same list, the same switch, in `/extras` and in Settings → **Connectors** | The same list, the same switch |
| Where they execute | In the agent's process; linked to a server, the server's, so the keys stay there | Where the connector lives: local for a stdio server, the server for its own |

A permission rule sees the difference: a built-in tool is named by its own name,
an MCP call is `mcp_call(server/tool)`.

## See also

- [`connectors.md`](connectors.md) — the MCP contract: transports, annotations,
  the card and the instructions
- [`ops/MCP_AUTOCONFIG.md`](ops/MCP_AUTOCONFIG.md) — setting MCP servers up
- [`permissions.md`](permissions.md) — the modes, the rules and the reviewer
- [`web.md`](web.md) — the Connectors screen
