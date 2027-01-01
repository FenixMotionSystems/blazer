# Quickstart

The canonical, validated quickstart now lives in the [README](../README.md#quickstart).

This page builds from source. If you only want to use the terminal UI, install
the released binary instead: [install.md](install.md).

In short — with **Rust**, **Bun**, and an OpenAI-compatible LLM endpoint (local
`llama.cpp`/Ollama, or a free OpenRouter key):

```bash
cp examples/server.example.toml blazer-server.toml      # point [providers.local] at your model
(cd web && bun install && bun run build)        # build the web SPA
cargo build --release -p blazer-server
./target/release/blazer-server                  # → http://localhost:8080
```

Optional terminal UI (on Linux, install first
[the libraries it builds with](install.md#building-the-terminal-ui-on-linux)):

```bash
cargo build --release -p blazer-client          # binary: `blazer`
cp examples/client.example.toml blazer-client.toml
./target/release/blazer
```

See the [README](../README.md) for the architecture, configuration, and an honest
status of what's working vs in progress.
