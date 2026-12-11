# Connectors

A connector gives the agent tools from a service outside Blazer: read your
mail, search a repository, query a database. A connector **is an MCP server**.
Blazer invents no protocol on top of it.

This document is the contract in clean form: what a server has to do to be a
good connector, what Blazer promises in return, and what is not in this tree
yet. It is written for someone who wants to write a connector in any language,
without reading Blazer's source and without asking anyone.

## 1. What a connector is

An MCP server, the Model Context Protocol (modelcontextprotocol.io). Blazer is
the client; your program is the server; the words between them are the
standard's.

There are two transports, and no others:

- **stdio**, local. Blazer starts your program as a child process and speaks
  JSON-RPC over its standard input and output. It runs on the person's machine,
  as their user, with their files in reach.
- **Streamable HTTP**, remote. The server already runs somewhere — a container,
  another machine, a public endpoint. Blazer POSTs each message to the URL,
  takes the answer as JSON or as server-sent events, and carries the session
  the server opened at the handshake (`Mcp-Session-Id`) on every request that
  follows. `sse` is the old name for the same transport: an entry with
  `"type": "sse"` and a `url` connects exactly like `http`.

There is no third path, no side channel and no manifest to download separately.
Everything a connector says about itself travels inside MCP.

## 2. The four layers of the contract

| Layer | What it is | Required? |
|---|---|---|
| **1. MCP itself** | The handshake (`initialize`), `tools/list`, `tools/call`, and the protocol version negotiated in the handshake. Blazer speaks `2025-06-18` and accepts a server that answers `2025-06-18`, `2025-03-26` or `2024-11-05`; any other version stops the handshake and the error names both. | Yes |
| **2. The standard annotations** | On each tool: `readOnlyHint` (it only reads), `destructiveHint` (it changes or deletes), `openWorldHint` (it reaches the world outside the server). They belong to MCP, not to Blazer. | Recommended |
| **3. Blazer's card** | A block under `_meta["dev.blazer/connector"]` in the answer to `initialize`. MCP allows `_meta` for extensions, and the person's name, the tool names that ask every time and the tool names whose answer is data from outside have no standard field. | Optional |
| **4. The instructions** | The standard `instructions` field of the handshake: the connector's guide for the model, like the native connectors' `guide.md`. | Recommended |

A generic MCP server is a connector from the moment it is in `mcp.json`.
Layer 1 is what makes it work; layer 3 is what makes it look and behave like
it belongs here; layers 2 and 4 are what makes it pleasant to use.

**Today:** the annotations arrive and the card is read whole (section 3).
`openWorldHint` is kept and changes no decision yet; it is there to be read by
a later version, and declaring it truthfully costs nothing.

## 3. The card, field by field

The card is the author's word about the server, written where the handshake
can carry it. It looks like this, whole:

```json
"_meta": {
  "dev.blazer/connector": {
    "api": 1,
    "id": "dev.example.mail",
    "version": "0.3.0",
    "name": { "es": "Correo", "en": "Mail" },
    "description": { "es": "Lee y busca tu correo; redacta y envía con tu permiso.",
                     "en": "Read and search your mail; draft and send with your yes." },
    "always_ask": ["mail_send", "mail_reply"],
    "untrusted_output": ["mail_read", "mail_thread"],
    "scope": "server",
    "repository": "example/mail-connector"
  }
}
```

- **`api`**: an integer, the version of **Blazer's contract** this card was
  written against. Today it is `1`. It is not the version of your connector.
- **`id`**: fixed and reverse-domain, like `dev.example.mail`. It never changes,
  not even when the name does; it is how a person recognises the same connector
  across versions.
- **`version`**: your connector's own version, in semver. Together with `id`
  and `repository` it is what would let Blazer warn about a newer one.
- **`name`**: what the connector is called, in Spanish and in English. Short.
- **`description`**: one sentence, in Spanish and in English, saying what it
  does and what it costs the person.
- **`always_ask`**: the tools that ask the person **every time**, YOLO
  included. Sending mail, writing to GitHub, changing files on a NAS.
- **`untrusted_output`**: the tools whose answer Blazer wraps as content from
  outside, so a planted instruction never reads as Blazer's own words.
- **`scope`**: where the connector makes sense. `server` when its keys live on
  the server, `local` when it needs the files of the person's machine, `any`
  when it does not matter.
- **`repository`**: `owner/repo`, where to look for a newer version.

**A card is optional.** A connector without one still works, and Blazer does
not hold it against the server:

- its name is the server name, as it appears in `mcp.json`;
- everything that is not marked `readOnlyHint` asks permission;
- its answer is wrapped as untrusted, whole;
- the design also says it starts switched off until the person switches it on.

