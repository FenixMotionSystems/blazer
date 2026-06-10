# Ephemeral recipe: KiCad EDA (schematics + PCB), headless via kicad-cli.
# Build on demand, use, discard:
#   docker build -f deploy/recipes/kicad.Dockerfile -t blazer-recipe-kicad .
# The official KiCad image ships kicad-cli (KiCad 8+), which can render boards
# and schematics to image and run ERC/DRC without a GUI.
FROM kicad/kicad:8.0
USER root
# vis_pcb: render a PCB layout to PNG so the model sees the board, not a netlist.
RUN printf '#!/bin/sh\nexec kicad-cli pcb render -o "${2:-board.png}" "$1"\n' \
      > /usr/local/bin/vis_pcb && chmod +x /usr/local/bin/vis_pcb
# vis_sch: export a schematic to SVG (vector, vision-friendly).
RUN printf '#!/bin/sh\nexec kicad-cli sch export svg -o "${2:-.}" "$1"\n' \
      > /usr/local/bin/vis_sch && chmod +x /usr/local/bin/vis_sch
