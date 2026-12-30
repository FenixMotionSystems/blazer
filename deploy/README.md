# Blazer — Deployment

## Files

| Path | Purpose |
|------|---------|
| `Dockerfile.blazer-server` | Multi-stage Docker image (Rust binary + SvelteKit SPA) |
| `Dockerfile.blazer-runner` | Sandbox runner image for the Coder, and the egress proxy |
| `Dockerfile.blazer-browser` | Headless Chromium service for `web_fetch(render: true)` |
| `recipes/` | Optional tool images (FreeCAD, KiCad, OpenSCAD, TeX Live) |
| `server/` | Production deployment example: compose, example config, `.env.example`, auto-deploy notes. `server/blazer-server.toml` is also baked into the image as the last-resort default |

Your real config (models, keys, ports) lives on your server, not in this repo.

## Local testing

```bash
# Build image from repo root
docker build -f deploy/Dockerfile.blazer-server -t blazer/blazer-server:latest .

# Run with default config
docker run --rm -p 8181:8080 blazer/blazer-server:latest
```

Open `http://localhost:8181`.

## Production deployment

See [server/README.md](server/README.md) for the full production setup:
persistent volumes, provider configuration, secrets, backup.
