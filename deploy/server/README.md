# blazer-server — Production deployment

## Quick start

```bash
# 1. Copy and customize the config
cp blazer-server.toml.example blazer-server.toml
# Edit blazer-server.toml: set your provider, model name, API keys

# 2. Create persistent volumes (first time only)
docker volume create blazer_blazer-sessions
docker volume create blazer_blazer-shadow-git
docker volume create blazer_blazer-worktrees

# 3. Start
docker compose up -d
```

The server will be available at `http://<your-host>:8181`.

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
# Pull latest image and restart (data is unaffected)
docker compose pull
docker compose up -d
```

Or if you are building the image locally and pushing it to the server:

```bash
# Build locally
docker build -f deploy/Dockerfile.blazer-server -t blazer/blazer-server:latest .

# Transfer to server
docker save blazer/blazer-server:latest | gzip | ssh user@yourserver 'docker load'

# Restart on the server
ssh user@yourserver 'cd /path/to/deploy/server && docker compose up -d'
```

## Configuration

`blazer-server.toml` is bind-mounted read-only. Edit it on the host and restart:

```bash
docker compose restart blazer
```

### Secrets / environment variables

Create `.env.local` next to the compose file (not committed to git):

```env
ANTHROPIC_API_KEY=sk-ant-...
OPENAI_API_KEY=sk-...
EXA_API_KEY=...
BLAZER_API_TOKEN=<output of openssl rand -hex 32>
```

The compose file loads it automatically via `env_file`.

`BLAZER_API_TOKEN` protects every HTTP API route and `/ws/chat`; `/health` and the
static web app remain public. Configure the same token in the web/desktop
connection settings before enabling it on the server. The TUI reads it from the
environment or from `AuthStore` under provider id `blazer-server`.

## Ports

The container listens on port `8080` internally, exposed as `8181` on the host. Point your reverse proxy (nginx, Caddy) at `localhost:8181`.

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
