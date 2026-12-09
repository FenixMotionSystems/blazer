# Surface Integration Overview

This document describes how external surfaces (clients, editors, UIs) integrate with the blazer-server at runtime.

## Per-Surface Workload Matrix

Each surface registers only the workloads it needs. The server resolves each workload to a provider + model independently.

| Workload | TUI | Editor | Web |
|----------|-----|--------|-----|
| LLM (chat/agent) | yes | yes | yes |
| FIM (autocomplete) | — | yes | — |
| Vision | yes | yes | yes |
| Oracle | yes | yes | yes |
| OCR | — | yes | yes |
| Title | yes | yes | yes |

## Consumer-Configures-at-Runtime

Deploy ships **code only**. Providers and routes are registered by surfaces at runtime:

1. **Providers** — added/removed via `POST /api/backend/add-provider` and
   `POST /api/backend/remove-provider`. Persisted to the writable `providers.json` store.
2. **Routes** — each workload's provider + model is set via `POST /api/backend/routes`. Persisted to the writable `routes.json` store.

The config directory (`/opt/blazer/config`) is mounted **read-only** in deploy. Both `providers.json` and `routes.json` live in a writable volume (same directory as the auth store).

## Discovery

Surfaces discover server capabilities via `GET /api/capabilities`, which returns:

- Boolean capability flags (`chat`, `fim`, `vision`, `webSearch`, `oracleCall`)
- Resolved model names per workload (`agentModel`, `fimModel`, `visionModel`, `oracleModel`, `ocrModel`, `titleModel`)
- Provider IDs and labels per workload
- Candidate models with per-model metadata (vision support, context window)
- `pieces`: the services this server can reach, each with its name in Spanish and
  English, what it turns on, its `state` (`on`, `off`, `broken`, `no_key`), the
  reason for that state, and what was done about a piece that fell (`restart`:
  `not_needed`, `restarted`, `failed`, `unavailable`). A piece is found by its
  address, `BLAZER_<PIECE>_URL`, never by the name of a container: see
  `intern/diseno/2026-12-07-servidor-por-piezas.md`. Pieces never go in `/health`.

### Piece notices

A piece that falls is restarted first, through `BLAZER_<PIECE>_RESTART_URL`, and
only announced if it does not come back. The announcement is one event in the
mailbox, `piece.down`, written once per outage and never once per probe. Two
things keep it honest:

- **The first ninety seconds of a server are a deploy, not an outage.** A deploy
  starts this server before its runners, so every probe until they listen says
  `broken`; inside that grace nothing is said and nothing is restarted, and a
  piece that is still down when it ends is announced then.
- **Outside the grace, two failed probes in a row.** One refused connection is a
  piece reloading; thirty seconds of real silence is an outage.

When a piece that was announced down answers again, one `piece.up` with
severity `success` closes the outage, so the phone that woke up to `piece.down`
is told the scare is over. Both notices carry the sentence in Spanish and in
English in `payload.title`, with the piece named the way each language names it.

## Authentication

All API calls use Bearer token auth. The login flow:

1. Surface calls `POST /api/auth/login` with credentials.
2. Server returns a JWT session token.
3. Surface stores the token and includes it as `Authorization: Bearer <token>` on subsequent requests.

API keys for external providers (e.g., Exa) are stored separately via `PUT /api/tools/exa-key` and never appear in `providers.json`.

## Memory / Sync Model

### Shared Memory

The server exposes a shared-memory index at `GET /api/memory`. Entries are scoped as `workspace`, `platform`, or `global`. Each entry has a scope, name, and optional title.

TUI surfaces fetch this index on startup and include it in the system prompt
(`build_memory_prompt_with_options` in `crates/blazer-common/src/agentsmd.rs`,
reached from `crates/blazer-client/src/memory_dirs.rs`). The memory index is
non-blocking — fetch failures are silently ignored.

### Session Sync

Sessions can be synced to the server under named slugs. The sync API (`/api/sync/*`) supports listing folders, listing sessions, pulling bundles, and pushing bundles.

## Route Persistence

Per-workload routes (which provider + model handles each workload) persist to `routes.json` via `routes_store`. On server restart, stored routes override the read-only TOML config defaults. This means routes set via the web UI survive restarts.

The store file sits beside `providers.json` in the same writable directory. The path is derived from the `BLAZER_PROVIDERS_FILE` env var or defaults to `~/.blazer/providers.json`.
