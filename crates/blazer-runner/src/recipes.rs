//! Heavy / specialised toolchains that are deliberately **not** baked into the
//! lean runner image.
//!
//! Two reasons they can't just be "fetched into a workspace": they are large
//! (texlive ≈ 4 GB, KiCad/FreeCAD ≈ 1–2 GB), and they need `apt` — which the
//! bubblewrap jail can't run (`/usr` is read-only there). So each is an
//! **ephemeral recipe**: a throwaway Dockerfile under `deploy/recipes/` that an
//! operator (or a future orchestration layer) builds on demand, uses, and
//! discards. This module is the catalog, surfaced at `GET /recipes` so
//! blazer-server / the web UI can show "here's how to get texlive / kicad / …"
//! without bloating every workspace.
//!
//! Each recipe ships a `vis_*` render CLI so a vision-capable model can *see* the
//! result (a rendered page, board, or 3D model) — the same "close the loop with
//! vision" convention the workspace profiles encourage.

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct Recipe {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Repo-relative Dockerfile that builds the ephemeral image.
    pub dockerfile: &'static str,
    /// CLIs the recipe adds, including the `vis_*` render helpers for vision.
    pub provides: &'static [&'static str],
    pub notes: &'static str,
}

pub static RECIPES: &[Recipe] = &[
    Recipe {
        id: "texlive",
        title: "LaTeX (TeX Live)",
        description: "Publication-grade PDF via pandoc + XeLaTeX — journals, heavy math, \
                      precise typography. Too big to bake (~4 GB).",
        dockerfile: "deploy/recipes/texlive.Dockerfile",
        provides: &["pandoc (--pdf-engine=xelatex)", "xelatex", "vis_pdf"],
        notes: "Ephemeral. `pandoc in.md -o out.pdf --pdf-engine=xelatex`, then \
                `vis_pdf out.pdf preview` to render page 1 to PNG for vision.",
    },
    Recipe {
        id: "kicad",
        title: "KiCad (EDA — schematics & PCB)",
        description: "Electronics design automation: render schematics and PCBs to image, \
                      run ERC/DRC, export gerbers — all headless via kicad-cli.",
        dockerfile: "deploy/recipes/kicad.Dockerfile",
        provides: &["kicad-cli", "vis_pcb", "vis_sch"],
        notes: "Ephemeral. `vis_pcb board.kicad_pcb artifacts/board.png` and \
                `vis_sch sheet.kicad_sch artifacts/` so the model sees the layout, \
                not just a netlist.",
    },
    Recipe {
        id: "freecad",
        title: "FreeCAD (mechanical CAD — STEP/STL)",
        description: "Open/convert/measure parametric CAD and mesh formats (STEP, IGES, \
                      STL, …) on the OpenCASCADE kernel, scriptable via freecadcmd.",
        dockerfile: "deploy/recipes/freecad.Dockerfile",
        provides: &["freecadcmd", "vis_step"],
        notes: "Ephemeral. `vis_step part.step artifacts/part.png` renders an isometric \
                preview (offscreen via xvfb — best-effort; validate on the host).",
    },
    Recipe {
        id: "openscad",
        title: "OpenSCAD (script CAD)",
        description: "Code-to-model CAD: a small language compiles to 3D and renders to \
                      PNG headless — an excellent fit for an LLM (text in, image out).",
        dockerfile: "deploy/recipes/openscad.Dockerfile",
        provides: &["openscad", "vis_scad"],
        notes: "Ephemeral. Write `model.scad`, then `vis_scad model.scad artifacts/model.png`.",
    },
];

/// Look up a recipe by id. Public API for the agent-wiring layer (Plan 2) to
/// validate a requested recipe; currently exercised by tests.
#[allow(dead_code)]
pub fn lookup(id: &str) -> Option<&'static Recipe> {
    RECIPES.iter().find(|r| r.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_finds_known_recipes_and_rejects_unknown() {
        for id in ["texlive", "kicad", "freecad", "openscad"] {
            assert!(lookup(id).is_some(), "missing recipe {id}");
        }
        assert!(lookup("nope").is_none());
    }

    #[test]
    fn every_recipe_provides_a_vis_helper_for_the_vision_loop() {
        for r in RECIPES {
            assert!(
                r.provides.iter().any(|c| c.starts_with("vis_")),
                "recipe {} should ship a vis_* render CLI",
                r.id
            );
            assert!(!r.dockerfile.is_empty());
        }
    }
}
