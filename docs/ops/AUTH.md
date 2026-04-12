# Authentication & Credential Store

Blazer separates provider routing/configuration from provider credentials.

- Provider catalogs live in `providers.json`-style files or in `codex-server.toml`
- Credentials live in a dedicated auth store
- The same auth store can be shared by the server and embedded/native apps, while still keeping credentials separated by namespace

This matches the general shape used by tools like Claurst and OpenCode: config is data-driven, and secrets are stored separately.

## Auth Store Path

The credential store is loaded from:

1. `CODEX_AUTH_FILE`
2. `BLAZER_AUTH_FILE`
3. `~/.blazer/auth.json`

If the file does not exist, Blazer treats it as empty.

## Namespaces

Credentials are grouped by namespace. This keeps the same provider ID usable from different hosts/apps without forcing them to share the same token.

Current defaults:

- `server` for `codex-server`
- `tui` for `codex-client` direct mode
- `shared` as a fallback namespace checked after the primary one

That means:

- server lookups search `server`, then `shared`
- TUI/direct lookups search `tui`, then `shared`

If you want one token to work everywhere, store it under `shared`.
If you want separate tokens, keep them under `server`, `tui`, `hypr_link`, or any other app-specific namespace.

## File Format

Use [codex-auth.example.json](./codex-auth.example.json) as the template.

Current structure:

```json
{
  "namespaces": {
    "server": {
      "openrouter": {
        "type": "api_key",
        "key": "sk-or-v1-..."
      }
    },
    "tui": {
      "minimax": {
        "type": "api_key",
        "key": "mm-..."
      }
    },
    "shared": {
      "ollama": {
        "type": "api_key",
        "key": "unused-for-local"
      }
    }
  }
}
```

The store also supports OAuth-style entries internally:

- `api_key`
- `oauth_token`

Today the main use case is API keys.

## Resolution Order

### Direct / embedded apps

When the core resolves a provider in direct mode, credentials are used in this order:

1. inline `api_key`
2. `api_key_env`
3. auth store lookup in `auth_namespace`, then `shared`

For the TUI, `auth_namespace = "tui"` is the default.

### Server

When `codex-server` resolves the active backend provider, credentials are used in this order:

1. inline `api_key` from TOML/runtime update
2. `api_key_env`
3. auth store lookup in `backend.auth_namespace`, then `shared`

For the server, `backend.auth_namespace = "server"` is the default.

## Relationship To Provider Catalogs

The auth store does not define providers by itself.

Providers still come from:

- provider catalog files like `codex-providers.json`
- or `[providers.<id>]` in `codex-server.toml`
- or `[llm]` as the final legacy fallback on the server

The auth store only answers:

- “if provider `openrouter` is selected, where does its secret come from?”

This keeps credentials reusable while leaving endpoints/models/catalog entries fully data-driven.

## Recommended Patterns

### Shared server token for all remote clients

Use the server namespace:

```json
{
  "namespaces": {
    "server": {
      "openrouter": {
        "type": "api_key",
        "key": "sk-or-v1-..."
      }
    }
  }
}
```

### Different token in direct TUI mode

Use the `tui` namespace:

```json
{
  "namespaces": {
    "tui": {
      "minimax": {
        "type": "api_key",
        "key": "mm-..."
      }
    }
  }
}
```

### One token shared by all apps

Use `shared`:

```json
{
  "namespaces": {
    "shared": {
      "openrouter": {
        "type": "api_key",
        "key": "sk-or-v1-..."
      }
    }
  }
}
```

## Security Notes

- Keep `auth.json` out of git
- On Unix, Blazer writes the file with `0600`
- Prefer server-owned credentials for browser deployments
- Prefer app-specific namespaces for native apps when you do not want them to share secrets

## Where This Is Going

This setup is designed to scale to:

- `codex-server`
- `codex-client` / TUI
- Hypr-Link
- Tauri/native shells

without hard-coding provider presets or forcing every app to reinvent auth storage.
