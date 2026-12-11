# The ChatGPT subscription: two sign-in paths

Blazer can spend a ChatGPT plan instead of an API key. There are two ways to
sign in, and which one a machine uses is decided by `[chatgpt] signin`, the
credential the store already holds, or the built-in default — in that order.

| Path | What it is | Default? |
|---|---|---|
| `official` | «Sign in with ChatGPT» with **plan usage**, OpenAI's own lane for open-source projects. Dynamic registration, our own issued client id, `api.openai.com`. | **Yes.** A machine that has never signed in starts here. |
| `codex` | The Codex CLI flow Blazer has used until now: Codex's public client id, `localhost:1455`, `chatgpt.com/backend-api/codex`. | No. Selected by hand with `[chatgpt] signin = "codex"`, and kept on purpose: it is what some working installations are spending. |

Nothing is deleted. A machine that is signed in today keeps working after an
update with no file to edit: a stored Codex credential resolves to the Codex
path even though the default is the official one.

## Why the official path is the default

It is the lane OpenAI documents for a client that is not theirs, and a fresh
installation has no reason to present Codex's client id. The value is one line:

```rust
pub const DEFAULT_SIGN_IN: SignInMethod = SignInMethod::Official;
```

`crates/blazer-common/src/chatgpt_oauth.rs`. Changing it changes what a fresh
install does and nothing else:

- a fresh installation starts on the official path and never presents Codex's
  client id;
- an installation that already holds a Codex credential keeps the Codex path
  until that credential dies, because `resolve_sign_in` prefers the credential
  it can renew over the default;
- `[chatgpt] signin = "codex"` still selects the old path by hand.

## Choosing the path by hand

`client.toml` (the TUI) and `server.toml` (the server) both read the same table:

```toml
[chatgpt]
signin = "official"   # or "codex"
```

Absent is not a third value: it means "let the stored credential decide, and use
the default when there is none". A typo is treated the same way rather than
guess.

The two paths do not share credentials. A token issued by Codex is renewed with
Codex's client id and one issued by dynamic registration with the client id
OpenAI returned; using the wrong one answers `invalid_grant`, which reads like a
dead session. So a credential of the other path is treated as "nothing linked
on this path", and the surfaces offer to link again instead of spending a token
that will die in an hour.

## The official path, in one page

1. **First sign-in registers the app.** Blazer presents
   `client_id=dynamic_agent_client`, `agent_name_hint=blazer` and a per-machine
   `ext_agent_host_id`, and OpenAI returns a `client_id` of its own
   (`oaiapp_…`) in the callback. That value is stored with the credential and
   used from then on; the placeholder is never saved as the connection's client.
2. **The callback is `http://127.0.0.1:<port>/auth/callback`.** Scheme, host and
   path are fixed; **only the port may vary**, and `localhost` is explicitly
   forbidden. Blazer binds port `0`, so the OS hands out a free one.
3. **PKCE S256, `state` and `nonce` per attempt.** The `id_token` is read for the
   account id and the granted permissions; the signature is not verified, for
   the same reason the Codex path does not verify it: the token arrived over TLS
   in answer to our own exchange.
4. **Scopes:** `openid profile email offline_access resource.invoke
   chatgpt.tokens.use.direct`, with `resource=https://api.openai.com/v1`.
5. **Talking to the plan:** `POST https://api.openai.com/v1/responses` and
   `GET https://api.openai.com/v1/models`. The plan endpoint is a restricted
   variant of the Responses API: it refuses `temperature`, `max_output_tokens`
   and a list of other fields instead of ignoring them, so the Responses client
   marks it with `ProviderConfig::chatgpt_plan` — a flag, not a host test,
   because `api.openai.com` also serves the plain API.
6. **Tokens:** access 1 hour, refresh 30 days and **rotated** on every renewal.
   Renewals are serialized through the store; the new refresh token is written
   before it is used.
7. **Limits:** Plus shares a five-hour allowance across apps and a weekly cap per
   app; Pro has no five-hour limit. When it runs out the answer stops mid-stream
   with `subscription_sharing_usage_limit_exceeded` (429) and nothing is charged
   elsewhere. `subscription_sharing_user_not_eligible` (403) means the account
   cannot use the plan from another client; signing in again does not change it.

The model list belongs to the account. `GET /v1/models` is filtered to
`visibility: "list"`, `slug` is what goes in the model field and `display_name`
what the screen shows. The provider is created with
`chatgpt_oauth::DEFAULT_SUBSCRIPTION_MODEL`, the same fallback on both paths,
until the account's own list replaces it in the picker.

## The server: the login travels, the machine does not

A server has no browser, and the official path's callback can only arrive at
`127.0.0.1` on the machine that has one. That is the case OpenAI documents as
«Self-hosted VMs»: sign in on the laptop, copy the credential over.

```console
# On the laptop, once, with the official path linked:
blazer chatgpt push-login https://your-server.example

# Without an argument it uses [connection] server_url from client.toml:
blazer chatgpt push-login
```

The order posts to `POST /api/auth/chatgpt/import` over the authenticated
channel the TUI already uses (no SSH and no hand-edited JSON). It sends the
tokens and the issued `client_id`; it never sends a machine id. The server
stamps **its own** `ext_agent_host_id` before storing anything, keeps the
credential in its own `server` namespace and renews from there.

What the server refuses: an import without the issued `client_id` or without a
refresh token. Both are credentials it could not keep alive, and refusing is the
only moment the person still has the laptop in front of them.

`blazer-server` also reads `[chatgpt] signin`. On the official path its
`/api/auth/chatgpt/status` answers `needs_push` until a credential arrives, and
the web explains how to send it. The device-code flow is not offered there: it
belongs to the Codex path and would give a code that does nothing.

## Where the credential lives

`~/.blazer/auth.json`, namespace `tui` for the TUI (direct mode) and `server`
for the server. Inside an `oauth_token`:

```json
{
  "type": "o_auth_token",
  "access": "…",
  "refresh": "…",
  "expires": 1790000000,
  "account_id": "…",
  "signin": "official",
  "client_id": "oaiapp_…",
  "host_id": "urn:uuid:…"
}
```

`signin`, `client_id` and `host_id` are additive and optional; every credential
written before this existed reads back as the Codex path, which is exactly what
it is. The machine id lives in `~/.blazer/chatgpt_host_id` (or
`BLAZER_CHATGPT_HOST_ID` when something needs to pin it).

## When something goes wrong

| Symptom | Cause | What to do |
|---|---|---|
| `needs_push` in the web | Official path, no credential on the server | `blazer chatgpt push-login <server>` on the laptop |
| «session expired» right after a link | The credential was linked on the other path | Link again on this machine, on this machine's path: `/provider`, then the ChatGPT account row |
| 429 with `subscription_sharing_usage_limit_exceeded` | The plan's window is spent | Wait for the reset, or review the cap in ChatGPT → Settings → Usage. Blazer reads it as the window it is — mid-turn too — so the turn ends once, saying the hour it comes back, and does not retry (11-12) |
| 403 with `subscription_sharing_user_not_eligible` | The account cannot use the plan here | Nothing to retry; a Go, Plus, Pro or Business plan is required |
| 400 `Unsupported parameter` on the plan | A field the restricted endpoint refuses | A bug: the `chatgpt_plan` flag on the provider config was lost |
