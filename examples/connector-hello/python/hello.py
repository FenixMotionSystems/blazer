#!/usr/bin/env python3
"""connector-hello: the smallest useful Blazer connector.

An MCP server, written with nothing but the standard library, that shows every
layer of the "Conector Blazer v1" contract:

  1. plain MCP          initialize, tools/list, tools/call, ping
  2. annotations        readOnlyHint on the tool that only reads
  3. the card           _meta["dev.blazer/connector"] in the initialize answer
  4. instructions       the guide the model reads when the conversation starts

Run it over stdio (what Blazer does for a local connector):

    python3 hello.py

or over HTTP (what a container somewhere does):

    python3 hello.py --http 8080
    # then: {"type": "http", "url": "http://127.0.0.1:8080/mcp"} in mcp.json

The whole contract is in docs/connectors.md. This file is MIT OR Apache-2.0:
copy it and change the names.
"""

import json
import sys

PROTOCOL_VERSION = "2025-06-18"

INSTRUCTIONS = (
    "connector-hello greets people and keeps short notes. Use `hello` to greet "
    "someone by name and `note` to keep a line for later."
)

CARD = {
    "api": 1,
    "id": "dev.blazer.hello",
    "version": "0.1.0",
    "name": {"es": "Hola", "en": "Hello"},
    "description": {
        "es": "Saluda por tu nombre y guarda notas cortas. El conector más pequeño que funciona.",
        "en": "Greets you by name and keeps short notes. The smallest connector that works.",
    },
    "always_ask": ["note"],
    "scope": "local",
    "repository": "FenixMotionSystems/blazer",
}

TOOLS = [
    {
        "name": "hello",
        "description": "Greets someone by name. Reads nothing and changes nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {"name": {"type": "string", "description": "Who to greet."}},
            "required": ["name"],
        },
        # The standard's hint: this tool only reads. A person who accepted the
        # hint is not asked before it runs.
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "note",
        "description": "Keeps one line in a list and answers with the whole list.",
        "inputSchema": {
            "type": "object",
            "properties": {"line": {"type": "string", "description": "What to keep."}},
            "required": ["line"],
        },
        # It changes something, and the card says it asks every time: the
        # strongest of the two, because a hint is never an order.
        "annotations": {"destructiveHint": True},
    },
]

NOTES = []


def answer(request):
    """The JSON-RPC answer to one message, or None for a notification."""
    method = request.get("method")
    request_id = request.get("id")
    if method == "initialize":
        return {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "connector-hello", "version": "0.1.0"},
            "instructions": INSTRUCTIONS,
            "_meta": {"dev.blazer/connector": CARD},
        }
    if method == "tools/list":
        return {"tools": TOOLS}
    if method == "tools/call":
        params = request.get("params") or {}
        name = params.get("name")
        arguments = params.get("arguments") or {}
        if name == "hello":
            who = arguments.get("name") or "mundo"
            return {"content": [{"type": "text", "text": f"Hola, {who}."}], "isError": False}
        if name == "note":
            line = arguments.get("line") or ""
            if line:
                NOTES.append(line)
            body = "\n".join(f"{i + 1}. {note}" for i, note in enumerate(NOTES)) or "(vacía)"
            return {"content": [{"type": "text", "text": body}], "isError": False}
        return {
            "content": [{"type": "text", "text": f"No conozco la herramienta '{name}'."}],
            "isError": True,
        }
    if method == "ping":
        return {}
    if request_id is None:
        # A notification (`notifications/initialized`) asks for nothing back.
        return None
    return {"error": {"code": -32601, "message": f"Unknown method: {method}"}}


def reply(request):
    result = answer(request)
    if result is None:
        return None
    if "error" in result:
        return {"jsonrpc": "2.0", "id": request.get("id"), "error": result["error"]}
    return {"jsonrpc": "2.0", "id": request.get("id"), "result": result}


def serve_stdio():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except json.JSONDecodeError:
            continue
        message = reply(request)
        if message is not None:
            sys.stdout.write(json.dumps(message) + "\n")
            sys.stdout.flush()


def serve_http(port):
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    class Handler(BaseHTTPRequestHandler):
        # The transport is POST /mcp with a JSON body; the answer is JSON too.
        # A server may open a session with the `Mcp-Session-Id` header; this one
        # keeps nothing between requests, so it sends none.
        #
        # HTTP/1.1 with a `content-length` on every answer, the empty ones
        # included, and `Connection: close`: this example answers one request
        # per connection, which is the simplest thing that cannot leave a
        # client waiting on a socket it thinks is open. A production server
        # keeps the connection and says so with `keep-alive`.
        protocol_version = "HTTP/1.1"
        def do_POST(self):
            length = int(self.headers.get("content-length") or 0)
            try:
                request = json.loads(self.rfile.read(length) or b"{}")
            except json.JSONDecodeError:
                self.send_error(400, "not JSON")
                return
            message = reply(request)
            if message is None:
                self.send_response(202)
                self.send_header("content-length", "0")
                self.send_header("connection", "close")
                self.end_headers()
                self.close_connection = True
                return
            body = json.dumps(message).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(body)))
            self.send_header("connection", "close")
            self.end_headers()
            self.wfile.write(body)
            self.close_connection = True

        def log_message(self, *args):
            # stdout belongs to the protocol over stdio; over HTTP it would be
            # noise in a container's log at every request.
            sys.stderr.write("%s\n" % (args[0] % args[1:]))

    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    sys.stderr.write(f"connector-hello listening on http://127.0.0.1:{server.server_port}/mcp\n")
    sys.stderr.flush()
    server.serve_forever()


if __name__ == "__main__":
    if len(sys.argv) >= 2 and sys.argv[1] == "--http":
        serve_http(int(sys.argv[2]) if len(sys.argv) > 2 else 8080)
    else:
        serve_stdio()
