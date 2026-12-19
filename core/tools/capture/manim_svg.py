"""Manim (Community, Cairo renderer) scene -> one SVG per frame, by running the project's own one-frame render script.
Every Cairo context Manim draws on becomes one SVG surface for the frame (same transform), with the camera's background
as the first rect; the script's PNG goes to a scratch file. Vector paths and glyph outlines are kept; images that Manim
pastes as pixels (ImageMobject) are not part of the SVG.
usage: manim_svg.py <render_script.py> <out_dir> <fps> <t0> <n> [W H]
  runs `<script> --time <t> --out <scratch.png>` for t = t0 + i / fps (i < n) in this one Python process,
  writes <out_dir>/f<i:05d>.svg"""
import os, runpy, sys, tempfile

script, out_dir, fps, t0, n = sys.argv[1], sys.argv[2], float(sys.argv[3]), float(sys.argv[4]), int(sys.argv[5])
os.makedirs(out_dir, exist_ok=True)
root = os.path.dirname(os.path.abspath(script))
sys.path.insert(0, root)
os.chdir(root)

import cairo  # noqa: E402  (the project's own pycairo, the one Manim draws with)
from manim.camera.camera import Camera  # noqa: E402
from manim.utils.color import color_to_int_rgba  # noqa: E402

state = {"surface": None, "ctx": None, "file": None}


def get_cairo_context(self, pixel_array):
    if state["ctx"] is not None:
        return state["ctx"]
    pw, ph, fw, fh, fc = self.pixel_width, self.pixel_height, self.frame_width, self.frame_height, self.frame_center
    surface = cairo.SVGSurface(state["file"], pw, ph)
    surface.set_document_unit(cairo.SVGUnit.PX) if hasattr(surface, "set_document_unit") else None
    ctx = cairo.Context(surface)
    r, g, b, a = color_to_int_rgba(self.background_color, self.background_opacity)
    if a:
        ctx.set_source_rgba(r / 255, g / 255, b / 255, a / 255)
        ctx.rectangle(0, 0, pw, ph)
        ctx.fill()
    ctx.set_matrix(cairo.Matrix(pw / fw, 0, 0, -(ph / fh), (pw / 2) - fc[0] * (pw / fw), (ph / 2) + fc[1] * (ph / fh)))
    state["surface"], state["ctx"] = surface, ctx
    return ctx


Camera.get_cairo_context = get_cairo_context
scratch = tempfile.mkdtemp(prefix="manim-svg-")
for i in range(n):
    t = round(t0 + i / fps, 6)
    state.update(surface=None, ctx=None, file=os.path.join(out_dir, "f%05d.svg" % i))
    sys.argv = [script, "--time", repr(t), "--out", os.path.join(scratch, "frame.png")]
    try:
        runpy.run_path(script, run_name="__main__")
    except SystemExit as e:
        if e.code not in (None, 0):
            raise
    if state["surface"] is None:  # nothing drawn: an empty frame of the camera's size
        Camera.get_cairo_context(Camera(), None)
    state["surface"].finish()
print(n)
