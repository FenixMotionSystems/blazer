# Blazer — Deployment

## Files

| Path | Purpose |
|------|---------|
| `Dockerfile.blazer-server` | Multi-stage Docker image (Rust binary + SvelteKit SPA) |
| `blazer-server.toml` | Default config fallback baked into the image |
| `docker-compose.yml` | Minimal single-container compose for local testing |
| `server/` | Production deployment example (persistent volumes, config) |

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