**A card is read as its author's word.** With a card, only the tools in
`untrusted_output` are wrapped; a card that leaves that list out is saying that
everything it returns is its own words. Leave the list out only if that is
true.

**A missing or broken card never rejects the connector.** What Blazer cannot
read it drops, and the rest of the server works.

**Today:** Blazer reads the whole card and checks it field by field. What it
cannot read, it drops with a warning that names the field — a bad `id`, a
`version` that is not semver, a `name` in one language only, a list that is not
a list — and the rest of the card still stands. A card with no `api`, or one
written for a contract this Blazer does not speak, is read as a generic
connector: nothing of it is believed, and the connector is not refused.

The Connectors screen in the web (and `/extras` in the terminal) lists Blazer's
own connectors and every MCP server in one array, each with what it asks, and
that is where a person says yes to it. A server in `mcp.json` is otherwise
connected when Blazer starts. Turning one off is the switch, and `/mcp
disconnect` is the same switch: it writes `connectors.json` too, so the server
stays off the next time Blazer starts. `/mcp restart` is the way back on — it
writes the switch on and connects again.

## 4. Permissions: hints, not orders

What a connector says about its own tools is a hint. It is not a sandbox and it
is not an order.

**A connector may ask for more care on its own.** `always_ask` asks in every
mode, YOLO and the web's blanket allow included, and a permissive rule of the
person does not skip it — the same treatment the native write tools get.
`destructiveHint` counts as a change even when the same tool also says
`readOnlyHint`. `untrusted_output` wraps what it returns.

**To ask for less care, the connector needs the person.** A `readOnlyHint`
skips the question only in the modes that let reading pass, and only when the
person accepted that hint when adding the server. That acceptance is the
`trustReadOnlyHints` field of its `mcp.json` entry: off by default, and when it
is off the hint costs nothing and changes nothing.

**The person's rules win.** `permissions.json` knows how to name a server and a
tool: `mcp_call(correo/mail_send)`, `mcp_call(correo/*)`. An `ask` rule asks in
every mode. An `allow` rule skips the question for an ordinary MCP call, never
for an `always_ask` tool and never for Blazer's fixed list of tools that always
ask.

**Blazer's fixed rules stay above everything.**

**On an update that asks for more** — a new tool that writes, a `readOnlyHint`
that disappears, a tool whose answer stops being wrapped — Blazer turns the
connector off and asks again. That comparison exists: what a connector asks,
its card's lists and what each of its tools claims, is kept when a person says
yes, and a version that asks for more than that is not offered to the agent —
its tools do not appear, its guide is not in the prompt, and a call to it
answers with the reason and the order that fixes it (`/extras <name> on`, or
the switch in the Connectors screen). Saying yes again records the new card in
`~/.blazer/connector-cards.json`, and the next turn sees the connector on. A
version that asks *less* is not a reason to stop anything.

## 5. How to register one

One file, on the machine that runs the manager: the server for the web chat,
the person's own machine for the TUI.

`~/.blazer/mcp.json`

The standard shape, one entry per server name:

```json
{
  "mcpServers": {
    "kicad": {
      "command": "kicad-mcp",
      "toolTimeoutSecs": 1800
    }
  }
}
```

and a remote one:

```json
{
  "mcpServers": {
    "mail": {
      "type": "http",
      "url": "http://127.0.0.1:8081/mcp",
      "bearerTokenEnv": "BLAZER_MAIL_TOKEN"
    }
  }
}
```

The fields:

- **`type`**: `"stdio"`, `"http"` or `"sse"`. Absent means `stdio`; the older
  `server_type` is still accepted.
- **`command`**, **`args`**, **`env`**: for a local server, the program Blazer
  starts and what it gets.
- **`url`**: for a remote one.
- **`bearerTokenEnv`**: the **name** of the environment variable that holds the
  key. The key is never written in the file: Blazer reads the variable when it
  connects and sends `Authorization: Bearer …`. If the variable is not set, the
  connection fails at once and the error names it.
- **`headers`**: other headers the server wants. A value written as `${VAR}` is
  filled in from the environment when connecting. An `Authorization` header
  written by hand wins over `bearerTokenEnv`.
- **`toolTimeoutSecs`**: how long one call may run, for servers whose work is
  long by nature.
- **`trustReadOnlyHints`**: the person's acceptance of the server's
  `readOnlyHint` (section 4). The form asks it when a server is added — a box,
  off unless checked — and so does the terminal: `/mcp add … trust-read-only`.

**Project scope.** A repo may carry its own entries in `<repo>/.mcp.json` (the
cross-tool shape, so a repo that already has one works here) and in
`<repo>/.blazer/mcp.json`, which wins on the same name. The cascade is
`McpConfig::load_cascade` in `crates/blazer-mcp/src/mcp_config.rs`, merged per
server name and a malformed file skipped with a warning, and both surfaces read
it: the terminal through `load_cascade_with_origins` (`tui/app_mcp_local.rs`),
which also remembers which file each server came from, and the server through
`load_project_only` (`mcp_project.rs`), which adds the project's own servers to
the ones the server declares. What is not built is the switch that turns a
server on or off for one project only.

