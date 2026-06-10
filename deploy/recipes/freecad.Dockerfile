# Ephemeral recipe: FreeCAD — mechanical CAD on the OpenCASCADE kernel.
# Build on demand, use, discard:
#   docker build -f deploy/recipes/freecad.Dockerfile -t blazer-recipe-freecad .
# Opens/converts/measures STEP, IGES, STL, … scriptably via freecadcmd.
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    freecad-python3 xvfb ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY deploy/recipes/freecad_render_step.py /opt/freecad_render_step.py
# vis_step: render a STEP/IGES/BREP file to an isometric PNG preview.
# Offscreen rendering via xvfb is best-effort — validate on the host.
RUN printf '#!/bin/sh\nexec xvfb-run -a freecadcmd /opt/freecad_render_step.py "$1" "${2:-render.png}"\n' \
      > /usr/local/bin/vis_step && chmod +x /usr/local/bin/vis_step
