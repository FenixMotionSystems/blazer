# Ephemeral recipe: OpenSCAD — code-to-model CAD that renders to PNG headless.
# Build on demand, use, discard:
#   docker build -f deploy/recipes/openscad.Dockerfile -t blazer-recipe-openscad .
# Great fit for an LLM: it writes a .scad script, renders, and vision sees the model.
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    openscad xvfb ca-certificates \
    && rm -rf /var/lib/apt/lists/*
# vis_scad: render model.scad to PNG (xvfb gives the GL context headless).
RUN printf '#!/bin/sh\nexec xvfb-run -a openscad -o "${2:-render.png}" --render --imgsize=1024,768 "$1"\n' \
      > /usr/local/bin/vis_scad && chmod +x /usr/local/bin/vis_scad