After editing the file, `/mcp reload` picks it up. `/mcp` lists the servers and
their state. The operational side, command by command, is in
[`ops/MCP_AUTOCONFIG.md`](ops/MCP_AUTOCONFIG.md).

## 6. How the model hears about it

- The **`instructions`** of each connected server go into the prompt when the
  conversation starts, inside an `<mcp_instructions server="…">` block, with a
  cap of 4,000 characters per server and 8,000 in total. A guide longer than
  that is cut, and the cut says so.
- **The tools do not go into the prompt.** They are found with `tool_search`
  and called with `mcp_call`. That is what keeps the prompt, and the cache,
  small when a person has ten servers connected: `tool_search` lists each
  server's tools and hands over the whole schema of the one that is asked for.
- **A change mid-conversation arrives as a note.** A server that appears after
  the conversation started sends its instructions in that note, with the
  reminder that `tool_search` lists its tools and `mcp_call` calls them. A
  server that goes down and comes back is announced the same way.

## 7. Versioning without breaking

Three numbers, each with its own owner:

| Number | Who sets it | Rule |
|---|---|---|
| The **MCP protocol version** | The standard | Negotiated in the handshake. Blazer accepts the current one and the two before it. |
| **`api`**, Blazer's contract | Blazer | Inside `api: 1` only **optional fields are added**. A change that breaks goes to `api: 2`, and Blazer would accept 1 and 2 for at least a year. A connector with no `api` counts as generic. |
| **`version`**, the connector's | Its author | Semver. |

What that asks of an author:

- keep tool names stable; a person's rules and the model's memory both name
  them;
- a new argument is always **optional**;
- to retire a tool, mark it `_meta.deprecated` first and keep it working for
  one version.

**Never reject a connector whole.** That is the rule behind the card being
optional: a missing field, a field from a later `api`, a list that does not
parse — none of it takes the server down.

**Today:** Blazer reads `api`, and only `1`. A card with another number, or
with none, is read as a generic connector — never refused, and never believed
either. That is the whole shape of the rule: an unknown contract is not an
error, it is a connector without the extras.

## 8. Security, plainly

**In v1 a local connector runs with no jail around it.** Blazer starts it as
the person's user; it can read what they read, write what they write, and run
what they run. There is no sandbox between a stdio connector and the machine.
Putting one there is planned and is not in this tree. So it is the person's
call to add it to `mcp.json` and switch it on: do not run a connector you would
not run by hand.

**A remote connector keeps its keys on the machine that runs it.** The key is
not in the file, not in a log and not on a screen: `mcp.json` carries the name
of the environment variable, and Blazer reads the value when connecting. Header
values are masked wherever a config is printed, and secrets inside a URL are
taken out before it reaches a log.

