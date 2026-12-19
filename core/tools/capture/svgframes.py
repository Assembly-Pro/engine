#!/usr/bin/env python3
"""A folder of per-frame SVGs (matplotlib `savefig("f0001.svg")` in a loop, or any tool that writes one
SVG per frame) -> a capture input the engine replays as editable layers: the frames copied as
f00000.svg, f00001.svg, ... (sized to --size) plus frames.cjs, a Node module whose svgAt(t) returns the
frame at t seconds. That is the svg-frames route of sources.mjs, the same one Node SVG modules use.

    python3 svgframes.py <frames folder> [--fps 30] [--size 1920x1080] [--out DIR]
    <engine> replay DIR --seconds <frames / fps> --fps <fps> --size <WxH> --project p.assembly

Frames are taken in natural order of their file names (f2.svg before f10.svg). Standard library only.
"""
import argparse
import os
import re
import sys

ROOT = re.compile(r"<svg\b[^>]*>", re.S)
PROLOG = re.compile(r"\A\s*(<\?xml[^>]*\?>\s*)?(<!DOCTYPE[^>]*>\s*)?", re.S | re.I)
NUM = re.compile(r"[-+]?\d*\.?\d+")


def natural_key(name):
    return [int(p) if p.isdigit() else p.lower() for p in re.split(r"(\d+)", name)]


def attr(tag, name):
    m = re.search(r'\s%s\s*=\s*["\']([^"\']*)["\']' % name, tag)
    return m.group(1) if m else None


def fit(svg, w, h):
    """The SVG with its root sized w x h (its viewBox kept, so the drawing scales to fill) and no
    XML prolog or doctype (the frame is shown inside a page)."""
    svg = PROLOG.sub("", svg, count=1)
    m = ROOT.search(svg)
    if not m:
        raise ValueError("no <svg> root element")
    tag = m.group(0)
    view = attr(tag, "viewBox")
    if view is None:
        ow, oh = (NUM.match(attr(tag, k) or "") for k in ("width", "height"))
        if ow and oh:
            view = "0 0 %s %s" % (ow.group(0), oh.group(0))
    new = re.sub(r'\s(width|height|viewBox)\s*=\s*["\'][^"\']*["\']', "", tag)
    extra = ' width="%d" height="%d"' % (w, h) + (' viewBox="%s"' % view if view else "")
    new = new[:4] + extra + new[4:]
    return svg[: m.start()] + new + svg[m.end():]


MODULE = """// Written by svgframes.py: frame i of this folder at t seconds ({n} frames at {fps} fps).
const fs = require('fs');
const path = require('path');
function svgAt(t) {{
  const i = Math.min({last}, Math.max(0, Math.round(t * {fps})));
  return fs.readFileSync(path.join(__dirname, 'f' + String(i).padStart(5, '0') + '.svg'), 'utf8');
}}
module.exports = {{ svgAt }};
"""


def convert(src, out, fps=30.0, size=(1920, 1080)):
    """Write the capture input for the SVG frames in `src` into `out`; returns the frame count."""
    if not fps > 0:
        raise ValueError("--fps must be above 0")
    names = sorted((f for f in os.listdir(src) if f.lower().endswith(".svg")), key=natural_key)
    if not names:
        raise ValueError("%s: no .svg files" % src)
    os.makedirs(out, exist_ok=True)
    for old in os.listdir(out):
        if re.fullmatch(r"f\d{5}\.svg", old):
            os.remove(os.path.join(out, old))
    for i, name in enumerate(names):
        with open(os.path.join(src, name), encoding="utf-8") as f:
            svg = fit(f.read(), *size)
        with open(os.path.join(out, "f%05d.svg" % i), "w", encoding="utf-8") as f:
            f.write(svg)
    with open(os.path.join(out, "frames.cjs"), "w", encoding="utf-8") as f:
        f.write(MODULE.format(n=len(names), fps=repr(float(fps)), last=len(names) - 1))
    return len(names)


def main(argv=None):
    ap = argparse.ArgumentParser(description="A folder of per-frame SVGs -> an editable capture input.")
    ap.add_argument("frames")
    ap.add_argument("--fps", type=float, default=30.0)
    ap.add_argument("--size", default="1920x1080")
    ap.add_argument("--out")
    a = ap.parse_args(argv)
    try:
        w, h = (int(v) for v in a.size.lower().split("x"))
        if w <= 0 or h <= 0:
            raise ValueError
    except ValueError:
        ap.error("--size: WIDTHxHEIGHT, e.g. 1920x1080")
    src = os.path.abspath(a.frames)
    out = os.path.abspath(a.out or src.rstrip(os.sep) + "-capture")
    if out == src:
        ap.error("--out must be another folder than the frames")
    try:
        n = convert(src, out, a.fps, (w, h))
    except (OSError, ValueError) as e:
        print("svgframes: %s" % e, file=sys.stderr)
        return 1
    secs = n / a.fps
    print("%d frames -> %s" % (n, out))
    print("next: replay %s --seconds %g --fps %g --size %dx%d --project <p.assembly>" % (out, secs, a.fps, w, h))
    return 0


if __name__ == "__main__":
    sys.exit(main())
