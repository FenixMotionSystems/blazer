# connector-hello

The smallest connector that works, in two languages: **Rust** with no
dependency at all, and **Python** with only the standard library. Copy either
one and change the names.

A connector is an MCP server. This one shows every layer of the
[`Conector Blazer v1` contract](../../docs/connectors.md):

| Layer | Where it is |
|---|---|
| 1. Plain MCP | `initialize`, `tools/list`, `tools/call`, `ping` |
| 2. Annotations | `"annotations": {"readOnlyHint": true}` on `hello`, `destructiveHint` on `note` |
| 3. The card | `_meta["dev.blazer/connector"]` in the initialize answer |
| 4. Instructions | the standard `instructions` field of the initialize answer |

## Run it

Python, over stdio — what Blazer does with a local connector:

```sh
python3 python/hello.py
```

Python, over HTTP — what a container somewhere does:

```sh
python3 python/hello.py --http 8080
```

Rust, over stdio (it builds itself; there is no `Cargo.toml` on purpose, so
this folder never becomes part of Blazer's workspace):

```sh
rustc -O rust/main.rs -o /tmp/hello
/tmp/hello
```

## Put it in `mcp.json`

`~/.blazer/mcp.json`, next to the servers you already have:

```json
{
  "mcpServers": {
    "hello": { "command": "python3", "args": ["/ruta/a/connector-hello/python/hello.py"] },
    "hello-http": { "type": "http", "url": "http://127.0.0.1:8080/mcp" }
  }
}
```

Then `/mcp reload` in the terminal interface, and `/extras` shows what it asks:
`note` asks every time (its card says so), `hello` only reads.

## What to change for your own

- The **card**: `id` in reverse-domain notation, your `version`, the names in
  Spanish and English, the tool lists. A card is optional and a broken one
  never stops your connector: Blazer drops what it cannot read and says so.
- The **tools**: keep the names stable, add arguments as optional, and declare
  the hints honestly. `always_ask` is for what a person should confirm every
  time.
- `untrusted_output` is for answers that are **not your words** — a page, an
  email, an issue written by someone else. `connector-hello` leaves the list
  out because everything it returns is its own text, and that is the whole
  point of the field: leave it out only when it is true.

## Test it against Blazer

```sh
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize"}' | python3 python/hello.py
blazer connector check "python3 /ruta/a/connector-hello/python/hello.py"
blazer connector check http://127.0.0.1:8080/mcp
```

`blazer connector check` connects, reads the card, checks the annotations and
the schemas, times the handshake and says in plain words what it found.

The integration test in `crates/blazer-mcp/tests/example_connector.rs` starts
this example by stdio and by HTTP and drives it like Blazer does.

## Licence

MIT OR Apache-2.0 — see [LICENSE](LICENSE). Blazer itself is AGPL-3.0; the
contract, this example and `blazer connector check` are published under the
permissive pair so anyone can write connectors, closed source included.
