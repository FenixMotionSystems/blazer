// connector-hello, in Rust, with no dependency at all: the handshake, the tool
// list, two tools, and the card Blazer reads, over stdio.
//
// The same connector as `../python/hello.py`, which also speaks HTTP. Here the
// point is to show the whole contract in one file you can copy: every string
// the protocol needs, and nothing else.
//
// Build and run it:
//     rustc -O main.rs -o hello && echo '{"jsonrpc":"2.0","id":1,"method":"initialize"}' | ./hello
//
// MIT OR Apache-2.0, like the rest of this example.

use std::io::{self, BufRead, Write};

/// The initialize answer, whole: the protocol, the tools capability, what the
/// server is, the guide for the model, and the card under `_meta`.
const INITIALIZE: &str = r#"{
  "protocolVersion": "2025-06-18",
  "capabilities": { "tools": {} },
  "serverInfo": { "name": "connector-hello-rs", "version": "0.1.0" },
  "instructions": "connector-hello greets people by name. Use `hello`.",
  "_meta": {
    "dev.blazer/connector": {
      "api": 1,
      "id": "dev.blazer.hello-rs",
      "version": "0.1.0",
      "name": { "es": "Hola (Rust)", "en": "Hello (Rust)" },
      "description": {
        "es": "El conector más pequeño que funciona, en Rust y sin dependencias.",
        "en": "The smallest connector that works, in Rust and with no dependencies."
      },
      "always_ask": [],
      "scope": "local",
      "repository": "FenixMotionSystems/blazer"
    }
  }
}"#;

/// The standard annotations travel with each tool. `hello` only reads, so a
/// person who accepted the hint is not asked before it runs.
const TOOLS: &str = r#"{
  "tools": [
    {
      "name": "hello",
      "description": "Greets someone by name. Reads nothing and changes nothing.",
      "inputSchema": {
        "type": "object",
        "properties": { "name": { "type": "string", "description": "Who to greet." } },
        "required": ["name"]
      },
      "annotations": { "readOnlyHint": true }
    }
  ]
}"#;

/// The `id` of a message, as it was written. A notification has none.
fn id_of(line: &str) -> Option<&str> {
    let start = line.find("\"id\"")? + 4;
    let rest = &line[start..];
    let colon = rest.find(':')? + 1;
    let rest = rest[colon..].trim_start();
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(rest[..end].trim())
}

/// What a `hello` call asks for, read out of its arguments without a JSON
/// library: the first `"name"` after `"arguments"`. The tool's own name comes
/// first in the message, so it is skipped on purpose.
fn name_of(line: &str) -> String {
    let Some(arguments) = line.find("\"arguments\"") else {
        return "mundo".to_string();
    };
    let Some(start) = line[arguments..].find("\"name\":\"") else {
        return "mundo".to_string();
    };
    let rest = &line[arguments + start + 8..];
    let Some(end) = rest.find('"') else {
        return "mundo".to_string();
    };
    rest[..end].to_string()
}

/// One message, one line: the stdio transport reads a message per line, so the
/// pretty JSON above is flattened before it goes out. Whitespace between tokens
/// means nothing in JSON, and no string here carries a newline.
fn one_line(message: &str) -> String {
    message.replace('\n', " ")
}

fn main() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // A notification (`notifications/initialized`) asks for nothing back.
        let Some(id) = id_of(trimmed) else {
            continue;
        };
        let result = if trimmed.contains("\"initialize\"") {
            INITIALIZE.to_string()
        } else if trimmed.contains("tools/list") {
            TOOLS.to_string()
        } else if trimmed.contains("tools/call") {
            let name = name_of(trimmed);
            format!(
                r#"{{"content":[{{"type":"text","text":"Hola, {name}."}}],"isError":false}}"#
            )
        } else if trimmed.contains("\"ping\"") {
            "{}".to_string()
        } else {
            // An unknown method is an error, and the message says which.
            let method = trimmed
                .split("\"method\":\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap_or("?");
            writeln!(
                out,
                r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"Unknown method: {method}"}}}}"#
            )?;
            out.flush()?;
            continue;
        };
        writeln!(
            out,
            r#"{{"jsonrpc":"2.0","id":{id},"result":{}}}"#,
            one_line(&result)
        )?;
        out.flush()?;
    }
    Ok(())
}
