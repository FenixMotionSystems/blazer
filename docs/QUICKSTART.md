# Quickstart

The canonical, validated quickstart now lives in the [README](README.md#quickstart).

In short — with **Rust**, **Bun**, and an OpenAI-compatible LLM endpoint (local
`llama.cpp`/Ollama, or a free OpenRouter key):

```bash
cp examples/server.example.toml blazer-server.toml      # point [providers.*] at your model
(cd web && bun install && bun run build)        # build the web SPA
cargo build --release -p blazer-server
./target/release/blazer-server                  # → http://localhost:8080
```

Optional terminal UI:

```bash
cargo build --release -p blazer-client          # binary: `blazer`
cp examples/client.example.toml blazer-client.toml
./target/release/blazer
```

See the [README](README.md) for the architecture, configuration, and an honest
status of what's working vs in progress.
