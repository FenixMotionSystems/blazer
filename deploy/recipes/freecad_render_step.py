# Render a CAD file (STEP/IGES/BREP/STL) to an isometric PNG so a vision model
# can see the geometry. Run under freecadcmd (headless), ideally inside xvfb:
#   xvfb-run -a freecadcmd freecad_render_step.py part.step out.png
# Best-effort: offscreen GL rendering can vary by FreeCAD/driver version; if the
# view export fails, fall back to printing a bounding-box summary to stdout so the
# model still gets *something* about the part.
import sys

def main():
    src = sys.argv[1] if len(sys.argv) > 1 else None
    out = sys.argv[2] if len(sys.argv) > 2 else "render.png"
    if not src:
        print("usage: freecad_render_step.py <input.step> [out.png]", file=sys.stderr)
        return 2

    import FreeCAD  # noqa: F401  (provided by freecadcmd)
    import Part

    shape = Part.Shape()
    shape.read(src)
    bb = shape.BoundBox
    print(f"loaded {src}: bbox "
          f"{bb.XLength:.2f} x {bb.YLength:.2f} x {bb.ZLength:.2f}, "
          f"volume {shape.Volume:.2f}")

    try:
        import FreeCADGui as Gui
        Gui.setupWithoutGUI()
        doc = FreeCAD.newDocument("render")
        obj = doc.addObject("Part::Feature", "part")
        obj.Shape = shape
        doc.recompute()
        Gui.activeDocument().activeView().viewIsometric()
        Gui.activeDocument().activeView().fitAll()
        Gui.activeDocument().activeView().saveImage(out, 1024, 768, "White")
        print(f"wrote {out}")
    except Exception as exc:  # pragma: no cover - depends on host GL stack
        print(f"render unavailable ({exc}); bbox summary above", file=sys.stderr)
        return 0

if __name__ == "__main__":
    raise SystemExit(main())
