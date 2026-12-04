# Blazer — common tasks. Install `just` (https://just.systems) then run `just <task>`.
# Everything here mirrors the README quickstart exactly.

# List available tasks
default:
    @just --list

# Build the web SPA (served by blazer-server from web/build)
web:
    cd web && bun install && bun run build

# Build the server (release)
build-server:
    cargo build --release -p blazer-server

# Build the TUI client (release) — binary name: `blazer`
build-tui:
    cargo build --release -p blazer-client

# Build web + server, then run the server (the demo: http://localhost:8080)
dev: web build-server
    ./target/release/blazer-server

# Run the already-built server
server:
    ./target/release/blazer-server

# Run the TUI (needs blazer-client.toml — copy from examples/client.example.toml)
tui: build-tui
    ./target/release/blazer

# First-time config scaffolding (won't overwrite existing files)
init:
    test -f blazer-server.toml || cp examples/server.example.toml blazer-server.toml
    test -f blazer-client.toml || cp examples/client.example.toml blazer-client.toml
    @echo "Edit blazer-server.toml [providers.*] to point at your LLM, then: just dev"

# Run the full test suite
test:
    cargo test --workspace

# Exercise install.sh against a fake release server (no network; needs python3).
# The PowerShell twin runs on Windows: scripts/tests/install-ps1.test.ps1
test-install-scripts:
    bash scripts/tests/install-sh.test.sh

# Build everything (release)
build: web
    cargo build --release
