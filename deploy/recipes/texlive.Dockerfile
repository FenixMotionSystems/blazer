# Ephemeral recipe: publication-grade LaTeX PDF (pandoc + XeLaTeX).
# Too big (~4 GB) to bake into the lean runner image — build on demand, use, discard.
#   docker build -f deploy/recipes/texlive.Dockerfile -t blazer-recipe-texlive .
# Then run a command in it against a workspace dir, e.g.:
#   pandoc in.md -o out.pdf --pdf-engine=xelatex && vis_pdf out.pdf preview
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    pandoc texlive-xetex texlive-latex-recommended texlive-fonts-recommended \
    poppler-utils ca-certificates \
    && rm -rf /var/lib/apt/lists/*
# vis_pdf: render a PDF's first page to PNG so a vision model can see the result.
RUN printf '#!/bin/sh\nexec pdftoppm -png -r 150 -f 1 -l 1 "$1" "${2:-preview}"\n' \
      > /usr/local/bin/vis_pdf && chmod +x /usr/local/bin/vis_pdf
