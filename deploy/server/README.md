# blazer-server — Production deployment

## Quick start

Needs Docker 28 or later.

```bash
# 0. The images are not published anywhere: build them, from the repository root
docker build -f deploy/Dockerfile.blazer-server  -t blazer/blazer-server:latest  .
docker build -f deploy/Dockerfile.blazer-runner  -t blazer/blazer-runner:latest  .
docker build -f deploy/Dockerfile.blazer-browser -t blazer/blazer-browser:latest .
cd deploy/server

# 1. The real config lives on the host, outside the repo, and compose mounts it
#    read-only. The blazer-server.toml in this folder is only an example.
sudo mkdir -p /opt/blazer/config
sudo cp blazer-server.toml /opt/blazer/config/blazer-server.toml
# Edit /opt/blazer/config/blazer-server.toml: provider, model name, API keys

# 2. Create the volumes and the network compose expects, once
docker volume create blazer_blazer-sessions
docker volume create blazer_blazer-shadow-git
docker volume create blazer_blazer-worktrees
docker volume create blazer_blazer-home
docker volume create blazer-workspaces
docker network create blazer-net

# 3. Create .env.local from .env.example, set BLAZER_RUNNER_TOKEN, then start
docker compose --env-file .env.local up -d
```

The server listens on `http://127.0.0.1:8181` for a local reverse proxy.

## Persistent data

All data lives in named Docker volumes — updating the image or restarting the container never deletes anything.

| Volume                       | Mounted at                          | Contents                           |
|------------------------------|-------------------------------------|------------------------------------|
| `blazer_blazer-sessions`     | `/opt/blazer/data/sessions`         | Conversation history (JSONL)       |
| `blazer_blazer-shadow-git`   | `/opt/blazer/data/shadow-git`       | Coder agent git repos              |
| `blazer_blazer-worktrees`    | `/opt/blazer/data/worktrees`        | Coder agent active worktrees       |

> **Volume naming:** Docker Compose prefixes volumes with the project name. The compose file here declares them as `external: true` with `name: blazer_blazer-*` so the canonical name is always `blazer_blazer-<volume>` regardless of where you run compose from.

## Updating

```bash
# From the repository root: new code, new images, restart (data is unaffected)
git pull
docker build -f deploy/Dockerfile.blazer-server  -t blazer/blazer-server:latest  .
docker build -f deploy/Dockerfile.blazer-runner  -t blazer/blazer-runner:latest  .
docker build -f deploy/Dockerfile.blazer-browser -t blazer/blazer-browser:latest .
cd deploy/server && docker compose --env-file .env.local up -d
```

Or build on another machine and send the images to the server:

```bash
# Build locally
docker build -f deploy/Dockerfile.blazer-server -t blazer/blazer-server:latest .

# Transfer to server
docker save blazer/blazer-server:latest | gzip | ssh user@yourserver 'docker load'

# Restart on the server
ssh user@yourserver 'cd /path/to/deploy/server && docker compose --env-file .env.local up -d'
```

## Configuration

`blazer-server.toml` is bind-mounted read-only. Edit it on the host and restart:

```bash
docker compose --env-file .env.local restart blazer
```

### Secrets / environment variables

Create `.env.local` next to the compose file (not committed to git):

```env
ANTHROPIC_API_KEY=sk-ant-...
OPENAI_API_KEY=sk-...
EXA_API_KEY=...
BLAZER_RUNNER_TOKEN=<output of openssl rand -hex 32>
```

Use `--env-file .env.local` for Compose variable substitution. The server also
loads provider secrets from that file via `env_file`; runners receive only the
explicit environment entries in Compose, not the provider secrets.

The current server uses local accounts, not the old `BLAZER_API_TOKEN` variable.
Create the first admin account from the web UI only while the service is behind
a private network or a reverse-proxy rule that denies public access to
`/api/auth/setup`. The account store is written to `~/.blazer/accounts.json`;
back it up securely. An unreadable or corrupt store now stops startup instead
of reopening setup mode. Configure a user/API key in clients that need access.

## Ports

The container listens on port `8080` internally, bound to `127.0.0.1:8181` on
the host. Point your reverse proxy (nginx, Caddy) at `localhost:8181`. A home
server reached directly over the LAN or Tailscale can set
`BLAZER_BIND_ADDRESS=0.0.0.0` in `.env.local` instead; anyone on that network then
reaches the login page, so keep it to networks you trust. Do not
publish the runner's port. Set a nonempty `BLAZER_RUNNER_TOKEN` on both server
and runner: Compose refuses to start without it, and a runner without the token
now refuses to start on its own (`BLAZER_RUNNER_ALLOW_NO_TOKEN=1` is the only
way to open it, and it belongs on a laptop, never here).

### CORS: closed unless you say otherwise

`[server] cors_allowed_origins` is an empty list by default and that is the
right value here: `web/build` is served from this same origin, so a browser
never asks for CORS headers and any origin that receives them is a page nobody
on your server wrote. Add an origin only for the Vite dev server while working
on `web/`:

```toml
[server]
cors_allowed_origins = ["http://localhost:5173"]
```

Every origin in that list may read the API with the token the browser already
holds, so remove the line when you are done. Nothing else needs it: API clients
and the TUI send `Authorization` directly and are not affected by CORS.

### Failed logins are throttled

Five wrong passwords from one address inside five minutes close the door for
that address until the oldest failure ages out: the next attempt gets `429`
with a `Retry-After` header saying how many seconds to wait. The count is in
memory and a restart forgets it, which is deliberate — a disk write per login
attempt is not worth it. Behind the reverse proxy the address is the one the
proxy reports in `X-Forwarded-For`, which is why the proxy has to set that
header; the header is ignored for connections that arrive from anywhere but
loopback, so a client on the internet cannot pick its own bucket.

## Logs and diagnostics

```bash
docker compose logs -f blazer            # live logs
docker compose exec blazer bash          # shell inside container
docker volume ls | grep blazer           # list volumes
docker volume inspect blazer_blazer-sessions
```

## Backup

Sessions are JSONL files inside `blazer_blazer-sessions`. To back them up:

```bash
docker run --rm \
  -v blazer_blazer-sessions:/data \
  -v $(pwd):/backup \
  debian:bookworm-slim \
  tar czf /backup/sessions-$(date +%Y%m%d).tar.gz -C /data .
```