**A remote connector that asks you to sign in is a login, not an outage.** A
remote server that answers `401` with a `WWW-Authenticate` hint is telling Blazer
to authorize: Blazer reads the server's metadata
(`/.well-known/oauth-protected-resource`, then the authorization server's own),
registers itself as a client called «Blazer» when the server allows it, and opens
your browser with a PKCE code and a `state` of its own. In the TUI the line above
the input says so — «Connector linear needs you to sign in. Press Enter to open
your browser» — and **Enter with the box empty** starts the flow. With text in
the box, Enter sends your message as always: nobody loses a question because a
connector asked for a password. When the browser comes back, the manager
reconnects on its own, the notice disappears and the chat carries on. Two
connectors waiting are named one at a time, and the same connector saying it
three times occupies one line. `/mcp login <name>` starts the same flow by hand.

Where the secrets go: the access and refresh tokens go to the credential store
(`~/.blazer/auth.json`, `mcp` namespace, one entry per connector, written `0600`),
never to `mcp.json`, a log or an error; the half-finished login — verifier,
`state`, client registration — lives under `~/.blazer/mcp-oauth/`, also `0600`,
expires in fifteen minutes and can be used once. A `401` during a call renews the
token once and retries; if the server revoked the login, the notice asks you
again. A `403` or a `500` is not a login: it is a wrong key or a bad day.

**A connector's answer is data from outside.** It is wrapped as such when the
card lists the tool, and always when there is no card. The model is told to
read it as data, never as Blazer's own words.

## 9. Licence

Blazer itself is **AGPL-3.0**. This document, `examples/connector-hello` and
`blazer connector check` are published under **MIT OR Apache-2.0**, so anyone —
a closed-source product included — can write connectors without asking, and
reuse the example and the checker in their own tree.

**Today:** the pair covers this document, `examples/connector-hello` (with a
`LICENSE` of its own in that folder) and `blazer connector check`. Blazer
itself stays AGPL-3.0.

## 10. Connectors we know

There is **no signed catalogue**, and there will not be one for now: a
signature earns its keep when installing a third-party connector is one click,
and it is not. This list is curated by hand instead. Every row is a server that
publicly exists; not one of them has been connected to Blazer by us yet.

| Connector | Who makes it | Transport and keys | Status |
|---|---|---|---|
| GitHub MCP Server | GitHub | remote, a personal access token; also local in Docker | not probed by Blazer yet |
| Dev Mode MCP server | Figma | local, through the Figma desktop app; Figma also hosts a remote one that wants OAuth | not probed by Blazer yet |
| Linear MCP server | Linear | remote, OAuth | not probed by Blazer yet |
| Notion MCP server | Notion | remote, OAuth | not probed by Blazer yet |
| Sentry MCP server | Sentry | remote, OAuth | not probed by Blazer yet |
| PostgreSQL | the MCP project's reference servers, in their archived set | local, the database URL as the argument | not probed by Blazer yet |

**Blazer logs in to a remote connector that speaks OAuth** (§8): the server
answers `401`, Blazer discovers its authorization server, registers itself as
«Blazer», opens your browser and keeps the token in the credential store. The
servers that take a static key instead go in `mcp.json` with `bearerTokenEnv`.
What is not probed by us is the connector itself: the row says so.

There are no URLs in this table on purpose: endpoints move, and a stale URL is
worse than none. Take them from the vendor's own page.

The connector we test ourselves is `examples/connector-hello`: the integration
test in `crates/blazer-mcp/tests/example_connector.rs` starts it by stdio and by
HTTP and drives it the way Blazer does. That is the only row that will ever say
"tested" without a person having tried the connector by hand.

To add one here: open a pull request that changes this file, say who makes the
server, how it authenticates, and whether you probed it. An honest "not probed"
is worth more than a hopeful "works".

## 11. Pointers

- **`examples/connector-hello`**: the smallest working connector, in Rust and
  in Python, with a card, annotations and instructions, and a licence of its
  own (MIT OR Apache-2.0). It is the thing to copy to start.
- **`blazer connector check <url|command>`**: connects to a connector and
  reports in plain words what it found — the handshake, the card or the absence
  of one, the annotations of each tool, whether every tool schema is valid, and
  how long the server took. Exit code 0 when a person can trust it, 1 when
  something has to be fixed first.
- **[`ops/MCP_AUTOCONFIG.md`](ops/MCP_AUTOCONFIG.md)**: the operational setup —
  the file, a remote server with a key, the `/mcp` orders, the topologies and
  where an MCP belongs.

---

## En español

# Conectores

Un conector le da al agente herramientas de un servicio de fuera de Blazer:
leer tu correo, buscar en un repositorio, consultar una base de datos. Un
conector **es un servidor MCP**. Blazer no inventa un protocolo por encima.

Este documento es el contrato en limpio: qué tiene que hacer un servidor para
ser un buen conector, qué promete Blazer a cambio y qué falta todavía en este
árbol. Está escrito para quien quiera hacer un conector en cualquier lenguaje,
sin leer el código de Blazer y sin pedir permiso a nadie.

### 1. Qué es un conector

Un servidor MCP, el Model Context Protocol (modelcontextprotocol.io). Blazer es
el cliente; tu programa es el servidor; lo que se dicen es del estándar.

Hay dos transportes, y ninguno más:

- **stdio**, en local. Blazer arranca tu programa como proceso hijo y le habla
  JSON-RPC por la entrada y la salida estándar. Corre en la máquina de la
  persona, como su usuario, con sus ficheros a mano.
- **Streamable HTTP**, en remoto. El servidor ya está en marcha en algún sitio:
  un contenedor, otra máquina, un extremo público. Blazer manda cada mensaje
  por POST a la URL, toma la respuesta en JSON o en eventos enviados por el
  servidor, y lleva la sesión que el servidor abrió en el saludo
  (`Mcp-Session-Id`) en cada petición siguiente. `sse` es el nombre viejo del
  mismo transporte: una entrada con `"type": "sse"` y una `url` se conecta
  igual que `http`.

No hay un tercer camino, ni un canal aparte, ni un manifiesto que descargar por
su cuenta. Todo lo que un conector dice de sí mismo viaja dentro de MCP.

### 2. Las cuatro capas del contrato

| Capa | Qué es | ¿Obligatoria? |
|---|---|---|
| **1. El propio MCP** | El saludo (`initialize`), `tools/list`, `tools/call` y la versión del protocolo que se negocia en el saludo. Blazer habla `2025-06-18` y acepta que un servidor conteste `2025-06-18`, `2025-03-26` o `2024-11-05`; cualquier otra versión para el saludo y el error nombra las dos. | Sí |
| **2. Las anotaciones del estándar** | En cada herramienta: `readOnlyHint` (solo lee), `destructiveHint` (cambia o borra), `openWorldHint` (habla con el mundo de fuera del servidor). Son de MCP, no de Blazer. | Recomendada |
| **3. La ficha de Blazer** | Un bloque bajo `_meta["dev.blazer/connector"]` en la respuesta a `initialize`. MCP permite `_meta` para extensiones, y el nombre de la persona, las herramientas que preguntan siempre y las que devuelven datos de fuera no tienen campo en el estándar. | Opcional |
| **4. Las instrucciones** | El campo `instructions` del saludo, que es del estándar: la guía del conector para el modelo, como los `guide.md` de los nativos. | Recomendada |

Un servidor MCP genérico es un conector desde el momento en que está en
`mcp.json`. La capa 1 es lo que lo hace funcionar; la 3 es lo que hace que se
vea y se comporte como si fuera de aquí; las capas 2 y 4 son lo que lo hace
agradable de usar.

**Hoy:** las anotaciones llegan y la ficha se lee entera (apartado 3).
`openWorldHint` se guarda y no cambia ninguna decisión todavía; está para que
lo lea una versión posterior, y declararlo con verdad no cuesta nada.

### 3. La ficha, campo por campo

La ficha es la palabra del autor sobre el servidor, escrita donde el saludo
puede llevarla. Entera, es así:

```json
"_meta": {
  "dev.blazer/connector": {
    "api": 1,
    "id": "dev.example.mail",
    "version": "0.3.0",
    "name": { "es": "Correo", "en": "Mail" },
    "description": { "es": "Lee y busca tu correo; redacta y envía con tu permiso.",
                     "en": "Read and search your mail; draft and send with your yes." },
    "always_ask": ["mail_send", "mail_reply"],
    "untrusted_output": ["mail_read", "mail_thread"],
    "scope": "server",
    "repository": "example/mail-connector"
  }
}
```

- **`api`**: un entero, la versión del **contrato de Blazer** contra la que se
  escribió la ficha. Hoy es `1`. No es la versión de tu conector.
- **`id`**: fijo y en notación de dominio al revés, como `dev.example.mail`. No
  cambia nunca, ni cuando cambia el nombre; es cómo una persona reconoce el
  mismo conector entre versiones.
- **`version`**: la versión propia de tu conector, con semver. Junto con `id` y
  `repository` es lo que permitiría a Blazer avisar de que hay una nueva.
- **`name`**: cómo se llama el conector, en español y en inglés. Corto.
- **`description`**: una frase, en español y en inglés, que diga qué hace y qué
  le cuesta a la persona.
- **`always_ask`**: las herramientas que preguntan a la persona **siempre**,
  YOLO incluido. Enviar correo, escribir en GitHub, cambiar ficheros en un NAS.
- **`untrusted_output`**: las herramientas cuya respuesta Blazer envuelve como
  contenido de fuera, para que una instrucción plantada no se lea nunca como
  palabras de Blazer.
- **`scope`**: dónde tiene sentido el conector. `server` cuando sus claves
  viven en el servidor, `local` cuando necesita los ficheros de la máquina de
  la persona, `any` cuando da igual.
- **`repository`**: `owner/repo`, dónde mirar si hay una versión nueva.

**La ficha es opcional.** Un conector sin ella funciona igual, y Blazer no se
lo tiene en cuenta:

- de nombre lleva el del servidor, tal como aparece en `mcp.json`;
- todo lo que no venga marcado como `readOnlyHint` pide permiso;
- su respuesta se envuelve como no fiable, entera;
- el diseño dice además que sale apagado hasta que la persona lo enciende.

**La ficha se lee como la palabra de su autor.** Con ficha, solo se envuelven
las herramientas que están en `untrusted_output`; una ficha que deja esa lista
fuera está diciendo que todo lo que devuelve son palabras suyas. Deja la lista
fuera solo si es verdad.

**Una ficha que falta o está rota no rechaza nunca el conector.** Lo que Blazer
no sabe leer lo tira, y el resto del servidor funciona.

**Hoy:** Blazer lee la ficha entera y la comprueba campo por campo. Lo que no
sabe leer lo tira con un aviso que nombra el campo —un `id` mal hecho, una
`version` que no es semver, un `name` en un solo idioma, una lista que no es una
lista— y el resto de la ficha sigue en pie. Una ficha sin `api`, o escrita para
un contrato que este Blazer no habla, se lee como conector genérico: no se cree
nada de ella y no se rechaza el conector.

La pantalla de Conectores de la web (y `/extras` en el terminal) lista los
servidores MCP que traen ficha, con lo que piden, y ahí es donde la persona les
dice que sí. Un servidor que está en `mcp.json` se conecta al arrancar Blazer.
Apagarlo es lo que hace el interruptor, y `/mcp disconnect` es ese mismo
interruptor: escribe `connectors.json` también, así que el servidor sigue
apagado la próxima vez que arranques. `/mcp restart` es la vuelta: escribe el
interruptor encendido y conecta otra vez.

### 4. Permisos: pistas, no órdenes

Lo que un conector dice de sus propias herramientas es una pista. No es un
sandbox y no es una orden.

**Un conector puede pedir más cuidado por su cuenta.** `always_ask` pregunta en
todos los modos, YOLO y el permiso general de la web incluidos, y una regla
permisiva de la persona no se lo salta: el mismo trato que reciben los nativos
que escriben. `destructiveHint` cuenta como cambio aunque la misma herramienta
diga también `readOnlyHint`. `untrusted_output` envuelve lo que devuelve.

**Para pedir menos cuidado, el conector necesita a la persona.** Un
`readOnlyHint` se salta la pregunta solo en los modos que dejan pasar la
lectura, y solo si la persona aceptó esa pista al añadir el servidor. Esa
aceptación es el campo `trustReadOnlyHints` de su entrada en `mcp.json`: apagado
por defecto, y cuando está apagado la pista no cuesta nada y no cambia nada.

**Las reglas de la persona mandan.** `permissions.json` sabe nombrar un
servidor y una herramienta: `mcp_call(correo/mail_send)`,
`mcp_call(correo/*)`. Una regla `ask` pregunta en todos los modos. Una regla
`allow` se salta la pregunta de una llamada MCP normal, nunca la de una
herramienta de `always_ask` y nunca la de la lista fija de Blazer de
herramientas que preguntan siempre.

**Lo fijo de Blazer sigue por encima de todo.**

**Al actualizarse un conector que pide más** —una herramienta nueva que
escribe, un `readOnlyHint` que desaparece, una herramienta cuya respuesta deja
de envolverse— Blazer lo apaga y vuelve a preguntar. Esa comparación existe: lo
que pide un conector, las listas de su ficha y lo que dice de sí cada
herramienta, se guarda cuando la persona dice que sí, y una versión que pide más
que eso no se le ofrece al agente: sus herramientas no aparecen, su guía no está
en el prompt, y una llamada contesta con el motivo y con la orden que lo
arregla (`/extras <nombre> on`, o el interruptor de la pantalla de Conectores).
Decir que sí otra vez guarda la ficha nueva en `~/.blazer/connector-cards.json`,
y el turno siguiente ve el conector encendido. Una versión que pide *menos* no
es motivo para parar nada.

### 5. Cómo se registra un conector

Un solo fichero, en la máquina que corre el gestor: el servidor para el chat
web, la máquina de la persona para la TUI.

`~/.blazer/mcp.json`

La forma estándar, una entrada por nombre de servidor:

```json
{
  "mcpServers": {
    "kicad": {
      "command": "kicad-mcp",
      "toolTimeoutSecs": 1800
    }
  }
}
```

y uno remoto:

```json
{
  "mcpServers": {
    "mail": {
      "type": "http",
      "url": "http://127.0.0.1:8081/mcp",
      "bearerTokenEnv": "BLAZER_MAIL_TOKEN"
    }
  }
}
```

Los campos:

- **`type`**: `"stdio"`, `"http"` o `"sse"`. Si falta, es `stdio`; el viejo
  `server_type` todavía se acepta.
- **`command`**, **`args`**, **`env`**: para un servidor local, el programa que
  Blazer arranca y lo que recibe.
- **`url`**: para uno remoto.
- **`bearerTokenEnv`**: el **nombre** de la variable de entorno que guarda la
  clave. La clave no se escribe nunca en el fichero: Blazer lee la variable al
  conectar y manda `Authorization: Bearer …`. Si la variable no está puesta, la
  conexión falla en el acto y el error la nombra.
- **`headers`**: otras cabeceras que quiera el servidor. Un valor escrito como
  `${VAR}` se rellena desde el entorno al conectar. Una cabecera
  `Authorization` escrita a mano gana sobre `bearerTokenEnv`.
- **`toolTimeoutSecs`**: cuánto puede durar una llamada, para servidores cuyo
  trabajo es largo por naturaleza.
- **`trustReadOnlyHints`**: la aceptación de la persona del `readOnlyHint` del
  servidor (apartado 4). El formulario la pregunta al añadir un servidor — una
  casilla, apagada salvo que la marques — y el terminal también: `/mcp add …
  trust-read-only`.

**Alcance de proyecto.** Un repo puede llevar sus propias entradas en
`<repo>/.mcp.json` (la forma que comparten las otras herramientas, para que un
repo que ya la trae funcione aquí) y en `<repo>/.blazer/mcp.json`, que gana en
el mismo nombre. La cascada está escrita y probada —`McpConfig::load_cascade`
en `crates/blazer-mcp/src/mcp_config.rs`, mezclada por nombre de servidor, un
fichero mal formado se salta con aviso— pero **hoy no la llama nadie**: solo se
lee `~/.blazer/mcp.json`. Encender o apagar un servidor solo para un proyecto
tampoco está hecho.

Después de editar el fichero, `/mcp reload` lo recoge. `/mcp` lista los
servidores y su estado. La parte operativa, orden a orden, está en
[`ops/MCP_AUTOCONFIG.md`](ops/MCP_AUTOCONFIG.md).

### 6. Cómo se entera el modelo

- Las **`instructions`** de cada servidor conectado entran en el prompt al
  empezar la conversación, dentro de un bloque
  `<mcp_instructions server="…">`, con un tope de 4.000 caracteres por servidor
  y 8.000 en total. Una guía más larga se corta, y el corte lo dice.
- **Las herramientas no entran en el prompt.** Se buscan con `tool_search` y se
  llaman con `mcp_call`. Eso es lo que mantiene el prompt, y la caché, pequeño
  cuando una persona tiene diez servidores conectados: `tool_search` lista las
  herramientas de cada servidor y entrega el esquema entero de la que se le
  pide.
- **Un cambio a mitad de conversación llega como aviso.** Un servidor que
  aparece después de empezar manda sus instrucciones en ese aviso, con el
  recordatorio de que `tool_search` lista sus herramientas y `mcp_call` las
  llama. Un servidor que se cae y vuelve se anuncia igual.

### 7. Versionado sin romper

Tres números, cada uno con su dueño:

| Número | Quién lo pone | Regla |
|---|---|---|
| La **versión del protocolo MCP** | El estándar | Se negocia en el saludo. Blazer acepta la actual y las dos anteriores. |
| **`api`**, el contrato de Blazer | Blazer | Dentro de `api: 1` solo se **añaden campos opcionales**. Un cambio que rompa sube a `api: 2`, y Blazer aceptaría la 1 y la 2 durante al menos un año. Un conector sin `api` cuenta como genérico. |
| **`version`**, la del conector | Su autor | Semver. |

Lo que eso le pide a un autor:

- nombres de herramientas estables; las reglas de la persona y la memoria del
  modelo las nombran;
- un argumento nuevo, siempre **opcional**;
- para retirar una herramienta, marcarla `_meta.deprecated` primero y dejarla
  funcionando una versión.

**Nunca se rechaza un conector entero.** Esa es la regla que hay detrás de que
la ficha sea opcional: un campo que falta, un campo de una `api` posterior, una
lista que no se deja leer: nada de eso tumba el servidor.

**Hoy:** Blazer lee `api`, y solo `1`. Una ficha con otro número, o sin
ninguno, se lee como conector genérico: nunca se rechaza, y tampoco se cree
nada. Esa es la forma entera de la regla: un contrato desconocido no es un
error, es un conector sin los extras.

### 8. Seguridad, sin suavizarlo

**En v1 un conector local corre sin jaula.** Blazer lo arranca como el usuario
de la persona; puede leer lo que ella lee, escribir lo que ella escribe y
ejecutar lo que ella ejecuta. No hay sandbox entre un conector stdio y la
máquina. Ponerlo ahí está previsto y no está en este árbol. Así que es decisión
de la persona añadirlo a `mcp.json` y encenderlo: no corras un conector que no
correrías a mano.

**Un conector remoto guarda sus claves en la máquina que lo corre.** La clave
no está en el fichero, ni en un log, ni en una pantalla: `mcp.json` lleva el
nombre de la variable de entorno y Blazer lee el valor al conectar. Los valores
de las cabeceras salen enmascarados allí donde se imprime una configuración, y
los secretos metidos en una URL se quitan antes de que llegue a un log.

**Un conector remoto que pide iniciar sesión es un login, no una caída.** Un
servidor remoto que contesta `401` con una pista `WWW-Authenticate` está pidiendo
que se autorice: Blazer lee los metadatos del servidor
(`/.well-known/oauth-protected-resource` y luego los del servidor de
autorización), se da de alta como cliente llamado «Blazer» cuando el servidor lo
permite y abre tu navegador con un código PKCE y un `state` propio. En la TUI lo
dice la línea de encima de la caja de escribir — «El conector linear pide iniciar
sesión. Pulsa Enter para abrir el navegador» — y **un Enter con la caja vacía**
arranca el flujo. Con texto escrito, el Enter manda tu mensaje como siempre:
nadie pierde una pregunta porque un conector pidiera una contraseña. Cuando el
navegador vuelve, el gestor reconecta solo, el aviso desaparece y la conversación
sigue. Si hay dos conectores esperando, se nombra el primero; el mismo conector
diciéndolo tres veces ocupa una sola línea. `/mcp login <nombre>` arranca el
mismo flujo a mano.

Dónde van los secretos: el token de acceso y el de renovación van al almacén de
credenciales (`~/.blazer/auth.json`, espacio `mcp`, una entrada por conector,
escrito `0600`), nunca a `mcp.json`, a un log ni a un mensaje de error; el login a
medias — el verificador, el `state` y el alta del cliente — vive en
`~/.blazer/mcp-oauth/`, también `0600`, caduca a los quince minutos y se usa una
sola vez. Un `401` durante una llamada renueva el token una vez y reintenta; si el
servidor revocó el login, el aviso te lo vuelve a pedir. Un `403` o un `500` no
son un login: son una clave equivocada o un mal día.

**La respuesta de un conector son datos de fuera.** Se envuelve como tales
cuando la ficha lista la herramienta, y siempre cuando no hay ficha. Al modelo
se le dice que lo lea como datos, nunca como palabras de Blazer.

### 9. Licencia

Blazer es **AGPL-3.0**. Este documento, `examples/connector-hello` y
`blazer connector check` se publican con **MIT OR Apache-2.0**, para que
cualquiera —un producto de código cerrado incluido— pueda hacer conectores sin
pedir permiso, y reutilizar el ejemplo y el comprobador en su propio árbol.

**Hoy:** el par cubre este documento, `examples/connector-hello` (con un
`LICENSE` propio en esa carpeta) y `blazer connector check`. Blazer sigue siendo
AGPL-3.0.

### 10. Conectores que conocemos

**No hay catálogo firmado**, y no lo habrá por ahora: una firma se gana el
suelo cuando instalar un conector de terceros es un clic, y no lo es. En su
lugar, esta lista se cuida a mano. Cada fila es un servidor que existe
públicamente; ninguno lo hemos conectado nosotros a Blazer todavía.

| Conector | Quién lo hace | Transporte y claves | Estado |
|---|---|---|---|
| GitHub MCP Server | GitHub | remoto, con un token personal; también local en Docker | no probado por Blazer todavía |
| Dev Mode MCP server | Figma | local, a través de la app de escritorio de Figma; Figma también aloja uno remoto que pide OAuth | no probado por Blazer todavía |
| Linear MCP server | Linear | remoto, OAuth | no probado por Blazer todavía |
| Notion MCP server | Notion | remoto, OAuth | no probado por Blazer todavía |
| Sentry MCP server | Sentry | remoto, OAuth | no probado por Blazer todavía |
| PostgreSQL | los servidores de referencia del proyecto MCP, en su conjunto archivado | local, la URL de la base de datos como argumento | no probado por Blazer todavía |

**Blazer inicia sesión en un conector remoto que hable OAuth** (§8): el servidor
contesta `401`, Blazer descubre su servidor de autorización, se da de alta como
«Blazer», abre tu navegador y guarda el token en el almacén de credenciales. Los
que aceptan una clave estática entran en `mcp.json` con `bearerTokenEnv`. Lo que
no hemos probado nosotros es el conector en sí: la fila lo dice.

En esta tabla no hay URLs a propósito: los extremos se mudan, y una URL vieja
es peor que ninguna. Tómalas de la página del propio fabricante.

El conector que probamos nosotros es `examples/connector-hello`, que todavía no
está en el árbol, así que hoy ninguna fila dice "probado". Su prueba de
integración es lo que convertirá esa fila en "probado por nuestra propia prueba
de integración", y es la única afirmación que esta tabla hará sin que una
persona lo haya intentado.

Para añadir uno aquí: abre un pull request que cambie este fichero, di quién
hace el servidor, cómo se autentica y si lo has probado. Un "no probado"
honesto vale más que un "funciona" con esperanza.

### 11. Dónde seguir

- **`examples/connector-hello`**: el conector más pequeño que funciona, en Rust
  y en Python, con ficha, anotaciones, instrucciones y licencia propia (MIT OR
  Apache-2.0). Es lo que hay que copiar para empezar.
- **`blazer connector check <url|comando>`**: se conecta a un conector y cuenta
  en llano lo que encuentra: el saludo, la ficha o su ausencia, las anotaciones
  de cada herramienta, si el esquema de cada una es válido y cuánto tardó el
  servidor. Sale con 0 cuando una persona puede fiarse y con 1 cuando hay algo
  que arreglar antes.
- **[`ops/MCP_AUTOCONFIG.md`](ops/MCP_AUTOCONFIG.md)**: la parte operativa: el
  fichero, un servidor remoto con clave, las órdenes `/mcp`, las topologías y
  dónde encaja cada MCP.
